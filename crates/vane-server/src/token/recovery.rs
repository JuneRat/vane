//! Small, encrypted write-ahead records for received token rotations.
//! Synchronous fsync is intentional: there is no cancellation point between
//! receiving a pair and recording it. No plaintext reaches the filesystem.
use std::{collections::HashMap, fs::File, path::Path, sync::Arc};

use rustix::fs::{self, FlockOperation, Mode, OFlags};
use vane_core::{
    credentials::Credentials,
    crypto::{MasterKey, RowAad},
    ids::AccountId,
};
use vane_sync::fsops::{self, EntryKind, ReadOutcome};

use super::PendingPersist;

const MAX_RECORD: u64 = 1024 * 1024;
const HEADER: &[u8] = b"vane-token-recovery-v1\0";

/// Fixed messages deliberately exclude decrypted bytes and filesystem paths.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error("token recovery storage is unavailable or already in use")]
    Storage,
    #[error("token recovery record is invalid, conflicting, or cannot be decrypted")]
    Invalid,
}

pub(super) struct Journal {
    dir: File,
    key: Arc<MasterKey>,
}

impl Drop for Journal {
    fn drop(&mut self) {
        // Ownership ends with the last Arc<Journal>, even if a concurrent
        // child spawn temporarily retains a duplicate of this descriptor.
        // Closing only our descriptor can otherwise leave its flock alive.
        let _ = fs::flock(&self.dir, FlockOperation::Unlock);
    }
}

impl Journal {
    pub(super) fn open(data_dir: &Path, key: Arc<MasterKey>) -> Result<Self, RecoveryError> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let parent = File::from(
            fs::open(data_dir, flags, Mode::empty()).map_err(|_| RecoveryError::Storage)?,
        );
        match fs::mkdirat(&parent, "token-recovery", Mode::from_bits_retain(0o700)) {
            Ok(()) => parent.sync_all().map_err(|_| RecoveryError::Storage)?,
            Err(rustix::io::Errno::EXIST) => {}
            Err(_) => return Err(RecoveryError::Storage),
        }
        let dir = File::from(
            fs::openat(&parent, "token-recovery", flags, Mode::empty())
                .map_err(|_| RecoveryError::Storage)?,
        );
        if fs::fstat(&dir).map_err(|_| RecoveryError::Storage)?.st_mode & 0o077 != 0 {
            return Err(RecoveryError::Storage);
        }
        fs::flock(&dir, FlockOperation::NonBlockingLockExclusive)
            .map_err(|_| RecoveryError::Storage)?;
        Ok(Self { dir, key })
    }

    fn records(&self) -> Result<Vec<(AccountId, String)>, RecoveryError> {
        fsops::list_entries(&self.dir)
            .map_err(|_| RecoveryError::Storage)?
            .into_iter()
            .map(|(name, kind)| {
                if kind != EntryKind::Regular
                    || !(name.ends_with(".pending") || name.ends_with(".tmp"))
                {
                    return Err(RecoveryError::Invalid);
                }
                let id = name
                    .get(..36)
                    .and_then(|s| s.parse::<uuid::Uuid>().ok())
                    .ok_or(RecoveryError::Invalid)?;
                Ok((AccountId::from_uuid(id), name))
            })
            .collect()
    }

    fn read(&self, id: AccountId, name: &str) -> Result<PendingPersist, RecoveryError> {
        let ReadOutcome::Content(bytes) =
            fsops::read_regular(&self.dir, name, MAX_RECORD).map_err(|_| RecoveryError::Storage)?
        else {
            return Err(RecoveryError::Invalid);
        };
        let plain = self
            .key
            .open(&bytes, &RowAad::TokenRecovery(id))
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
        Ok(PendingPersist {
            expected_version,
            credentials,
        })
    }

    pub(super) fn load(&self) -> Result<HashMap<AccountId, PendingPersist>, RecoveryError> {
        let mut pending = HashMap::new();
        for (id, name) in self.records()? {
            let record = self.read(id, &name)?;
            if let Some(previous) = pending.insert(id, record.clone())
                && previous != record
            {
                return Err(RecoveryError::Invalid);
            }
        }
        Ok(pending)
    }

    /// Check directory durability support before asking upstream to rotate.
    pub(super) fn preflight(&self) -> Result<(), RecoveryError> {
        self.dir.sync_all().map_err(|_| RecoveryError::Storage)
    }

    pub(super) fn save(&self, id: AccountId, record: &PendingPersist) -> Result<(), RecoveryError> {
        let name = format!("{id}.pending");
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
        plain.extend_from_slice(&record.expected_version.to_be_bytes());
        plain.extend_from_slice(
            &record
                .credentials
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

    pub(super) fn remove(
        &self,
        id: AccountId,
        expected: &PendingPersist,
    ) -> Result<(), RecoveryError> {
        let records = self.records()?;
        for (record_id, name) in &records {
            if *record_id == id && self.read(id, name)? != *expected {
                return Err(RecoveryError::Invalid);
            }
        }
        for (record_id, name) in records {
            if record_id == id {
                fsops::unlink_file(&self.dir, &name).map_err(|_| RecoveryError::Storage)?;
            }
        }
        self.preflight()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use vane_core::secret::SecretString;

    fn record() -> PendingPersist {
        PendingPersist {
            expected_version: 7,
            credentials: Credentials::new(
                SecretString::new("RECOVERY_ACCESS"),
                SecretString::new("RECOVERY_REFRESH"),
                time::OffsetDateTime::now_utc() + time::Duration::hours(2),
                time::OffsetDateTime::now_utc() + time::Duration::days(10),
            )
            .unwrap(),
        }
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
                    next.expected_version += 1;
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
}
