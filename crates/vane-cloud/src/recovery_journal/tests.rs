use super::*;
use crate::{
    account::{AccountFacts, RateLimits},
    quota::PolicyRevision,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use vane_core::enums::IpScope;

fn snapshot() -> ReviewSnapshot {
    let account = Uuid::now_v7();
    let epoch = Uuid::now_v7();
    ReviewSnapshot {
        version: 1,
        epoch,
        account_id: account,
        authorization: AuthorizationSnapshot {
            version: 1,
            epoch,
            account_id: account,
            auth_session_id: Uuid::now_v7(),
            token_version: "2".into(),
            user_id: "90071992547409931234".into(),
            credential_digest: "a".repeat(64),
        },
        binding_digest: "b".repeat(64),
        observation: Observation {
            directory: DirectoryIdentity {
                parent_device: "0".into(),
                parent_inode: "9007199254740993".into(),
                device: "0".into(),
                inode: "12".into(),
                owner: "1000".into(),
                mode: 0o700,
            },
            sources: vec![SourceSnapshot {
                name: format!("{account}.pending"),
                expected_version: "9007199254740993".into(),
                ciphertext_digest: "c".repeat(64),
                object: FileIdentity {
                    device: "0".into(),
                    inode: "9007199254740993".into(),
                    owner: "1000".into(),
                    size: "512".into(),
                    mode: 0o600,
                    links: 1,
                    modified_seconds: "-1".into(),
                    modified_nanos: 0,
                    changed_seconds: "0".into(),
                    changed_nanos: 1,
                },
            }],
        },
    }
}
fn input(s: &ReviewSnapshot) -> Input {
    let info = AccountInfo::from_facts(AccountFacts {
        id: AccountId::from_uuid(s.account_id),
        driver_kind: DriverKind::Open115,
        status: AccountStatus::Active,
        limits: RateLimits::default(),
        quota_revision: PolicyRevision::new(1).unwrap(),
        ip_scope: IpScope::Global,
        sync_cooldown_until: None,
        playback_cooldown_until: None,
    });
    Input::new(
        s.epoch,
        info,
        2,
        Some(s.authorization.auth_session_id),
        &s.authorization.user_id,
        &s.authorization.credential_digest,
        s.binding_digest.clone(),
        Authorization::restore(s.authorization.clone()).unwrap(),
    )
    .unwrap()
}
#[test]
fn checked_journal_review_preserves_string_identities_without_inferring_version_order() {
    let s = snapshot();
    let review = Review::restore(s.clone()).unwrap();
    assert_eq!(review.snapshot(), &s);
    assert_eq!(
        Review::new(&input(&s), s.observation.clone()).unwrap(),
        review
    );
    let serialized = serde_json::to_string(&s).unwrap();
    assert!(serialized.contains("9007199254740993"));
    for bad in [
        "epoch",
        "account",
        "version",
        "name",
        "order",
        "mixed",
        "links",
        "mode",
        "inode",
        "size",
        "nanos",
        "digest",
        "directory",
    ] {
        let mut changed = s.clone();
        match bad {
            "epoch" => changed.epoch = Uuid::now_v7(),
            "account" => changed.account_id = Uuid::now_v7(),
            "version" => changed.version = 2,
            "name" => changed.observation.sources[0].name = "../outside.pending".into(),
            "order" => changed
                .observation
                .sources
                .push(changed.observation.sources[0].clone()),
            "mixed" => {
                let mut other = changed.observation.sources[0].clone();
                other.name = format!("{}.z.tmp", s.account_id);
                other.expected_version = "3".into();
                changed.observation.sources.push(other);
            }
            "links" => changed.observation.sources[0].object.links = 2,
            "mode" => changed.observation.sources[0].object.mode = 0o644,
            "inode" => changed.observation.sources[0].object.inode = "01".into(),
            "size" => {
                changed.observation.sources[0].object.size = (MAX_RECORD_BYTES + 1).to_string()
            }
            "nanos" => changed.observation.sources[0].object.changed_nanos = 1_000_000_000,
            "digest" => changed.observation.sources[0].ciphertext_digest = "C".repeat(64),
            "directory" => changed.observation.directory.mode = 0o755,
            _ => unreachable!(),
        }
        assert!(Review::restore(changed).is_err(), "{bad}");
    }
    let mut extra = serde_json::to_value(s).unwrap();
    extra["credentials"] = serde_json::json!({});
    assert!(serde_json::from_value::<ReviewSnapshot>(extra).is_err());
}
#[test]
fn review_hash_changes_with_each_current_object_or_authorization_binding() {
    let s = snapshot();
    let original = Review::restore(s.clone()).unwrap().hash().unwrap();
    for field in ["inode", "bytes", "root", "session", "quota"] {
        let mut changed = s.clone();
        match field {
            "inode" => changed.observation.sources[0].object.inode = "123".into(),
            "bytes" => changed.observation.sources[0].ciphertext_digest = "d".repeat(64),
            "root" => changed.observation.directory.inode = "345".into(),
            "session" => changed.authorization.auth_session_id = Uuid::now_v7(),
            "quota" => changed.binding_digest = "e".repeat(64),
            _ => unreachable!(),
        }
        assert_ne!(Review::restore(changed).unwrap().hash().unwrap(), original);
    }
}
#[test]
fn source_names_are_account_bound_and_do_not_accept_paths_or_arbitrary_pending_suffixes() {
    let id = Uuid::now_v7();
    for suffix in [
        ".pending".into(),
        format!(".{}.pending", Uuid::now_v7()),
        ".complete.tmp".into(),
    ] {
        assert!(source_name(id, &format!("{id}{suffix}")));
    }
    for suffix in [
        ".archive",
        ".unknown.pending",
        ".tmp",
        "/x.pending",
        ".../x.tmp",
        ".bad\n.tmp",
    ] {
        assert!(!source_name(id, &format!("{id}{suffix}")));
    }
    assert!(!source_name(
        Uuid::nil(),
        &format!("{}.pending", Uuid::nil())
    ));
}
#[test]
fn account_observation_bounds_records_before_accepting_evidence() {
    let mut s = snapshot();
    let source = s.observation.sources[0].clone();
    s.observation.sources = (0..MAX_ACCOUNT_RECORDS + 1)
        .map(|i| {
            let mut entry = source.clone();
            entry.name = format!("{}.{i:03}.tmp", s.account_id);
            entry
        })
        .collect();
    assert!(Review::restore(s.clone()).is_err());
    s.observation.sources.pop();
    assert!(Review::restore(s).is_ok());
}
struct Port {
    s: ReviewSnapshot,
    changed: bool,
    observed: AtomicUsize,
}
#[async_trait::async_trait]
impl ReviewPort for Port {
    async fn input(&self, _: AccountId) -> Result<Input> {
        Ok(input(&self.s))
    }
    async fn observe(&self, _: AccountId) -> Result<Observation> {
        let mut observation = self.s.observation.clone();
        if self.changed && self.observed.fetch_add(1, Ordering::SeqCst) > 0 {
            observation.sources[0].object.inode = "123".into();
        }
        Ok(observation)
    }
    async fn probe(&self, _: &Input) -> Result<()> {
        Ok(())
    }
}
#[tokio::test]
async fn service_reobserves_the_exact_sources_after_the_identity_probe() {
    for changed in [false, true] {
        let p = Port {
            s: snapshot(),
            changed,
            observed: AtomicUsize::new(0),
        };
        let result = ReviewService::new(&p)
            .review(AccountId::from_uuid(p.s.account_id))
            .await;
        assert_eq!(result.is_ok(), !changed);
    }
}
