//! Copy only a committed, current attempt. Never mutate retained source paths.
use super::{catalogue::ReadFile, *};
use domain::disposition::{Attempt, Layout, Preparation};
use std::{
    collections::BTreeMap,
    io::{Seek, SeekFrom, Write},
};

struct FixedFiles {
    catalogue: Arc<Catalogue>,
    directory: DirectoryIdentity,
    facts: BTreeMap<String, (bool, catalogue::Fact)>,
    bases: Vec<(String, bool, ReadFile)>,
}

impl FixedFiles {
    fn capture(journal: &Journal, catalogue: Arc<Catalogue>) -> Result<Self, RecoveryError> {
        journal.inspect_with(&catalogue)?;
        let directory = journal.directory_identity()?;
        let mut facts = BTreeMap::new();
        for (_, name) in journal.records_with(&catalogue)? {
            let archive = matches!(
                catalogue.reference(&name),
                Some(domain::catalogue::Reference::Archive { .. })
            );
            let read = journal
                .read_file(&name, archive, &directory)?
                .ok_or(RecoveryError::Invalid)?;
            facts.insert(name, (archive, read.fact));
        }
        let fixed = Self {
            catalogue,
            directory,
            facts,
            bases: Vec::new(),
        };
        fixed.check(journal)?;
        Ok(fixed)
    }

    fn check(&self, journal: &Journal) -> Result<(), RecoveryError> {
        if journal.directory_identity()? != self.directory
            || !journal.catalogue_unchanged(&self.catalogue)?
            || journal
                .records_with(&self.catalogue)?
                .iter()
                .map(|(_, n)| n)
                .ne(self.facts.keys())
        {
            return Err(RecoveryError::Invalid);
        }
        for (name, (archive, fact)) in &self.facts {
            if journal
                .read_file(name, *archive, &self.directory)?
                .is_none_or(|r| r.fact != *fact)
            {
                return Err(RecoveryError::Invalid);
            }
        }
        for (_, archive, basis) in &self.bases {
            let mut fd = &basis.file;
            fd.seek(SeekFrom::Start(0))
                .map_err(|_| RecoveryError::Storage)?;
            let mut bytes = Vec::new();
            fd.take(MAX_RECORD + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| RecoveryError::Storage)?;
            if bytes != basis.bytes
                || stat_identity_kind(
                    &fs::fstat(&basis.file).map_err(|_| RecoveryError::Storage)?,
                    *archive,
                )? != basis.fact.object
            {
                return Err(RecoveryError::Invalid);
            }
        }
        if journal.directory_identity()? != self.directory
            || !journal.catalogue_unchanged(&self.catalogue)?
        {
            return Err(RecoveryError::Invalid);
        }
        Ok(())
    }

    fn fix_bases(&mut self, journal: &Journal, prep: &Preparation) -> Result<(), RecoveryError> {
        let protocol = self
            .catalogue
            .preparation(prep.snapshot().id)
            .ok_or(RecoveryError::Invalid)?;
        let account = AccountId::from_uuid(prep.snapshot().review.account_id);
        let mut record = None;
        // At most MAX_ACCOUNT_RECORDS * MAX_RECORD_BYTES ciphertext is retained.
        for (index, source) in prep
            .snapshot()
            .review
            .observation
            .sources
            .iter()
            .enumerate()
        {
            let mut candidates = vec![(source.name.clone(), false)];
            for attempt in protocol.attempts() {
                candidates.push((
                    attempt
                        .target_name(index as u32)
                        .map_err(|_| RecoveryError::Invalid)?,
                    true,
                ));
            }
            let mut basis = None;
            for (name, archive) in candidates {
                if let Some(read) = journal.read_file(&name, archive, &self.directory)?
                    && read.fact.object.size == source.object.size
                    && read.fact.digest == source.ciphertext_digest
                {
                    let decoded = journal.decode(account, &read.bytes)?;
                    if decoded.expected_version().to_string() != source.expected_version
                        || record.as_ref().is_some_and(|old| *old != decoded)
                    {
                        return Err(RecoveryError::Invalid);
                    }
                    record = Some(decoded);
                    basis = Some((name, archive, read));
                    break;
                }
            }
            self.bases.push(basis.ok_or(RecoveryError::Invalid)?);
        }
        self.check(journal)
    }
}

impl Journal {
    #[cfg(any(test, feature = "test-hooks"))]
    pub(in crate::token) fn archive_checkpoint(
        &self,
        event: super::super::ArchiveEvent,
    ) -> Result<(), RecoveryError> {
        let checkpoint = self
            .checkpoint
            .read()
            .map_err(|_| RecoveryError::Invalid)?
            .clone();
        if let Some(checkpoint) = checkpoint {
            checkpoint(event)?;
        }
        Ok(())
    }
    pub(in crate::token) fn protocol_layout(
        &self,
        preparation: &Preparation,
    ) -> Result<Layout, RecoveryError> {
        let catalogue = self.catalogue_snapshot()?;
        let protocol = catalogue
            .preparation(preparation.snapshot().id)
            .ok_or(RecoveryError::Invalid)?;
        if protocol.preparation() != preparation {
            return Err(RecoveryError::Invalid);
        }
        let inspected = self.inspect_with(&catalogue)?;
        if !self.catalogue_unchanged(&catalogue)? {
            return Err(RecoveryError::Invalid);
        }
        Ok(inspected
            .protocols
            .get(&preparation.snapshot().id)
            .ok_or(RecoveryError::Invalid)?
            .layout
            .clone())
    }

    /// No retry into an existing target, including a valid partial or complete
    /// copy. A new checked review must register a new whole-set attempt.
    pub(in crate::token) fn copy_attempt(
        &self,
        expected: &Attempt,
        cancelled: impl Fn() -> bool,
    ) -> Result<Layout, RecoveryError> {
        self.copy_attempt_with(expected, |_index, _written| {
            if cancelled() {
                return Err(RecoveryError::Storage);
            }
            #[cfg(any(test, feature = "test-hooks"))]
            self.archive_checkpoint(super::super::ArchiveEvent::Copy {
                index: _index,
                written: _written,
            })?;
            Ok(())
        })
    }

    pub(super) fn copy_attempt_with(
        &self,
        expected: &Attempt,
        mut checkpoint: impl FnMut(usize, usize) -> Result<(), RecoveryError>,
    ) -> Result<Layout, RecoveryError> {
        let catalogue = self.catalogue_snapshot()?;
        let protocol = catalogue
            .preparation(expected.snapshot().preparation_id)
            .ok_or(RecoveryError::Invalid)?;
        if protocol.completion().is_some() || protocol.attempts().last() != Some(expected) {
            return Err(RecoveryError::Invalid);
        }
        let prep = protocol.preparation().clone();
        let mut layout = self.protocol_layout(&prep)?;
        let new = layout.attempts.pop().ok_or(RecoveryError::Invalid)?;
        if new.attempt_id != expected.snapshot().id
            || new
                .copies
                .iter()
                .any(|c| c.object.is_some() || c.ciphertext_digest.is_some())
            || layout != expected.snapshot().review.layout
        {
            return Err(RecoveryError::Invalid);
        }
        let mut fixed = FixedFiles::capture(self, catalogue)?;
        fixed.fix_bases(self, &prep)?;
        let mut current = self.protocol_layout(&prep)?;
        let current_new = current.attempts.pop().ok_or(RecoveryError::Invalid)?;
        if current != expected.snapshot().review.layout || current_new != new {
            return Err(RecoveryError::Invalid);
        }
        if fixed.facts.len() + fixed.bases.len() > domain::MAX_DIRECTORY_ENTRIES {
            return Err(RecoveryError::Invalid);
        }
        for index in 0..fixed.bases.len() {
            checkpoint(index, 0)?;
            fixed.check(self)?;
            let name = expected
                .target_name(index as u32)
                .map_err(|_| RecoveryError::Invalid)?;
            let target = File::from(
                fs::openat(
                    &self.dir,
                    &name,
                    OFlags::RDWR
                        | OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::NOFOLLOW
                        | OFlags::NONBLOCK
                        | OFlags::CLOEXEC,
                    Mode::from_bits_retain(0o600),
                )
                .map_err(|_| RecoveryError::Storage)?,
            );
            // Every observed target must still be the EXCL-created descriptor.
            // Failures preserve it; no cleanup can accidentally unlink a swap.
            let mut written = 0;
            loop {
                let read = self
                    .read_file(&name, true, &fixed.directory)?
                    .ok_or(RecoveryError::Invalid)?;
                if read.fact.object
                    != stat_identity_kind(
                        &fs::fstat(&target).map_err(|_| RecoveryError::Storage)?,
                        true,
                    )?
                    || read.bytes != fixed.bases[index].2.bytes[..written]
                {
                    return Err(RecoveryError::Invalid);
                }
                fixed.facts.insert(name.clone(), (true, read.fact));
                checkpoint(index, written)?;
                fixed.check(self)?;
                let end = (written + 64 * 1024).min(fixed.bases[index].2.bytes.len());
                if end == written {
                    break;
                }
                (&target)
                    .write_all(&fixed.bases[index].2.bytes[written..end])
                    .map_err(|_| RecoveryError::Storage)?;
                written = end;
            }
            target.sync_all().map_err(|_| RecoveryError::Storage)?;
            self.dir.sync_all().map_err(|_| RecoveryError::Storage)?;
            fixed.check(self)?;
        }
        fixed.check(self)?;
        let result = self.protocol_layout(&prep)?;
        fixed.check(self)?;
        Ok(result)
    }

    /// An already complete set is synchronized without creating new copies.
    pub(in crate::token) fn sync_complete(
        &self,
        preparation: &Preparation,
    ) -> Result<Layout, RecoveryError> {
        let catalogue = self.catalogue_snapshot()?;
        let protocol = catalogue
            .preparation(preparation.snapshot().id)
            .ok_or(RecoveryError::Invalid)?;
        if protocol.preparation() != preparation || protocol.completion().is_some() {
            return Err(RecoveryError::Invalid);
        }
        let layout = self.protocol_layout(preparation)?;
        layout
            .attempts
            .iter()
            .find(|a| {
                a.copies.iter().enumerate().all(|(i, c)| {
                    c.object.as_ref().is_some_and(|o| {
                        o.size
                            == preparation.snapshot().review.observation.sources[i]
                                .object
                                .size
                    }) && c.ciphertext_digest.as_deref()
                        == Some(
                            preparation.snapshot().review.observation.sources[i]
                                .ciphertext_digest
                                .as_str(),
                        )
                })
            })
            .ok_or(RecoveryError::Invalid)?;
        let mut fixed = FixedFiles::capture(self, catalogue.clone())?;
        fixed.fix_bases(self, preparation)?;
        let mut retained = preparation
            .snapshot()
            .review
            .observation
            .sources
            .iter()
            .map(|s| (s.name.clone(), false))
            .collect::<Vec<_>>();
        for attempt in protocol.attempts() {
            for index in 0..layout.sources.len() {
                retained.push((
                    attempt
                        .target_name(index as u32)
                        .map_err(|_| RecoveryError::Invalid)?,
                    true,
                ));
            }
        }
        // Completion binds every retained partial observation as well as the
        // final whole set. Make each existing observation durable before CAS.
        for (name, archive) in retained {
            fixed.check(self)?;
            if let Some(read) = self.read_file(&name, archive, &fixed.directory)? {
                read.file.sync_all().map_err(|_| RecoveryError::Storage)?;
            }
            fixed.check(self)?;
        }
        self.dir.sync_all().map_err(|_| RecoveryError::Storage)?;
        fixed.check(self)?;
        if self.protocol_layout(preparation)? != layout {
            return Err(RecoveryError::Invalid);
        }
        Ok(layout)
    }

    pub(in crate::token) fn retired_record(
        &self,
        protocol: &domain::disposition::Protocol,
    ) -> Result<PendingPersist, RecoveryError> {
        let catalogue = self.catalogue_snapshot()?;
        if protocol.completion().is_none()
            || catalogue.preparation(protocol.preparation().snapshot().id) != Some(protocol)
        {
            return Err(RecoveryError::Invalid);
        }
        let inspected = self.inspect_with(&catalogue)?;
        if !self.catalogue_unchanged(&catalogue)? {
            return Err(RecoveryError::Invalid);
        }
        Ok(inspected
            .protocols
            .get(&protocol.preparation().snapshot().id)
            .ok_or(RecoveryError::Invalid)?
            .record
            .clone())
    }
}
