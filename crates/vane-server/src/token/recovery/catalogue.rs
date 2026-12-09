//! Verify every durable reference against current private filesystem objects.
//! Only one index's complete ciphertext is retained while checking prefixes.
use super::*;
use domain::disposition::{AttemptObservation, CopyObservation, Layout, Protocol};
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq, Eq)]
pub(super) struct Fact {
    pub(super) object: FileIdentity,
    pub(super) digest: String,
}
pub(super) struct ReadFile {
    pub(super) file: File,
    pub(super) fact: Fact,
    pub(super) bytes: Vec<u8>,
}
pub(super) struct Inspection {
    pub(super) pending: HashMap<AccountId, PendingPersist>,
    pub(super) protocols: BTreeMap<uuid::Uuid, ProtocolFiles>,
}
pub(super) struct ProtocolFiles {
    pub(super) record: PendingPersist,
    pub(super) layout: Layout,
}

impl Journal {
    pub(in crate::token) fn catalogue_snapshot(&self) -> Result<Arc<Catalogue>, RecoveryError> {
        self.catalogue
            .read()
            .map(|c| c.clone())
            .map_err(|_| RecoveryError::Invalid)
    }

    pub(super) fn catalogue_unchanged(
        &self,
        expected: &Arc<Catalogue>,
    ) -> Result<bool, RecoveryError> {
        Ok(Arc::ptr_eq(&self.catalogue_snapshot()?, expected))
    }

    /// Validate files without holding the catalogue lock; publish only against
    /// the same snapshot, preserving every previously registered reference.
    pub(in crate::token) fn publish_catalogue(
        &self,
        expected: &Arc<Catalogue>,
        next: Catalogue,
    ) -> Result<(), RecoveryError> {
        if !next.extends(expected) {
            return Err(RecoveryError::Invalid);
        }
        self.inspect_with(&next)?;
        let mut current = self.catalogue.write().map_err(|_| RecoveryError::Invalid)?;
        if !Arc::ptr_eq(&current, expected) {
            return Err(RecoveryError::Invalid);
        }
        if current.as_ref() != &next {
            *current = Arc::new(next);
        }
        Ok(())
    }

    pub(super) fn read_file(
        &self,
        name: &str,
        archive: bool,
        directory: &DirectoryIdentity,
    ) -> Result<Option<ReadFile>, RecoveryError> {
        let fd = match fs::openat(
            &self.dir,
            name,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(_) => return Err(RecoveryError::Storage),
        };
        let file = File::from(fd);
        let object = stat_identity_kind(
            &fs::fstat(&file).map_err(|_| RecoveryError::Storage)?,
            archive,
        )?;
        if object.owner != directory.owner {
            return Err(RecoveryError::Invalid);
        }
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_RECORD + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| RecoveryError::Storage)?;
        let named = fs::statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| RecoveryError::Storage)?;
        if bytes.len() as u64 > MAX_RECORD
            || bytes.len().to_string() != object.size
            || object != stat_identity_kind(&named, archive)?
            || object
                != stat_identity_kind(
                    &fs::fstat(&file).map_err(|_| RecoveryError::Storage)?,
                    archive,
                )?
            || self.directory_identity()? != *directory
        {
            return Err(RecoveryError::Invalid);
        }
        Ok(Some(ReadFile {
            file,
            fact: Fact {
                object,
                digest: blake3::hash(&bytes).to_hex().to_string(),
            },
            bytes,
        }))
    }

    pub(super) fn inspect_with(&self, catalogue: &Catalogue) -> Result<Inspection, RecoveryError> {
        let directory = self.directory_identity()?;
        let names = self.records_with(catalogue)?;
        let named: BTreeSet<_> = names.iter().map(|(_, n)| n.as_str()).collect();
        let mut facts = BTreeMap::new();
        let mut inspected = Inspection {
            pending: HashMap::new(),
            protocols: BTreeMap::new(),
        };
        let mut active_counts = HashMap::<AccountId, usize>::new();
        for (account, name) in &names {
            if catalogue.reference(name).is_some() {
                continue;
            }
            let count = active_counts.entry(*account).or_default();
            *count += 1;
            if *count > domain::MAX_ACCOUNT_RECORDS {
                return Err(RecoveryError::Invalid);
            }
            let read = self
                .read_file(name, false, &directory)?
                .ok_or(RecoveryError::Invalid)?;
            insert_pending(
                &mut inspected.pending,
                *account,
                self.decode(*account, &read.bytes)?,
            )?;
            facts.insert(name.clone(), read.fact);
        }
        for protocol in catalogue.protocols() {
            let (record, layout) = self.inspect_protocol(protocol, &directory, &mut facts)?;
            let prep = protocol.preparation().snapshot();
            let account = AccountId::from_uuid(prep.review.account_id);
            if protocol.completion().is_none() {
                let count = active_counts.entry(account).or_default();
                *count += prep.review.observation.sources.len();
                if *count > domain::MAX_ACCOUNT_RECORDS {
                    return Err(RecoveryError::Invalid);
                }
                insert_pending(&mut inspected.pending, account, record.clone())?;
            }
            inspected
                .protocols
                .insert(prep.id, ProtocolFiles { record, layout });
        }
        if facts.len() != names.len() || facts.keys().any(|n| !named.contains(n.as_str())) {
            return Err(RecoveryError::Invalid);
        }
        let mut objects = BTreeSet::new();
        for (name, fact) in &facts {
            if !objects.insert((&fact.object.device, &fact.object.inode)) {
                return Err(RecoveryError::Invalid);
            }
            let archive = matches!(
                catalogue.reference(name),
                Some(domain::catalogue::Reference::Archive { .. })
            );
            if self
                .read_file(name, archive, &directory)?
                .is_none_or(|r| r.fact != *fact)
            {
                return Err(RecoveryError::Invalid);
            }
        }
        if self.directory_identity()? != directory || self.records_with(catalogue)? != names {
            return Err(RecoveryError::Invalid);
        }
        Ok(inspected)
    }

    pub(super) fn inspect_protocol(
        &self,
        protocol: &Protocol,
        directory: &DirectoryIdentity,
        facts: &mut BTreeMap<String, Fact>,
    ) -> Result<(PendingPersist, Layout), RecoveryError> {
        let prep = protocol.preparation().snapshot();
        let account = AccountId::from_uuid(prep.review.account_id);
        let mut layout = Layout {
            directory: directory.clone(),
            sources: Vec::new(),
            attempts: protocol
                .attempts()
                .iter()
                .map(|a| {
                    Ok(AttemptObservation {
                        attempt_id: a.snapshot().id,
                        attempt_hash: a.hash().map_err(|_| RecoveryError::Invalid)?,
                        copies: Vec::new(),
                    })
                })
                .collect::<Result<_, RecoveryError>>()?,
        };
        let mut record = None;
        for (index, source) in prep.review.observation.sources.iter().enumerate() {
            let mut paths = vec![(source.name.clone(), false)];
            for a in protocol.attempts() {
                paths.push((
                    a.target_name(index as u32)
                        .map_err(|_| RecoveryError::Invalid)?,
                    true,
                ));
            }
            let mut basis = None;
            for (position, (name, archive)) in paths.iter().enumerate() {
                let read = self.read_file(name, *archive, directory)?;
                let observed = match read {
                    None => CopyObservation {
                        index: index as u32,
                        object: None,
                        ciphertext_digest: None,
                    },
                    Some(read) => {
                        let expected_size = source
                            .object
                            .size
                            .parse::<usize>()
                            .map_err(|_| RecoveryError::Invalid)?;
                        if read.bytes.len() > expected_size
                            || (!archive && read.bytes.len() != expected_size)
                        {
                            return Err(RecoveryError::Invalid);
                        }
                        if read.bytes.len() == expected_size {
                            if read.fact.digest != source.ciphertext_digest {
                                return Err(RecoveryError::Invalid);
                            }
                            let current = self.decode(account, &read.bytes)?;
                            if current.expected_version().to_string() != source.expected_version
                                || record.as_ref().is_some_and(|r| *r != current)
                            {
                                return Err(RecoveryError::Invalid);
                            }
                            record = Some(current);
                            if basis.is_none() {
                                basis = Some((read.file, read.bytes, read.fact.object.clone()));
                            }
                        }
                        let observed = CopyObservation {
                            index: index as u32,
                            object: Some(read.fact.object.clone()),
                            ciphertext_digest: Some(read.fact.digest.clone()),
                        };
                        if facts.insert(name.clone(), read.fact).is_some() {
                            return Err(RecoveryError::Invalid);
                        }
                        observed
                    }
                };
                if position == 0 {
                    layout.sources.push(observed);
                } else {
                    layout.attempts[position - 1].copies.push(observed);
                }
            }
            let (basis_fd, basis, basis_object) = basis.ok_or(RecoveryError::Invalid)?;
            // Prefix digests alone cannot establish an actual ciphertext prefix.
            // Re-open each current object and compare bytes to a complete basis.
            for (name, archive) in &paths {
                match (facts.get(name), self.read_file(name, *archive, directory)?) {
                    (None, None) => {}
                    (Some(fact), Some(read))
                        if read.fact == *fact && basis.starts_with(&read.bytes) => {}
                    _ => return Err(RecoveryError::Invalid),
                }
            }
            if stat_identity(&fs::fstat(&basis_fd).map_err(|_| RecoveryError::Storage)?)?
                != basis_object
            {
                return Err(RecoveryError::Invalid);
            }
        }
        if let Some(completion) = protocol.completion() {
            let retained = &completion.snapshot().review.layout.attempts;
            if layout
                .attempts
                .iter()
                .zip(retained)
                .any(|(current, accepted)| {
                    current
                        .copies
                        .iter()
                        .zip(&accepted.copies)
                        .any(|(c, a)| !same_content(c, a))
                })
            {
                return Err(RecoveryError::Invalid);
            }
        }
        Ok((record.ok_or(RecoveryError::Invalid)?, layout))
    }
}

fn same_content(current: &CopyObservation, accepted: &CopyObservation) -> bool {
    current.object.as_ref().map(|o| &o.size) == accepted.object.as_ref().map(|o| &o.size)
        && current.ciphertext_digest == accepted.ciphertext_digest
}
fn insert_pending(
    pending: &mut HashMap<AccountId, PendingPersist>,
    account: AccountId,
    record: PendingPersist,
) -> Result<(), RecoveryError> {
    if pending.get(&account).is_some_and(|p| *p != record) {
        return Err(RecoveryError::Invalid);
    }
    pending.insert(account, record);
    Ok(())
}

#[cfg(test)]
mod tests;
