use super::*;
use domain::disposition::{
    Action, Attempt, Completion, CopyReview, CopyReviewSnapshot, Preparation, ProtocolSnapshot,
};
use domain::{Review, ReviewSnapshot};
use std::os::unix::fs::{PermissionsExt, symlink};
use vane_cloud::recovery_authorization::AuthorizationSnapshot;

struct Fixture {
    root: tempfile::TempDir,
    key: Arc<MasterKey>,
    journal: Arc<Journal>,
    account: AccountId,
    record: PendingPersist,
    protocol: Protocol,
}
impl Fixture {
    fn new(two: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let key = Arc::new(MasterKey::from_high_entropy([42; 32]));
        let journal = Arc::new(Journal::open(root.path(), key.clone()).unwrap());
        let account = AccountId::generate();
        let record = super::super::tests::record();
        journal.save(account, &record).unwrap();
        if two {
            std::fs::copy(
                root.path()
                    .join(format!("token-recovery/{account}.pending")),
                root.path()
                    .join(format!("token-recovery/{account}.complete.tmp")),
            )
            .unwrap();
        }
        let observation = journal.observe(account, &record).unwrap();
        let epoch = uuid::Uuid::now_v7();
        let review = Review::restore(ReviewSnapshot {
            version: 1,
            epoch,
            account_id: account.as_uuid(),
            authorization: AuthorizationSnapshot {
                version: 1,
                epoch,
                account_id: account.as_uuid(),
                auth_session_id: uuid::Uuid::now_v7(),
                token_version: "2".into(),
                user_id: "90071992547409931234".into(),
                credential_digest: "a".repeat(64),
            },
            binding_digest: "b".repeat(64),
            observation,
        })
        .unwrap();
        let prep = Preparation::new(
            uuid::Uuid::now_v7(),
            &review,
            &review.hash().unwrap(),
            Action::SupersedeByReauthorization,
        )
        .unwrap();
        let protocol = Protocol::restore(ProtocolSnapshot {
            preparation: prep.snapshot().clone(),
            attempts: vec![],
            completion: None,
        })
        .unwrap();
        let fixture = Self {
            root,
            key,
            journal,
            account,
            record,
            protocol,
        };
        fixture.publish();
        fixture
    }
    fn publish(&self) {
        let previous = self.journal.catalogue_snapshot().unwrap();
        self.journal
            .publish_catalogue(
                &previous,
                Catalogue::new(vec![self.protocol.clone()]).unwrap(),
            )
            .unwrap();
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join("token-recovery").join(name)
    }
    fn bytes(&self, index: usize) -> Vec<u8> {
        std::fs::read(
            self.path(
                &self
                    .protocol
                    .preparation()
                    .snapshot()
                    .review
                    .observation
                    .sources[index]
                    .name,
            ),
        )
        .unwrap()
    }
    fn layout(&self) -> Layout {
        self.journal
            .inspect_protocol(
                &self.protocol,
                &self.journal.directory_identity().unwrap(),
                &mut BTreeMap::new(),
            )
            .unwrap()
            .1
    }
    fn review(&self) -> CopyReview {
        let s = &self.protocol.preparation().snapshot().review;
        CopyReview::restore(
            CopyReviewSnapshot {
                version: 1,
                preparation_id: self.protocol.preparation().snapshot().id,
                preparation_hash: self.protocol.preparation().hash().unwrap(),
                epoch: s.epoch,
                account_id: s.account_id,
                authorization: s.authorization.clone(),
                binding_digest: s.binding_digest.clone(),
                layout: self.layout(),
            },
            self.protocol.preparation(),
            self.protocol.attempts(),
        )
        .unwrap()
    }
    fn attempt(&mut self) -> Attempt {
        let a = Attempt::new(
            uuid::Uuid::now_v7(),
            &self.review(),
            self.protocol.preparation(),
            self.protocol.attempts(),
        )
        .unwrap();
        let mut s = self.protocol.snapshot();
        s.attempts.push(a.snapshot().clone());
        self.protocol = Protocol::restore(s).unwrap();
        self.publish();
        a
    }
    fn write(&self, a: &Attempt, index: usize, length: Option<usize>) {
        let bytes = self.bytes(index);
        let path = self.path(&a.target_name(index as u32).unwrap());
        std::fs::write(&path, &bytes[..length.unwrap_or(bytes.len())]).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    fn complete(&mut self) {
        let c = Completion::new(
            uuid::Uuid::now_v7(),
            &self.review(),
            self.protocol.preparation(),
            self.protocol.attempts(),
        )
        .unwrap();
        let mut s = self.protocol.snapshot();
        s.completion = Some(c.snapshot().clone());
        self.protocol = Protocol::restore(s).unwrap();
        self.publish();
    }
}

#[test]
fn preparation_and_absent_or_exact_prefix_copies_keep_the_original_pending() {
    let mut f = Fixture::new(true);
    let a = f.attempt();
    assert!(f.journal.load().unwrap().get(&f.account) == Some(&f.record));
    f.write(&a, 0, Some(0));
    f.write(&a, 1, Some(31));
    assert!(f.journal.load().unwrap().get(&f.account) == Some(&f.record));
    assert_eq!(
        f.layout().attempts[0].copies[0]
            .object
            .as_ref()
            .unwrap()
            .size,
        "0"
    );
    assert!(f.journal.remove(f.account, &f.record).is_err());
    assert!(f.journal.save(f.account, &f.record).is_err());
    assert!(f.journal.verify_retired(f.account, &f.record).is_err());
    assert_eq!(std::fs::read_dir(f.path("")).unwrap().count(), 4);
}

#[test]
fn prefix_bytes_are_checked_even_when_the_prefix_digest_is_well_formed() {
    let mut f = Fixture::new(false);
    let a = f.attempt();
    f.write(&a, 0, Some(31));
    let path = f.path(&a.target_name(0).unwrap());
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[10] ^= 1;
    std::fs::write(&path, &bytes).unwrap();
    assert!(f.journal.load().is_err());
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[test]
fn every_index_needs_a_complete_aad_checked_basis_and_equal_records() {
    for failure in ["missing-basis", "wrong-aad", "wrong-version", "wrong-key"] {
        let mut f = Fixture::new(true);
        let a = f.attempt();
        f.write(&a, 0, None);
        f.write(&a, 1, Some(31));
        let original = f
            .protocol
            .preparation()
            .snapshot()
            .review
            .observation
            .sources[1]
            .name
            .clone();
        if failure == "missing-basis" {
            std::fs::remove_file(f.path(&original)).unwrap();
        }
        if failure == "wrong-aad" || failure == "wrong-version" {
            // A perfectly decryptable envelope for another account or version
            // still cannot replace the exact preparation ciphertext.
            let mut plain = HEADER.to_vec();
            plain.extend_from_slice(&8u64.to_be_bytes());
            plain.extend_from_slice(&f.record.credentials().to_envelope_plaintext().unwrap());
            let id = if failure == "wrong-aad" {
                AccountId::generate()
            } else {
                f.account
            };
            let bytes = f.key.seal(&plain, &RowAad::TokenRecovery(id)).unwrap();
            std::fs::write(f.path(&original), bytes).unwrap();
        }
        let key = if failure == "wrong-key" {
            Arc::new(MasterKey::from_high_entropy([43; 32]))
        } else {
            f.key.clone()
        };
        assert!(
            Journal::verify_readonly_with_catalogue(
                f.root.path(),
                key,
                Catalogue::new(vec![f.protocol]).unwrap()
            )
            .is_err(),
            "{failure}"
        );
    }
}

#[test]
fn full_archives_recover_missing_originals_but_partial_archives_do_not() {
    let mut f = Fixture::new(true);
    let a = f.attempt();
    f.write(&a, 0, None);
    f.write(&a, 1, None);
    for s in &f
        .protocol
        .preparation()
        .snapshot()
        .review
        .observation
        .sources
    {
        std::fs::remove_file(f.path(&s.name)).unwrap();
    }
    assert!(f.journal.load().unwrap().get(&f.account) == Some(&f.record));
    f.complete();
    assert!(f.journal.load().unwrap().is_empty());
    f.journal.verify_retired(f.account, &f.record).unwrap();
}

#[test]
fn completion_preserves_all_files_and_normal_refresh_uses_a_new_active_name() {
    let mut f = Fixture::new(false);
    let a = f.attempt();
    f.write(&a, 0, None);
    f.complete();
    let original = f.path(&format!("{}.pending", f.account));
    let old_bytes = std::fs::read(&original).unwrap();
    f.journal.remove(f.account, &f.record).unwrap();
    assert_eq!(std::fs::read(&original).unwrap(), old_bytes);
    let newer = PendingPersist::new(8, f.record.credentials().clone()).unwrap();
    f.journal.save(f.account, &newer).unwrap();
    f.journal.save(f.account, &newer).unwrap();
    assert_eq!(std::fs::read_dir(f.path("")).unwrap().count(), 3);
    assert!(f.journal.load().unwrap().get(&f.account) == Some(&newer));
    assert!(f.journal.remove(f.account, &f.record).is_err());
    f.journal.remove(f.account, &newer).unwrap();
    assert!(f.journal.load().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(f.path("")).unwrap().count(), 2);
    assert_eq!(std::fs::read(&original).unwrap(), old_bytes);
    drop(f.journal);
    let restarted = Journal::open_with_catalogue(
        f.root.path(),
        f.key,
        Catalogue::new(vec![f.protocol]).unwrap(),
    )
    .unwrap();
    assert!(restarted.load().unwrap().is_empty());
}

#[test]
fn missing_legacy_original_is_never_recreated_after_completion() {
    let mut f = Fixture::new(false);
    let a = f.attempt();
    f.write(&a, 0, None);
    f.complete();
    let legacy = f.path(&format!("{}.pending", f.account));
    std::fs::remove_file(&legacy).unwrap();
    let newer = PendingPersist::new(8, f.record.credentials().clone()).unwrap();
    f.journal.save(f.account, &newer).unwrap();
    assert!(!legacy.exists());
    assert!(f.journal.load().unwrap().get(&f.account) == Some(&newer));
}

#[test]
fn completed_receipts_require_the_final_set_and_exact_retained_partial_content() {
    for failure in [
        "missing-final",
        "missing-prefix",
        "changed-prefix",
        "absent-added",
        "original-changed",
        "oversize",
    ] {
        let mut f = Fixture::new(true);
        let a = f.attempt();
        f.write(&a, 0, Some(31));
        let b = f.attempt();
        f.write(&b, 0, None);
        f.write(&b, 1, None);
        f.complete();
        let partial = f.path(&a.target_name(0).unwrap());
        match failure {
            "missing-final" => std::fs::remove_file(f.path(&b.target_name(1).unwrap())).unwrap(),
            "missing-prefix" => std::fs::remove_file(&partial).unwrap(),
            "changed-prefix" => std::fs::write(&partial, &f.bytes(0)[..32]).unwrap(),
            "absent-added" => f.write(&a, 1, Some(0)),
            "original-changed" => std::fs::write(
                f.path(
                    &f.protocol
                        .preparation()
                        .snapshot()
                        .review
                        .observation
                        .sources[0]
                        .name,
                ),
                b"foreign",
            )
            .unwrap(),
            "oversize" => {
                let file = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&partial)
                    .unwrap();
                file.set_len(MAX_RECORD + 1).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(f.journal.load().is_err(), "{failure}");
    }
}

#[test]
fn registered_targets_still_refuse_symlinks_hardlinks_public_modes_and_foreign_names() {
    for failure in ["symlink", "hardlink", "mode", "foreign-name", "zero-source"] {
        let mut f = Fixture::new(false);
        let a = f.attempt();
        let target = f.path(&a.target_name(0).unwrap());
        let external = f.root.path().join("unmanaged");
        std::fs::write(&external, b"unmanaged").unwrap();
        match failure {
            "symlink" => symlink(&external, &target).unwrap(),
            "hardlink" => std::fs::hard_link(&external, &target).unwrap(),
            "mode" => {
                f.write(&a, 0, Some(0));
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
            "foreign-name" => {
                std::fs::write(
                    f.path(&format!("{}.foreign.archive", f.account)),
                    b"foreign",
                )
                .unwrap();
            }
            "zero-source" => {
                std::fs::write(f.path(&format!("{}.pending", f.account)), []).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(f.journal.load().is_err(), "{failure}");
        assert!(f.journal.remove(f.account, &f.record).is_err());
        assert_eq!(std::fs::read(external).unwrap(), b"unmanaged");
    }
}

#[test]
fn paired_readonly_verification_accepts_legal_restore_objects_without_changing_bytes() {
    let mut f = Fixture::new(true);
    let a = f.attempt();
    f.write(&a, 0, Some(0));
    let b = f.attempt();
    f.write(&b, 0, None);
    f.write(&b, 1, None);
    f.complete();
    let restored = tempfile::tempdir().unwrap();
    let directory = restored.path().join("token-recovery");
    std::fs::create_dir(&directory).unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    for entry in std::fs::read_dir(f.path("")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), directory.join(entry.file_name())).unwrap();
    }
    assert_ne!(
        std::fs::metadata(&directory).unwrap().ino(),
        std::fs::metadata(f.path("")).unwrap().ino()
    );
    let before: BTreeMap<_, _> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (e.file_name(), std::fs::read(e.path()).unwrap())
        })
        .collect();
    assert_eq!(
        Journal::verify_readonly_with_catalogue(
            restored.path(),
            f.key,
            Catalogue::new(vec![f.protocol]).unwrap()
        )
        .unwrap(),
        0
    );
    let after: BTreeMap<_, _> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (e.file_name(), std::fs::read(e.path()).unwrap())
        })
        .collect();
    assert_eq!(before, after);
}

#[test]
fn paired_references_cannot_pass_with_a_missing_directory_or_without_the_catalogue() {
    let mut f = Fixture::new(false);
    let a = f.attempt();
    f.write(&a, 0, None);
    f.complete();
    assert!(Journal::verify_readonly(f.root.path(), f.key.clone()).is_err());
    let empty = tempfile::tempdir().unwrap();
    let catalogue = Catalogue::new(vec![f.protocol]).unwrap();
    assert!(
        Journal::verify_readonly_with_catalogue(empty.path(), f.key.clone(), catalogue.clone())
            .is_err()
    );
    assert!(Journal::open_with_catalogue(empty.path(), f.key, catalogue).is_err());
    assert!(!empty.path().join("token-recovery").exists());
}

#[test]
fn late_catalogue_publication_cannot_drop_attempts_or_resurrect_completed_sources() {
    let mut f = Fixture::new(false);
    let old = f.journal.catalogue_snapshot().unwrap();
    let a = f.attempt();
    f.write(&a, 0, None);
    f.complete();
    assert!(
        f.journal
            .publish_catalogue(&old, Catalogue::new(vec![f.protocol.clone()]).unwrap())
            .is_err()
    );
    let current = f.journal.catalogue_snapshot().unwrap();
    let mut stale = f.protocol.snapshot();
    stale.completion = None;
    assert!(
        f.journal
            .publish_catalogue(
                &current,
                Catalogue::new(vec![Protocol::restore(stale).unwrap()]).unwrap()
            )
            .is_err()
    );
    assert!(
        f.journal
            .publish_catalogue(&current, Catalogue::default())
            .is_err()
    );
    assert!(f.journal.load().unwrap().is_empty());
}

use std::os::unix::fs::MetadataExt;

#[test]
fn matching_ciphertext_digests_do_not_bypass_aad_version_or_record_consistency() {
    for failure in ["aad", "version", "different-pair"] {
        let f = Fixture::new(failure == "different-pair");
        let mut s = f.protocol.preparation().snapshot().review.clone();
        let source = s.observation.sources.last_mut().unwrap();
        let mut plain = HEADER.to_vec();
        plain.extend_from_slice(&if failure == "version" { 8u64 } else { 7u64 }.to_be_bytes());
        let credentials = if failure == "different-pair" {
            Credentials::new(
                vane_core::secret::SecretString::new("OTHER_ACCESS"),
                vane_core::secret::SecretString::new("OTHER_REFRESH"),
                f.record.credentials().expires_at(),
                f.record.credentials().refresh_token_expires_at(),
            )
            .unwrap()
        } else {
            f.record.credentials().clone()
        };
        plain.extend_from_slice(&credentials.to_envelope_plaintext().unwrap());
        let account = if failure == "aad" {
            AccountId::generate()
        } else {
            f.account
        };
        let bytes = f.key.seal(&plain, &RowAad::TokenRecovery(account)).unwrap();
        let path = f.path(&source.name);
        std::fs::write(&path, &bytes).unwrap();
        source.ciphertext_digest = blake3::hash(&bytes).to_hex().to_string();
        source.object = file_identity(&File::open(&path).unwrap()).unwrap();
        let review = Review::restore(s).unwrap();
        let prep = Preparation::new(
            uuid::Uuid::now_v7(),
            &review,
            &review.hash().unwrap(),
            Action::SupersedeByReauthorization,
        )
        .unwrap();
        let protocol = Protocol::restore(ProtocolSnapshot {
            preparation: prep.snapshot().clone(),
            attempts: vec![],
            completion: None,
        })
        .unwrap();
        assert!(
            Journal::verify_readonly_with_catalogue(
                f.root.path(),
                f.key,
                Catalogue::new(vec![protocol]).unwrap()
            )
            .is_err(),
            "{failure}"
        );
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}

#[tokio::test]
async fn terminal_settlement_compares_the_exact_pending_and_leaves_a_newer_rotation() {
    let mut f = Fixture::new(false);
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://unused@127.0.0.1:1/unused")
        .unwrap();
    let service = || {
        vane_cloud::token::TokenOrchestrator::new(
            Arc::new(vane_db::PgCredentialStore::new(pool.clone(), f.key.clone())),
            vane_cloud::driver::DriverRegistry::empty(),
            Arc::new(crate::PgAccountDirectory::new(pool.clone())),
            None,
            Arc::new(vane_cloud::quota::QuotaGovernor::new(
                vane_cloud::quota::SystemClock::shared(),
            )),
            vane_cloud::token::OrchestratorConfig::default(),
        )
    };
    let make = service();
    let service = make.clone().with_journal(f.journal.clone()).unwrap();
    assert!(
        service
            .settle_retired_pending(f.account, &f.record)
            .is_err()
    );
    let a = f.attempt();
    f.write(&a, 0, None);
    f.complete();
    assert!(service.verify_journal().is_err());
    assert!(
        service
            .settle_retired_pending(f.account, &f.record)
            .unwrap()
    );
    assert!(
        !service
            .settle_retired_pending(f.account, &f.record)
            .unwrap()
    );
    service.verify_journal().unwrap();
    let newer = PendingPersist::new(8, f.record.credentials().clone()).unwrap();
    f.journal.save(f.account, &newer).unwrap();
    let restarted = make.with_journal(f.journal.clone()).unwrap();
    assert!(
        !restarted
            .settle_retired_pending(f.account, &f.record)
            .unwrap()
    );
    assert!(restarted.pending_record(f.account) == Some(newer));
    restarted.verify_journal().unwrap();
    assert_eq!(std::fs::read_dir(f.path("")).unwrap().count(), 3);
}
