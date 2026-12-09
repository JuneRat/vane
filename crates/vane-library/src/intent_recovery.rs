//! Explicit settlement of point-in-time restored local intents. No local writes.
use crate::{
    entity::{MediaFile, SyncTask},
    enums::FileStatus,
    materialize::{MaterializationPolicy, fingerprint_for_row},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vane_core::{enums::DriverKind, ids::MediaFileId, path::validate_relative_path};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("local intent is missing")]
    Missing,
    #[error("local intent recovery facts changed or cannot be verified")]
    Changed,
    #[error("local intent recovery storage is unavailable")]
    Unavailable,
    #[error("local intent recovery is already in progress")]
    Busy,
    #[error("recovery is not awaiting admission")]
    NotHeld,
    #[error("cancel unfinished work before settling local intents")]
    Unsettled,
}
pub type Result<T> = std::result::Result<T, Error>;
pub fn digest_bytes(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}
pub fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn version(value: &str) -> Result<u64> {
    let n = value.parse::<u64>().map_err(|_| Error::Changed)?;
    if n == 0 || n >= i64::MAX as u64 || n.to_string() != value {
        return Err(Error::Changed);
    }
    Ok(n)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    RetainSource,
    RetainTarget,
    AbandonIntent,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalState {
    Absent,
    Owned,
    Foreign,
    Unverified,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalSnapshot {
    pub state: LocalState,
    pub digest: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootIdentity {
    pub device: String,
    pub inode: String,
}
mod status {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        value: &FileStatus,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(value.as_str())
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<FileStatus, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(|_| serde::de::Error::custom("invalid local intent status"))
    }
}
impl RootIdentity {
    fn validate(&self) -> Result<()> {
        // dev_t is signed on macOS and unsigned on Linux. Keep its checked
        // platform representation as a string rather than truncating its bits.
        let device = self.device.parse::<i128>().map_err(|_| Error::Changed)?;
        let inode = self.inode.parse::<u64>().map_err(|_| Error::Changed)?;
        if device < i128::from(i32::MIN)
            || device > i128::from(u64::MAX)
            || device.to_string() != self.device
            || inode == 0
            || inode.to_string() != self.inode
        {
            return Err(Error::Changed);
        }
        Ok(())
    }
}
/// Read-only adapter facts; bytes stay within this service and never enter audit JSON.
pub enum LocalFact {
    Absent { identity: String },
    Content { bytes: Vec<u8>, identity: String },
    Occupied { identity: String },
}
pub struct Observation {
    pub root: RootIdentity,
    pub source: LocalFact,
    pub target: Option<LocalFact>,
}
pub struct Input {
    epoch: Uuid,
    file: MediaFile,
    binding_hash: String,
    policy: MaterializationPolicy,
}
impl Input {
    pub fn new(
        epoch: Uuid,
        file: MediaFile,
        task: &SyncTask,
        driver: DriverKind,
        binding_hash: String,
        policy: MaterializationPolicy,
    ) -> Result<Self> {
        if epoch.is_nil()
            || file.task_id() != task.id()
            || file.account_id() != task.account_id()
            || file.driver_kind() != driver
            || !valid_hash(&binding_hash)
            || !matches!(file.status(), FileStatus::Writing | FileStatus::Moving)
            || file.row_version() >= i64::MAX as u64
        {
            return Err(Error::Changed);
        }
        Ok(Self {
            epoch,
            file,
            binding_hash,
            policy,
        })
    }
    pub fn file(&self) -> &MediaFile {
        &self.file
    }
    pub fn epoch(&self) -> Uuid {
        self.epoch
    }
    pub fn binding_hash(&self) -> &str {
        &self.binding_hash
    }
    pub fn policy(&self) -> &MaterializationPolicy {
        &self.policy
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewSnapshot {
    pub version: u32,
    pub epoch: Uuid,
    pub file_id: Uuid,
    pub task_id: Uuid,
    pub row_version: String,
    #[serde(with = "status")]
    pub status: FileStatus,
    pub source_path: String,
    pub target_path: Option<String>,
    pub binding_hash: String,
    pub root: RootIdentity,
    pub source: LocalSnapshot,
    pub target: Option<LocalSnapshot>,
}
#[derive(Debug, Clone)]
pub struct Review {
    snapshot: ReviewSnapshot,
}
impl Review {
    pub fn restore(snapshot: ReviewSnapshot) -> Result<Self> {
        if snapshot.version != 1
            || snapshot.epoch.is_nil()
            || snapshot.file_id.is_nil()
            || snapshot.task_id.is_nil()
            || !valid_hash(&snapshot.binding_hash)
            || !valid_hash(&snapshot.source.digest)
            || !matches!(snapshot.status, FileStatus::Writing | FileStatus::Moving)
            || (snapshot.status == FileStatus::Moving) != snapshot.target_path.is_some()
            || snapshot.target_path.is_some() != snapshot.target.is_some()
        {
            return Err(Error::Changed);
        }
        version(&snapshot.row_version)?;
        snapshot.root.validate()?;
        validate_relative_path(&snapshot.source_path).map_err(|_| Error::Changed)?;
        if let Some(target) = &snapshot.target_path {
            validate_relative_path(target).map_err(|_| Error::Changed)?;
            if target == &snapshot.source_path {
                return Err(Error::Changed);
            }
        }
        if snapshot
            .target
            .as_ref()
            .is_some_and(|t| !valid_hash(&t.digest))
        {
            return Err(Error::Changed);
        }
        Ok(Self { snapshot })
    }
    fn observed(input: &Input, observation: Observation) -> Result<Self> {
        let fp =
            fingerprint_for_row::<Error>(&input.policy, &input.file).map_err(|_| Error::Changed)?;
        let summarize = |fact: LocalFact| -> Result<LocalSnapshot> {
            let (state, digest) = match fact {
                LocalFact::Absent { identity } => {
                    if !valid_hash(&identity) {
                        return Err(Error::Changed);
                    }
                    (LocalState::Absent, identity)
                }
                LocalFact::Content { bytes, identity } => {
                    if !valid_hash(&identity) || bytes.len() as u64 > fp.max_bytes() {
                        return Err(Error::Changed);
                    }
                    let state = if fp.matches(&input.policy.internal_base_aliases, &bytes) {
                        LocalState::Owned
                    } else if input.file.category() != crate::enums::FileCategory::Video
                        && input.file.sha1().is_none()
                    {
                        LocalState::Unverified
                    } else {
                        LocalState::Foreign
                    };
                    let content = blake3::hash(&bytes);
                    let digest =
                        blake3::hash(format!("{identity}:{}", content.to_hex()).as_bytes())
                            .to_hex()
                            .to_string();
                    (state, digest)
                }
                LocalFact::Occupied { identity } => {
                    if !valid_hash(&identity) {
                        return Err(Error::Changed);
                    }
                    (LocalState::Foreign, identity)
                }
            };
            Ok(LocalSnapshot { state, digest })
        };
        Self::restore(ReviewSnapshot {
            version: 1,
            epoch: input.epoch,
            file_id: input.file.id().as_uuid(),
            task_id: input.file.task_id().as_uuid(),
            row_version: input.file.row_version().to_string(),
            status: input.file.status(),
            source_path: input.file.local_rel_path().ok_or(Error::Changed)?.into(),
            target_path: input.file.pending_target_path().map(str::to_owned),
            binding_hash: input.binding_hash.clone(),
            root: observation.root,
            source: summarize(observation.source)?,
            target: observation.target.map(summarize).transpose()?,
        })
    }
    pub fn snapshot(&self) -> &ReviewSnapshot {
        &self.snapshot
    }
    pub fn hash(&self) -> Result<String> {
        let bytes = serde_json::to_vec(&self.snapshot).map_err(|_| Error::Changed)?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
    pub fn actions(&self) -> Vec<Action> {
        [
            Action::RetainSource,
            Action::RetainTarget,
            Action::AbandonIntent,
        ]
        .into_iter()
        .filter(|a| self.transition(*a).is_ok())
        .collect()
    }
    fn transition(&self, action: Action) -> Result<Settlement> {
        let s = &self.snapshot;
        let source_owned = s.source.state == LocalState::Owned;
        let target_owned = s
            .target
            .as_ref()
            .is_some_and(|t| t.state == LocalState::Owned);
        let (status, local_rel_path) = match action {
            Action::RetainSource if source_owned => {
                (FileStatus::Active, Some(s.source_path.clone()))
            }
            Action::RetainTarget if target_owned && !source_owned => {
                (FileStatus::Active, s.target_path.clone())
            }
            Action::AbandonIntent if !source_owned && !target_owned => {
                let absent = s.source.state == LocalState::Absent
                    && s.target
                        .as_ref()
                        .is_none_or(|t| t.state == LocalState::Absent);
                (
                    if absent {
                        FileStatus::Deleted
                    } else {
                        FileStatus::ConflictCreate
                    },
                    None,
                )
            }
            _ => return Err(Error::Changed),
        };
        Ok(Settlement {
            status,
            local_rel_path,
        })
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settlement {
    #[serde(with = "status")]
    pub status: FileStatus,
    pub local_rel_path: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispositionSnapshot {
    pub version: u32,
    pub review: ReviewSnapshot,
    pub review_hash: String,
    pub action: Action,
    pub closed_version: String,
    pub settlement: Settlement,
}
#[derive(Debug, Clone)]
pub struct Disposition {
    snapshot: DispositionSnapshot,
}
impl Disposition {
    pub fn restore(snapshot: DispositionSnapshot) -> Result<Self> {
        let review = Review::restore(snapshot.review.clone())?;
        let closed = snapshot
            .closed_version
            .parse::<u64>()
            .map_err(|_| Error::Changed)?;
        if snapshot.version != 1
            || review.hash()? != snapshot.review_hash
            || snapshot.settlement != review.transition(snapshot.action)?
            || closed != version(&snapshot.review.row_version)? + 1
            || closed.to_string() != snapshot.closed_version
        {
            return Err(Error::Changed);
        }
        Ok(Self { snapshot })
    }
    fn new(review: Review, action: Action) -> Result<Self> {
        Self::restore(DispositionSnapshot {
            version: 1,
            review_hash: review.hash()?,
            closed_version: (version(&review.snapshot.row_version)? + 1).to_string(),
            settlement: review.transition(action)?,
            action,
            review: review.snapshot,
        })
    }
    pub fn snapshot(&self) -> &DispositionSnapshot {
        &self.snapshot
    }
}
#[async_trait::async_trait]
pub trait Port: Send + Sync {
    async fn load(&self, id: MediaFileId) -> Result<Input>;
    async fn observe(&self, input: &Input) -> Result<Observation>;
    async fn replay(
        &self,
        id: MediaFileId,
        epoch: Uuid,
        hash: &str,
        action: Action,
    ) -> Result<Option<Disposition>>;
    async fn settle(&self, input: &Input, disposition: &Disposition) -> Result<()>;
}
pub struct Service<'a, P: Port>(&'a P);
impl<'a, P: Port> Service<'a, P> {
    pub fn new(port: &'a P) -> Self {
        Self(port)
    }
    pub async fn review(&self, id: MediaFileId) -> Result<Review> {
        let input = self.0.load(id).await?;
        if input.file.id() != id {
            return Err(Error::Changed);
        }
        Review::observed(&input, self.0.observe(&input).await?)
    }
    pub async fn dispose(
        &self,
        id: MediaFileId,
        epoch: Uuid,
        hash: &str,
        action: Action,
    ) -> Result<Disposition> {
        if epoch.is_nil() || !valid_hash(hash) {
            return Err(Error::Changed);
        }
        if let Some(saved) = self.0.replay(id, epoch, hash, action).await? {
            let s = saved.snapshot();
            if s.review.file_id != id.as_uuid()
                || s.review.epoch != epoch
                || s.review_hash != hash
                || s.action != action
            {
                return Err(Error::Changed);
            }
            return Ok(saved);
        }
        let input = self.0.load(id).await?;
        if input.file.id() != id {
            return Err(Error::Changed);
        }
        let review = Review::observed(&input, self.0.observe(&input).await?)?;
        if input.epoch != epoch || review.hash()? != hash {
            return Err(Error::Changed);
        }
        let disposition = Disposition::new(review, action)?;
        self.0.settle(&input, &disposition).await?;
        Ok(disposition)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use vane_core::{
        ids::{AccountId, Ext, FileId, PlayKey},
        strm::{self, InternalBase},
    };
    struct Fake {
        task: SyncTask,
        file: MediaFile,
        epoch: Uuid,
        bytes: Mutex<Vec<u8>>,
        replayed: Option<Disposition>,
        observed: AtomicUsize,
        committed: AtomicUsize,
        block: bool,
    }
    impl Fake {
        fn new() -> Self {
            let task = SyncTask::create(
                "recovery",
                AccountId::generate(),
                FileId::new("0").unwrap(),
                "/",
                "/tmp/local-intent-tests",
                &[],
                240,
            )
            .unwrap();
            let file = MediaFile::begin_write(
                task.id(),
                task.account_id(),
                DriverKind::Open115,
                FileId::new("1").unwrap(),
                Some(PlayKey::new("restorekey").unwrap()),
                crate::enums::FileCategory::Video,
                "Movie.mkv",
                "Movie.strm",
                100_000_000,
                None,
                None,
                time::OffsetDateTime::now_utc(),
            )
            .unwrap();
            let policy = MaterializationPolicy {
                internal_base: InternalBase::new("http://vane:19798").unwrap(),
                internal_base_aliases: vec![],
            };
            let bytes = strm::build(
                &policy.internal_base,
                DriverKind::Open115,
                file.play_key().unwrap(),
                &Ext::new("mkv").unwrap(),
            )
            .as_str()
            .as_bytes()
            .to_vec();
            Self {
                task,
                file,
                epoch: Uuid::now_v7(),
                bytes: Mutex::new(bytes),
                replayed: None,
                observed: AtomicUsize::new(0),
                committed: AtomicUsize::new(0),
                block: false,
            }
        }
        fn input(&self) -> Input {
            Input::new(
                self.epoch,
                self.file.clone(),
                &self.task,
                DriverKind::Open115,
                "a".repeat(64),
                MaterializationPolicy {
                    internal_base: InternalBase::new("http://vane:19798").unwrap(),
                    internal_base_aliases: vec![],
                },
            )
            .unwrap()
        }
    }
    #[async_trait::async_trait]
    impl Port for Fake {
        async fn load(&self, _: MediaFileId) -> Result<Input> {
            Ok(self.input())
        }
        async fn observe(&self, _: &Input) -> Result<Observation> {
            self.observed.fetch_add(1, Ordering::SeqCst);
            if self.block {
                std::future::pending::<()>().await;
            }
            Ok(Observation {
                root: RootIdentity {
                    device: "0".into(),
                    inode: "9".into(),
                },
                source: LocalFact::Content {
                    bytes: self.bytes.lock().unwrap().clone(),
                    identity: "b".repeat(64),
                },
                target: None,
            })
        }
        async fn replay(
            &self,
            _: MediaFileId,
            _: Uuid,
            _: &str,
            _: Action,
        ) -> Result<Option<Disposition>> {
            Ok(self.replayed.clone())
        }
        async fn settle(&self, _: &Input, _: &Disposition) -> Result<()> {
            self.committed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    #[tokio::test]
    async fn port_identity_mismatch_and_misrouted_replay_never_observe_or_settle() {
        let mut fake = Fake::new();
        let requested = MediaFileId::generate();
        assert!(matches!(
            Service::new(&fake).review(requested).await,
            Err(Error::Changed)
        ));
        assert_eq!(fake.observed.load(Ordering::SeqCst), 0);
        let review = Service::new(&fake).review(fake.file.id()).await.unwrap();
        let hash = review.hash().unwrap();
        fake.replayed = Some(Disposition::new(review, Action::RetainSource).unwrap());
        let observed = fake.observed.load(Ordering::SeqCst);
        for (id, epoch, action) in [
            (requested, fake.epoch, Action::RetainSource),
            (fake.file.id(), Uuid::now_v7(), Action::RetainSource),
            (fake.file.id(), fake.epoch, Action::AbandonIntent),
        ] {
            assert!(matches!(
                Service::new(&fake).dispose(id, epoch, &hash, action).await,
                Err(Error::Changed)
            ));
        }
        assert_eq!(fake.observed.load(Ordering::SeqCst), observed);
        assert_eq!(fake.committed.load(Ordering::SeqCst), 0);
    }
    #[tokio::test]
    async fn changed_or_foreign_bytes_never_keep_a_claim_or_reuse_old_evidence() {
        let fake = Fake::new();
        let service = Service::new(&fake);
        let reviewed = service.review(fake.file.id()).await.unwrap();
        assert_eq!(reviewed.actions(), vec![Action::RetainSource]);
        *fake.bytes.lock().unwrap() = b"foreign-secret-token".to_vec();
        assert!(matches!(
            service
                .dispose(
                    fake.file.id(),
                    fake.epoch,
                    &reviewed.hash().unwrap(),
                    Action::RetainSource
                )
                .await,
            Err(Error::Changed)
        ));
        assert_eq!(fake.committed.load(Ordering::SeqCst), 0);
        let foreign = service.review(fake.file.id()).await.unwrap();
        assert_eq!(foreign.actions(), vec![Action::AbandonIntent]);
        assert!(
            !serde_json::to_string(foreign.snapshot())
                .unwrap()
                .contains("foreign-secret-token")
        );
        assert!(matches!(
            service
                .dispose(
                    fake.file.id(),
                    fake.epoch,
                    &foreign.hash().unwrap(),
                    Action::RetainSource
                )
                .await,
            Err(Error::Changed)
        ));
        let result = service
            .dispose(
                fake.file.id(),
                fake.epoch,
                &foreign.hash().unwrap(),
                Action::AbandonIntent,
            )
            .await
            .unwrap();
        assert_eq!(
            result.snapshot().settlement.status,
            FileStatus::ConflictCreate
        );
        assert_eq!(result.snapshot().settlement.local_rel_path, None);
        assert_eq!(fake.committed.load(Ordering::SeqCst), 1);
    }
    #[tokio::test]
    async fn restored_dispositions_reject_changed_paths_versions_and_action_eligibility() {
        let fake = Fake::new();
        let review = Service::new(&fake).review(fake.file.id()).await.unwrap();
        let good = Disposition::new(review, Action::RetainSource)
            .unwrap()
            .snapshot()
            .clone();
        let mut bad = good.clone();
        bad.review.source_path = "../outside".into();
        assert!(Disposition::restore(bad).is_err());
        let mut bad = good.clone();
        bad.review.row_version = "01".into();
        assert!(Disposition::restore(bad).is_err());
        let mut bad = good.clone();
        bad.closed_version = "3".into();
        assert!(Disposition::restore(bad).is_err());
        let mut bad = good.clone();
        bad.action = Action::RetainTarget;
        assert!(Disposition::restore(bad).is_err());
        let mut bad = good.clone();
        bad.review.root.inode = "0".into();
        assert!(Disposition::restore(bad).is_err());
        let mut bad = good.clone();
        bad.settlement.local_rel_path = Some("Other.strm".into());
        assert!(Disposition::restore(bad).is_err());
        let decoded = serde_json::from_value(serde_json::to_value(&good).unwrap()).unwrap();
        assert_eq!(Disposition::restore(decoded).unwrap().snapshot(), &good);
    }
    #[test]
    fn cancellation_during_observation_never_reaches_settlement() {
        let mut fake = Fake::new();
        fake.block = true;
        let service = Service::new(&fake);
        let hash = "a".repeat(64);
        let mut future =
            Box::pin(service.dispose(fake.file.id(), fake.epoch, &hash, Action::RetainSource));
        let waker = std::task::Waker::noop();
        let mut context = std::task::Context::from_waker(waker);
        assert!(future.as_mut().poll(&mut context).is_pending());
        drop(future);
        assert_eq!(fake.observed.load(Ordering::SeqCst), 1);
        assert_eq!(fake.committed.load(Ordering::SeqCst), 0);
    }
}
