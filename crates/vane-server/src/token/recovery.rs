//! Small, encrypted write-ahead records for received token rotations.
//! Synchronous fsync is intentional: there is no cancellation point between
//! receiving a pair and recording it. No plaintext reaches the filesystem.
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use rustix::fs::{self, AtFlags, Dir, FileType, FlockOperation, Mode, OFlags};
use vane_cloud::credentials::Credentials;
use vane_cloud::recovery_journal::{
    self as domain, Catalogue, DirectoryIdentity, FileIdentity, Observation, SourceSnapshot,
};
use vane_core::{
    crypto::{MasterKey, RowAad},
    ids::AccountId,
};
use vane_library_adapter::fsops;

use vane_cloud::token::{PendingPersist, RecoveryError, RotationJournal};

const MAX_RECORD: u64 = domain::MAX_RECORD_BYTES;
const HEADER: &[u8] = b"vane-token-recovery-v1\0";
mod catalogue;
mod copy;

pub(super) struct Journal {
    parent: File,
    dir: File,
    data_dir: PathBuf,
    owns_lock: bool,
    key: Arc<MasterKey>,
    catalogue: RwLock<Arc<Catalogue>>,
    #[cfg(any(test, feature = "test-hooks"))]
    pub(super) checkpoint: RwLock<Option<super::ArchiveCheckpoint>>,
}

impl Drop for Journal {
    fn drop(&mut self) {
        // Ownership ends with the last Arc<Journal>, even if a concurrent
        // child spawn temporarily retains a duplicate of this descriptor.
        // Closing only our descriptor can otherwise leave its flock alive.
        if self.owns_lock {
            let _ = fs::flock(&self.dir, FlockOperation::Unlock);
        }
    }
}

impl Journal {
    #[cfg(test)]
    pub(super) fn open(data_dir: &Path, key: Arc<MasterKey>) -> Result<Self, RecoveryError> {
        Self::open_with_catalogue(data_dir, key, Catalogue::default())
    }
    pub(super) fn open_with_catalogue(
        data_dir: &Path,
        key: Arc<MasterKey>,
        catalogue: Catalogue,
    ) -> Result<Self, RecoveryError> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let parent = open_data_dir(data_dir)?;
        if !catalogue.is_empty()
            && fs::statat(&parent, "token-recovery", AtFlags::SYMLINK_NOFOLLOW).is_err()
        {
            return Err(RecoveryError::Invalid);
        }
        if catalogue.is_empty() {
            match fs::mkdirat(&parent, "token-recovery", Mode::from_bits_retain(0o700)) {
                Ok(()) => parent.sync_all().map_err(|_| RecoveryError::Storage)?,
                Err(rustix::io::Errno::EXIST) => {}
                Err(_) => return Err(RecoveryError::Storage),
            }
        }
        let dir = File::from(
            fs::openat(&parent, "token-recovery", flags, Mode::empty())
                .map_err(|_| RecoveryError::Storage)?,
        );
        fs::flock(&dir, FlockOperation::NonBlockingLockExclusive)
            .map_err(|_| RecoveryError::Storage)?;
        let journal = Self {
            parent,
            dir,
            data_dir: data_dir.into(),
            owns_lock: true,
            key,
            catalogue: RwLock::new(Arc::new(catalogue)),
            #[cfg(any(test, feature = "test-hooks"))]
            checkpoint: RwLock::new(None),
        };
        journal.directory_identity()?;
        Ok(journal)
    }

    /// No creation, synchronization or locks in the recovery-only verifier.
    pub(super) fn verify_readonly(
        data_dir: &Path,
        key: Arc<MasterKey>,
    ) -> Result<usize, RecoveryError> {
        Self::verify_readonly_with_catalogue(data_dir, key, Catalogue::default())
    }
    pub(super) fn verify_readonly_with_catalogue(
        data_dir: &Path,
        key: Arc<MasterKey>,
        catalogue: Catalogue,
    ) -> Result<usize, RecoveryError> {
        let parent = open_data_dir(data_dir)?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let dir = match fs::openat(&parent, "token-recovery", flags, Mode::empty()) {
            Ok(dir) => File::from(dir),
            Err(rustix::io::Errno::NOENT) if catalogue.is_empty() => return Ok(0),
            Err(_) => return Err(RecoveryError::Storage),
        };
        let journal = Self {
            parent,
            dir,
            data_dir: data_dir.into(),
            owns_lock: false,
            key,
            catalogue: RwLock::new(Arc::new(catalogue)),
            #[cfg(any(test, feature = "test-hooks"))]
            checkpoint: RwLock::new(None),
        };
        Ok(journal.load()?.len())
    }

    pub(super) fn directory_identity(&self) -> Result<DirectoryIdentity, RecoveryError> {
        let parent = fs::fstat(&self.parent).map_err(|_| RecoveryError::Storage)?;
        let current = open_data_dir(&self.data_dir)?;
        let current = fs::fstat(&current).map_err(|_| RecoveryError::Storage)?;
        let dir = fs::fstat(&self.dir).map_err(|_| RecoveryError::Storage)?;
        let named = fs::statat(&self.parent, "token-recovery", AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| RecoveryError::Storage)?;
        if (parent.st_dev, parent.st_ino) != (current.st_dev, current.st_ino)
            || (dir.st_dev, dir.st_ino) != (named.st_dev, named.st_ino)
            || !FileType::from_raw_mode(named.st_mode).is_dir()
        {
            return Err(RecoveryError::Invalid);
        }
        let identity = DirectoryIdentity {
            parent_device: parent.st_dev.to_string(),
            parent_inode: parent.st_ino.to_string(),
            device: dir.st_dev.to_string(),
            inode: dir.st_ino.to_string(),
            owner: dir.st_uid.to_string(),
            mode: permission_bits(dir.st_mode),
        };
        identity.validate().map_err(|_| RecoveryError::Invalid)?;
        Ok(identity)
    }

    fn records(&self) -> Result<Vec<(AccountId, String)>, RecoveryError> {
        let catalogue = self.catalogue_snapshot()?;
        self.records_with(&catalogue)
    }
    fn records_with(
        &self,
        catalogue: &Catalogue,
    ) -> Result<Vec<(AccountId, String)>, RecoveryError> {
        self.directory_identity()?;
        let mut records = Vec::new();
        for entry in Dir::read_from(&self.dir).map_err(|_| RecoveryError::Storage)? {
            let entry = entry.map_err(|_| RecoveryError::Storage)?;
            let raw = entry.file_name().to_bytes();
            if raw == b"." || raw == b".." {
                continue;
            }
            if records.len() >= domain::MAX_DIRECTORY_ENTRIES {
                return Err(RecoveryError::Invalid);
            }
            let name = std::str::from_utf8(raw)
                .map_err(|_| RecoveryError::Invalid)?
                .to_owned();
            let id = name
                .get(..36)
                .and_then(|s| s.parse::<uuid::Uuid>().ok())
                .ok_or(RecoveryError::Invalid)?;
            if !domain::source_name(id, &name) && catalogue.reference(&name).is_none() {
                return Err(RecoveryError::Invalid);
            }
            records.push((AccountId::from_uuid(id), name));
        }
        records.sort_by(|a, b| a.1.cmp(&b.1));
        Ok(records)
    }

    fn read(&self, id: AccountId, name: &str) -> Result<PendingPersist, RecoveryError> {
        Ok(self.read_snapshot(id, name)?.0)
    }

    fn read_snapshot(
        &self,
        id: AccountId,
        name: &str,
    ) -> Result<(PendingPersist, SourceSnapshot), RecoveryError> {
        if !domain::source_name(id.as_uuid(), name) {
            return Err(RecoveryError::Invalid);
        }
        let dir = self.directory_identity()?;
        let file = File::from(
            fs::openat(
                &self.dir,
                name,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| RecoveryError::Storage)?,
        );
        let object = file_identity(&file)?;
        if object.owner != dir.owner {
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
            || object != file_identity(&file)?
            || object != stat_identity(&named)?
            || self.directory_identity()? != dir
        {
            return Err(RecoveryError::Invalid);
        }
        let record = self.decode(id, &bytes)?;
        let source = SourceSnapshot {
            name: name.into(),
            expected_version: record.expected_version().to_string(),
            ciphertext_digest: blake3::hash(&bytes).to_hex().to_string(),
            object,
        };
        Ok((record, source))
    }
    fn decode(&self, id: AccountId, bytes: &[u8]) -> Result<PendingPersist, RecoveryError> {
        let plain = self
            .key
            .open(bytes, &RowAad::TokenRecovery(id))
            .map_err(|_| RecoveryError::Invalid)?;
        let body = plain.strip_prefix(HEADER).ok_or(RecoveryError::Invalid)?;
        let version: [u8; 8] = body
            .get(..8)
            .ok_or(RecoveryError::Invalid)?
            .try_into()
            .map_err(|_| RecoveryError::Invalid)?;
        let expected_version = u64::from_be_bytes(version);
        if expected_version == 0 || expected_version >= i64::MAX as u64 {
            return Err(RecoveryError::Invalid);
        }
        let credentials =
            Credentials::from_envelope_plaintext(&body[8..]).map_err(|_| RecoveryError::Invalid)?;
        PendingPersist::new(expected_version, credentials)
    }

    pub(super) fn observe(
        &self,
        account: AccountId,
        expected: &PendingPersist,
    ) -> domain::Result<Observation> {
        let catalogue = self
            .catalogue_snapshot()
            .map_err(|_| domain::Error::Invalid)?;
        let inspected = self
            .inspect_with(&catalogue)
            .map_err(|_| domain::Error::Invalid)?;
        if inspected.pending.get(&account) != Some(expected) {
            return Err(domain::Error::Changed);
        }
        let directory = self
            .directory_identity()
            .map_err(|_| domain::Error::Invalid)?;
        let mut sources = Vec::new();
        let mut previous = None;
        let names = self
            .records_with(&catalogue)
            .map_err(|_| domain::Error::Invalid)?;
        for (id, name) in &names {
            if *id != account {
                continue;
            }
            if let Some(reference) = catalogue.reference(name) {
                use domain::catalogue::Reference;
                if matches!(reference, Reference::Archive { .. })
                    || catalogue
                        .protocols()
                        .get(reference.protocol())
                        .is_none_or(|p| p.completion().is_some())
                {
                    continue;
                }
            }
            if sources.len() >= domain::MAX_ACCOUNT_RECORDS {
                return Err(domain::Error::Invalid);
            }
            let (record, source) = self
                .read_snapshot(*id, name)
                .map_err(|_| domain::Error::Invalid)?;
            if &record != expected {
                return Err(domain::Error::Changed);
            }
            if previous.as_ref().is_some_and(|p| *p != record) {
                return Err(domain::Error::Invalid);
            }
            previous = Some(record);
            sources.push(source);
        }
        if self
            .directory_identity()
            .map_err(|_| domain::Error::Invalid)?
            != directory
            || self.records().map_err(|_| domain::Error::Invalid)? != names
            || !self
                .catalogue_unchanged(&catalogue)
                .map_err(|_| domain::Error::Changed)?
        {
            return Err(domain::Error::Changed);
        }
        let observation = Observation { directory, sources };
        observation.validate(account)?;
        Ok(observation)
    }
}

fn open_data_dir(path: &Path) -> Result<File, RecoveryError> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // The configured root follows RootDir's existing contract (including OS
    // ancestor aliases such as /var). Its final component and every child are
    // no-follow; re-opening this path checks that the configured object stayed.
    Ok(File::from(
        fs::open(path, flags, Mode::empty()).map_err(|_| RecoveryError::Storage)?,
    ))
}
fn permission_bits(mode: impl Into<u32>) -> u32 {
    // Raw stat modes are u16 on macOS and u32 on Linux.
    mode.into() & 0o7777
}
fn file_identity(file: &File) -> Result<FileIdentity, RecoveryError> {
    stat_identity(&fs::fstat(file).map_err(|_| RecoveryError::Storage)?)
}
fn stat_identity(stat: &fs::Stat) -> Result<FileIdentity, RecoveryError> {
    stat_identity_kind(stat, false)
}
fn stat_identity_kind(stat: &fs::Stat, archive: bool) -> Result<FileIdentity, RecoveryError> {
    if !FileType::from_raw_mode(stat.st_mode).is_file() || stat.st_nlink != 1 {
        return Err(RecoveryError::Invalid);
    }
    let identity = FileIdentity {
        device: stat.st_dev.to_string(),
        inode: stat.st_ino.to_string(),
        owner: stat.st_uid.to_string(),
        size: stat.st_size.to_string(),
        mode: permission_bits(stat.st_mode),
        links: 1,
        modified_seconds: stat.st_mtime.to_string(),
        modified_nanos: u32::try_from(stat.st_mtime_nsec).map_err(|_| RecoveryError::Invalid)?,
        changed_seconds: stat.st_ctime.to_string(),
        changed_nanos: u32::try_from(stat.st_ctime_nsec).map_err(|_| RecoveryError::Invalid)?,
    };
    if archive {
        identity.validate_archive()
    } else {
        identity.validate()
    }
    .map_err(|_| RecoveryError::Invalid)?;
    Ok(identity)
}

impl RotationJournal for Journal {
    fn load(&self) -> Result<HashMap<AccountId, PendingPersist>, RecoveryError> {
        let catalogue = self.catalogue_snapshot()?;
        let inspected = self.inspect_with(&catalogue)?;
        if !self.catalogue_unchanged(&catalogue)? {
            return Err(RecoveryError::Invalid);
        }
        Ok(inspected.pending)
    }

    /// Check directory durability support before asking upstream to rotate.
    fn preflight(&self) -> Result<(), RecoveryError> {
        let before = self.directory_identity()?;
        self.dir.sync_all().map_err(|_| RecoveryError::Storage)?;
        if self.directory_identity()? != before {
            return Err(RecoveryError::Invalid);
        }
        Ok(())
    }

    fn save(&self, id: AccountId, record: &PendingPersist) -> Result<(), RecoveryError> {
        let catalogue = self.catalogue_snapshot()?;
        if catalogue.protocols().iter().any(|p| {
            p.preparation().snapshot().review.account_id == id.as_uuid() && p.completion().is_none()
        }) {
            return Err(RecoveryError::Invalid);
        }
        let base_name = format!("{id}.pending");
        let name = if catalogue.reference(&base_name).is_some() {
            let inspected = self.inspect_with(&catalogue)?;
            if let Some(active) = inspected.pending.get(&id) {
                if active != record {
                    return Err(RecoveryError::Invalid);
                }
                return self.preflight();
            }
            format!("{id}.{}.pending", uuid::Uuid::now_v7())
        } else {
            base_name
        };
        if !self.catalogue_unchanged(&catalogue)? {
            return Err(RecoveryError::Invalid);
        }
        if fsops::entry_kind(&self.dir, &name)
            .map_err(|_| RecoveryError::Storage)?
            .is_some()
        {
            if self.read(id, &name)? != *record {
                return Err(RecoveryError::Invalid);
            }
            return self.preflight();
        }
        let mut plain = HEADER.to_vec();
        plain.extend_from_slice(&record.expected_version().to_be_bytes());
        plain.extend_from_slice(
            &record
                .credentials()
                .to_envelope_plaintext()
                .map_err(|_| RecoveryError::Invalid)?,
        );
        let sealed = self
            .key
            .seal(&plain, &RowAad::TokenRecovery(id))
            .map_err(|_| RecoveryError::Invalid)?;
        if sealed.len() as u64 > MAX_RECORD {
            return Err(RecoveryError::Invalid);
        }
        let temp = format!("{id}.{}.tmp", uuid::Uuid::now_v7());
        let file = File::from(
            fs::openat(
                &self.dir,
                &temp,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_retain(0o600),
            )
            .map_err(|_| RecoveryError::Storage)?,
        );
        fsops::write_all(&file, &sealed, true).map_err(|_| RecoveryError::Storage)?;
        // Preserve even a temporary record on failure; restart loads complete
        // temp envelopes too and refuses malformed/truncated records.
        fsops::rename_noreplace(&self.dir, &temp, &name).map_err(|_| RecoveryError::Storage)?;
        self.preflight()
    }

    fn remove(&self, id: AccountId, expected: &PendingPersist) -> Result<(), RecoveryError> {
        let catalogue = self.catalogue_snapshot()?;
        if catalogue.protocols().iter().any(|p| {
            p.preparation().snapshot().review.account_id == id.as_uuid() && p.completion().is_none()
        }) {
            return Err(RecoveryError::Invalid);
        }
        self.inspect_with(&catalogue)?;
        let directory = self.directory_identity()?;
        let records = self.records_with(&catalogue)?;
        let mut removable = Vec::new();
        for (record_id, name) in &records {
            if *record_id == id && catalogue.reference(name).is_none() {
                let (record, source) = self.read_snapshot(id, name)?;
                if record != *expected {
                    return Err(RecoveryError::Invalid);
                }
                removable.push(source);
            }
        }
        if self.directory_identity()? != directory
            || self.records_with(&catalogue)? != records
            || !self.catalogue_unchanged(&catalogue)?
        {
            return Err(RecoveryError::Invalid);
        }
        for source in removable {
            if self.read_snapshot(id, &source.name)?.1 != source {
                return Err(RecoveryError::Invalid);
            }
            fsops::unlink_file(&self.dir, &source.name).map_err(|_| RecoveryError::Storage)?;
        }
        self.preflight()
    }

    fn verify_retired(
        &self,
        id: AccountId,
        expected: &PendingPersist,
    ) -> Result<(), RecoveryError> {
        let catalogue = self.catalogue_snapshot()?;
        let inspected = self.inspect_with(&catalogue)?;
        if !self.catalogue_unchanged(&catalogue)?
            || !catalogue.protocols().iter().any(|p| {
                p.completion().is_some()
                    && p.preparation().snapshot().review.account_id == id.as_uuid()
                    && inspected
                        .protocols
                        .get(&p.preparation().snapshot().id)
                        .is_some_and(|f| f.record == *expected)
            })
        {
            return Err(RecoveryError::Invalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use vane_core::secret::SecretString;

    pub(super) fn record() -> PendingPersist {
        PendingPersist::new(
            7,
            Credentials::new(
                SecretString::new("RECOVERY_ACCESS"),
                SecretString::new("RECOVERY_REFRESH"),
                time::OffsetDateTime::now_utc() + time::Duration::hours(2),
                time::OffsetDateTime::now_utc() + time::Duration::days(10),
            )
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn journal_releases_ownership_before_duplicate_descriptors_close() {
        let root = tempfile::tempdir().unwrap();
        let key = Arc::new(MasterKey::from_high_entropy([42; 32]));
        let owner = Arc::new(Journal::open(root.path(), key.clone()).unwrap());
        let worker = owner.clone();
        // Model a descriptor inherited while another thread starts a child.
        let duplicate = owner.dir.try_clone().unwrap();
        drop(owner);
        assert!(Journal::open(root.path(), key.clone()).is_err());
        drop(worker);
        let restarted = Journal::open(root.path(), key.clone()).unwrap();
        drop(duplicate);
        assert!(Journal::open(root.path(), key.clone()).is_err());
        drop(restarted);
        assert!(Journal::open(root.path(), key).is_ok());
    }

    #[test]
    fn journal_is_private_exclusive_atomic_and_recovers_complete_temp_files() {
        let root = tempfile::tempdir().unwrap();
        let key = Arc::new(MasterKey::from_high_entropy([42; 32]));
        let journal = Journal::open(root.path(), key.clone()).unwrap();
        assert!(Journal::open(root.path(), key.clone()).is_err());
        let id = AccountId::generate();
        let record = record();
        journal.save(id, &record).unwrap();
        let path = root.path().join(format!("token-recovery/{id}.pending"));
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let encrypted = std::fs::read(&path).unwrap();
        assert!(
            key.open(&encrypted, &RowAad::Account(id)).is_err(),
            "domain separation"
        );
        assert!(
            key.open(&encrypted, &RowAad::TokenRecovery(AccountId::generate()))
                .is_err(),
            "account binding"
        );
        std::fs::rename(&path, path.with_extension("complete.tmp")).unwrap();
        drop(journal);
        let restarted = Journal::open(root.path(), key).unwrap();
        assert!(restarted.load().unwrap().get(&id) == Some(&record));
        restarted.save(id, &record).unwrap();
        assert_eq!(restarted.records().unwrap().len(), 2);
        restarted.remove(id, &record).unwrap();
        assert!(restarted.load().unwrap().is_empty());
    }

    #[test]
    fn journal_refuses_corruption_wrong_key_symlinks_and_conflicting_records() {
        for failure in ["truncated", "tampered", "wrong-key", "symlink", "conflict"] {
            let root = tempfile::tempdir().unwrap();
            let key = Arc::new(MasterKey::from_high_entropy([42; 32]));
            let journal = Journal::open(root.path(), key.clone()).unwrap();
            let id = AccountId::generate();
            let record = record();
            journal.save(id, &record).unwrap();
            let path = root.path().join(format!("token-recovery/{id}.pending"));
            let bytes = std::fs::read(&path).unwrap();
            let mut changed_key = key.clone();
            match failure {
                "truncated" => std::fs::write(&path, &bytes[..4]).unwrap(),
                "tampered" => {
                    let mut bad = bytes.clone();
                    let end = bad.len() - 1;
                    bad[end] ^= 1;
                    std::fs::write(&path, bad).unwrap();
                }
                "wrong-key" => changed_key = Arc::new(MasterKey::from_high_entropy([43; 32])),
                "symlink" => {
                    std::fs::remove_file(&path).unwrap();
                    symlink(root.path().join("unmanaged"), &path).unwrap();
                }
                "conflict" => {
                    std::fs::rename(&path, path.with_extension("saved.tmp")).unwrap();
                    let mut next = record.clone();
                    next = PendingPersist::new(
                        next.expected_version() + 1,
                        next.credentials().clone(),
                    )
                    .unwrap();
                    journal.save(id, &next).unwrap();
                }
                _ => unreachable!(),
            }
            drop(journal);
            let restored = Journal::open(root.path(), changed_key).unwrap();
            assert!(restored.load().is_err(), "{failure}");
            assert!(
                std::fs::symlink_metadata(&path).is_ok(),
                "bad records preserved"
            );
        }
    }

    #[test]
    fn readonly_verification_does_not_create_lock_or_rewrite_files() {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().unwrap();
        let key = Arc::new(MasterKey::from_high_entropy([42; 32]));
        assert_eq!(
            Journal::verify_readonly(root.path(), key.clone()).unwrap(),
            0
        );
        assert!(!root.path().join("token-recovery").exists());
        let journal = Journal::open(root.path(), key.clone()).unwrap();
        let id = AccountId::generate();
        journal.save(id, &record()).unwrap();
        let path = root.path().join(format!("token-recovery/{id}.pending"));
        let before = std::fs::metadata(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            Journal::verify_readonly(root.path(), key.clone()).unwrap(),
            1,
            "read-only verifier takes no ownership lock"
        );
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!(
            (
                before.ino(),
                before.len(),
                before.mtime(),
                before.mtime_nsec(),
                before.ctime(),
                before.ctime_nsec()
            ),
            (
                after.ino(),
                after.len(),
                after.mtime(),
                after.mtime_nsec(),
                after.ctime(),
                after.ctime_nsec()
            )
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        drop(journal);
        std::fs::set_permissions(
            root.path().join("token-recovery"),
            std::fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        assert_eq!(Journal::verify_readonly(root.path(), key).unwrap(), 1);
        std::fs::set_permissions(
            root.path().join("token-recovery"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }

    #[test]
    fn observations_bind_exact_ciphertext_and_current_objects_and_refuse_foreign_sources() {
        let root = tempfile::tempdir().unwrap();
        let key = Arc::new(MasterKey::from_high_entropy([42; 32]));
        let journal = Journal::open(root.path(), key.clone()).unwrap();
        let id = AccountId::generate();
        let record = record();
        journal.save(id, &record).unwrap();
        let path = root.path().join(format!("token-recovery/{id}.pending"));
        let bytes = std::fs::read(&path).unwrap();
        let original = journal.observe(id, &record).unwrap();
        let copy = path.with_extension("complete.tmp");
        std::fs::copy(&path, &copy).unwrap();
        let duplicated = journal.observe(id, &record).unwrap();
        assert_eq!(duplicated.sources.len(), 2);
        assert!(
            duplicated
                .sources
                .iter()
                .all(|s| s.ciphertext_digest == original.sources[0].ciphertext_digest)
        );
        std::fs::remove_file(&copy).unwrap();
        std::fs::copy(&path, &copy).unwrap();
        std::fs::rename(&copy, &path).unwrap();
        let replaced = journal.observe(id, &record).unwrap();
        assert_ne!(
            original.sources[0].object, replaced.sources[0].object,
            "identical bytes do not preserve an old object identity"
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        for failure in ["hardlink", "permissions", "unknown", "different"] {
            match failure {
                "hardlink" => std::fs::hard_link(&path, &copy).unwrap(),
                "permissions" => {
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap()
                }
                "unknown" => std::fs::write(
                    root.path().join("token-recovery/outside.archive"),
                    b"outside",
                )
                .unwrap(),
                "different" => {
                    let next = PendingPersist::new(
                        record.expected_version() + 1,
                        record.credentials().clone(),
                    )
                    .unwrap();
                    assert!(journal.observe(id, &next).is_err());
                    continue;
                }
                _ => unreachable!(),
            }
            assert!(journal.observe(id, &record).is_err(), "{failure}");
            assert!(journal.load().is_err(), "{failure}");
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            match failure {
                "hardlink" => std::fs::remove_file(&copy).unwrap(),
                "permissions" => {
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap()
                }
                "unknown" => {
                    std::fs::remove_file(root.path().join("token-recovery/outside.archive"))
                        .unwrap()
                }
                _ => unreachable!(),
            }
        }
        drop(journal);
    }

    #[test]
    fn renamed_roots_and_symlinked_journal_directories_are_preserved_and_refused() {
        for swap in ["directory", "parent"] {
            let root = tempfile::tempdir().unwrap();
            let key = Arc::new(MasterKey::from_high_entropy([42; 32]));
            let data = root.path().join("data");
            std::fs::create_dir(&data).unwrap();
            let journal = Journal::open(&data, key.clone()).unwrap();
            let id = AccountId::generate();
            let record = record();
            journal.save(id, &record).unwrap();
            let saved = root.path().join("original");
            let foreign = root.path().join("foreign");
            std::fs::create_dir(&foreign).unwrap();
            match swap {
                "directory" => {
                    std::fs::rename(data.join("token-recovery"), &saved).unwrap();
                    symlink(&foreign, data.join("token-recovery")).unwrap();
                }
                "parent" => {
                    std::fs::rename(&data, &saved).unwrap();
                    std::fs::create_dir(&data).unwrap();
                }
                _ => unreachable!(),
            }
            let source = if swap == "directory" {
                saved.join(format!("{id}.pending"))
            } else {
                saved.join(format!("token-recovery/{id}.pending"))
            };
            let bytes = std::fs::read(&source).unwrap();
            assert!(journal.observe(id, &record).is_err());
            assert!(journal.load().is_err());
            assert!(journal.preflight().is_err());
            assert_eq!(std::fs::read(&source).unwrap(), bytes);
            assert_eq!(std::fs::read_dir(&foreign).unwrap().count(), 0);
            if swap == "directory" {
                assert!(Journal::verify_readonly(&data, key).is_err());
            }
        }
    }
    #[test]
    fn journal_loading_refuses_excess_duplicates_without_discarding_them() {
        let root = tempfile::tempdir().unwrap();
        let key = Arc::new(MasterKey::from_high_entropy([42; 32]));
        let journal = Journal::open(root.path(), key.clone()).unwrap();
        let id = AccountId::generate();
        let record = record();
        journal.save(id, &record).unwrap();
        let path = root.path().join(format!("token-recovery/{id}.pending"));
        let bytes = std::fs::read(&path).unwrap();
        for i in 0..domain::MAX_ACCOUNT_RECORDS {
            std::fs::copy(
                &path,
                root.path().join(format!("token-recovery/{id}.{i:03}.tmp")),
            )
            .unwrap();
        }
        assert!(journal.load().is_err());
        assert!(journal.observe(id, &record).is_err());
        assert!(Journal::verify_readonly(root.path(), key).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(
            std::fs::read_dir(root.path().join("token-recovery"))
                .unwrap()
                .count(),
            domain::MAX_ACCOUNT_RECORDS + 1
        );
    }
}
