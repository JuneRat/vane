//! Known subtree snapshots are review scopes, never inferred absence proofs.
use crate::{Error, Target};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;
use vane_cloud::driver::ObjectPresence;
use vane_core::{ids::FileId, path::validate_relative_path};

pub const MAX_MEMBERS: usize = 50_000;
pub const SLICE_PROBES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Directory,
    File,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Member {
    object_id: String,
    parent_id: String,
    relative_path: String,
    kind: Kind,
    media_id: Option<Uuid>,
    row_version: Option<u64>,
}
impl Member {
    pub fn new(
        object_id: String,
        parent_id: String,
        relative_path: String,
        kind: Kind,
        media_id: Option<Uuid>,
        row_version: Option<u64>,
    ) -> Result<Self, Error> {
        if FileId::new(&object_id).is_err()
            || object_id == "0"
            || object_id.starts_with('0')
            || FileId::new(&parent_id).is_err()
            || (parent_id != "0" && parent_id.starts_with('0'))
            || validate_relative_path(&relative_path).is_err()
            || relative_path.len() > 1024
            || relative_path.contains('\\')
            || relative_path.chars().any(char::is_control)
            || relative_path.split('/').count() > 64
            || match kind {
                Kind::Directory => media_id.is_some() || row_version.is_some(),
                Kind::File => {
                    media_id.is_none_or(|id| id.is_nil())
                        || row_version.is_none_or(|v| v > i64::MAX as u64)
                }
            }
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            object_id,
            parent_id,
            relative_path,
            kind,
            media_id,
            row_version,
        })
    }
    pub fn id(&self) -> &str {
        &self.object_id
    }
    pub fn parent(&self) -> &str {
        &self.parent_id
    }
    pub fn path(&self) -> &str {
        &self.relative_path
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn media_id(&self) -> Option<Uuid> {
        self.media_id
    }
    pub fn version(&self) -> Option<u64> {
        self.row_version
    }
}
impl<'de> serde::Deserialize<'de> for Member {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            object_id: String,
            parent_id: String,
            relative_path: String,
            kind: Kind,
            media_id: Option<Uuid>,
            row_version: Option<u64>,
        }
        let w = Wire::deserialize(d)?;
        Self::new(
            w.object_id,
            w.parent_id,
            w.relative_path,
            w.kind,
            w.media_id,
            w.row_version,
        )
        .map_err(serde::de::Error::custom)
    }
}
#[derive(Debug, Clone)]
pub struct Plan {
    target: Target,
    root: String,
    path: String,
    members: Vec<Member>,
}
impl Plan {
    pub fn new(
        target: Target,
        root: String,
        path: String,
        mut members: Vec<Member>,
    ) -> Result<Self, Error> {
        Self::validate(&target, &root, &path, &members, false)?;
        members.sort_by(|a, b| a.id().cmp(b.id()));
        Ok(Self {
            target,
            root,
            path,
            members,
        })
    }
    /// Archived details may be a subset. They remain checked audit data and
    /// cannot be converted into an executable plan.
    pub fn validate_archived(
        target: &Target,
        root: &str,
        path: &str,
        members: &[Member],
    ) -> Result<(), Error> {
        Self::validate(target, root, path, members, true)
    }
    fn validate(
        target: &Target,
        root: &str,
        path: &str,
        members: &[Member],
        partial: bool,
    ) -> Result<(), Error> {
        target.validate_scope(crate::Scope::Directory)?;
        Member::new(
            root.to_owned(),
            target.directory_id.clone(),
            path.to_owned(),
            Kind::Directory,
            None,
            None,
        )?;
        if (!partial && members.is_empty())
            || root == target.directory_id
            || members.len() > MAX_MEMBERS
            || path.rsplit_once('/').map_or("", |(p, _)| p) != target.relative_path
        {
            return Err(Error::Invalid);
        }
        let mut ids = HashSet::new();
        let mut paths = HashSet::new();
        let mut media = HashSet::new();
        let dirs: HashMap<_, _> = members
            .iter()
            .filter(|m| m.kind() == Kind::Directory)
            .map(|m| (m.path(), m.id()))
            .collect();
        if !partial && dirs.get(path).copied() != Some(root) {
            return Err(Error::Invalid);
        }
        for m in members {
            if !ids.insert(m.id())
                || (m.path() == path) != (m.id() == root)
                || !paths.insert(m.path())
                || m.media_id().is_some_and(|id| !media.insert(id))
                || !(m.path() == path
                    || m.path()
                        .strip_prefix(path)
                        .is_some_and(|s| s.starts_with('/')))
                || if m.id() == root {
                    m.kind() != Kind::Directory || m.parent() != target.directory_id
                } else {
                    let parent = dirs
                        .get(m.path().rsplit_once('/').map_or("", |(p, _)| p))
                        .copied();
                    (!partial || parent.is_some()) && parent != Some(m.parent())
                }
            {
                return Err(Error::Invalid);
            }
        }
        Ok(())
    }
    pub fn target(&self) -> &Target {
        &self.target
    }
    pub fn root(&self) -> &str {
        &self.root
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn members(&self) -> &[Member] {
        &self.members
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fact {
    Present,
    Missing,
    Unknown,
}
impl Fact {
    pub fn observed(id: &str, result: ObjectPresence) -> Self {
        match result {
            ObjectPresence::Missing => Self::Missing,
            ObjectPresence::Present(found) if found.as_str() == id => Self::Present,
            _ => Self::Unknown,
        }
    }
}
/// Every known directory and file needs its own current-ID proof. Parent
/// absence, a partial result set, and positives for another ID cannot qualify.
pub fn confirmed_missing(plan: &Plan, facts: &[Fact]) -> bool {
    facts.len() == plan.members.len() && facts.iter().all(|f| *f == Fact::Missing)
}
pub fn grace_ready(observations: u32, first: i64, now: i64, minimum: u32) -> bool {
    observations >= minimum.max(2) && now.checked_sub(first).is_some_and(|age| age >= 86_400)
}
#[derive(Debug, Clone)]
pub struct Probe {
    pub review_id: Uuid,
    pub member: Member,
}
#[async_trait::async_trait]
pub trait Store: Send + Sync {
    async fn next(&self) -> Result<Option<Probe>, Error>;
    async fn record(&self, probe: &Probe, fact: Fact) -> Result<(), Error>;
    async fn finish(&self) -> Result<(), Error>;
}
#[async_trait::async_trait]
pub trait Reader: Send + Sync {
    /// Check cancellation, binding/policy, recovery admission and organizer claims.
    async fn check(&self) -> Result<(), Error>;
    async fn presence(&self, id: &str) -> Result<ObjectPresence, Error>;
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slice {
    Complete,
    Paused,
}
pub async fn inspect(store: &dyn Store, reader: &dyn Reader) -> Result<Slice, Error> {
    for _ in 0..SLICE_PROBES {
        reader.check().await?;
        let Some(probe) = store.next().await? else {
            store.finish().await?;
            return Ok(Slice::Complete);
        };
        let fact = Fact::observed(probe.member.id(), reader.presence(probe.member.id()).await?);
        reader.check().await?;
        store.record(&probe, fact).await?;
    }
    reader.check().await?;
    if store.next().await?.is_some() {
        Ok(Slice::Paused)
    } else {
        store.finish().await?;
        Ok(Slice::Complete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan() -> Plan {
        let target = Target {
            binding: crate::Binding {
                task_id: Uuid::now_v7(),
                account_id: Uuid::now_v7(),
                root_id: "9".into(),
                root_path: "/Media".into(),
                generation: 1,
                revision: "a".repeat(64),
            },
            directory_id: "9".into(),
            relative_path: String::new(),
        };
        Plan::new(
            target,
            "20".into(),
            "Movie".into(),
            vec![
                Member::new(
                    "20".into(),
                    "9".into(),
                    "Movie".into(),
                    Kind::Directory,
                    None,
                    None,
                )
                .unwrap(),
                Member::new(
                    "9007199254740993".into(),
                    "20".into(),
                    "Movie/video.mkv".into(),
                    Kind::File,
                    Some(Uuid::now_v7()),
                    Some(1),
                )
                .unwrap(),
            ],
        )
        .unwrap()
    }
    #[test]
    fn every_original_id_requires_its_own_missing_fact() {
        let p = plan();
        assert!(!confirmed_missing(&p, &[Fact::Missing]));
        for other in [Fact::Present, Fact::Unknown] {
            assert!(!confirmed_missing(&p, &[Fact::Missing, other]));
        }
        assert!(confirmed_missing(&p, &[Fact::Missing, Fact::Missing]));
        assert_eq!(
            Fact::observed("20", ObjectPresence::Present(FileId::new("21").unwrap())),
            Fact::Unknown
        );
    }
    #[test]
    fn restored_members_cannot_escape_or_alias_the_known_tree() {
        let p = plan();
        let wire = serde_json::to_value(&p.members[1]).unwrap();
        for patch in [
            serde_json::json!({"object_id":"0"}),
            serde_json::json!({"relative_path":"../outside"}),
            serde_json::json!({"media_id":null}),
            serde_json::json!({"row_version":-1}),
        ] {
            let mut w = wire.clone();
            for (k, v) in patch.as_object().unwrap() {
                w[k] = v.clone();
            }
            assert!(serde_json::from_value::<Member>(w).is_err());
        }
        let mut members = p.members.clone();
        members.push(members[1].clone());
        assert!(Plan::new(p.target.clone(), p.root.clone(), p.path.clone(), members).is_err());
        let bad = Member::new(
            "21".into(),
            "9".into(),
            "MovieExtra/video.mkv".into(),
            Kind::File,
            Some(Uuid::now_v7()),
            Some(1),
        )
        .unwrap();
        assert!(
            Plan::new(
                p.target.clone(),
                p.root.clone(),
                p.path.clone(),
                vec![p.members[0].clone(), bad]
            )
            .is_err()
        );
    }
    #[test]
    fn grace_needs_two_distinct_observations_and_a_day() {
        assert!(!grace_ready(1, 0, 100_000, 1));
        assert!(!grace_ready(2, 0, 86_399, 1));
        assert!(!grace_ready(2, 0, 100_000, 3));
        assert!(!grace_ready(2, 20, 10, 2));
        assert!(grace_ready(2, 0, 86_400, 2));
    }
    #[test]
    fn archived_subsets_keep_checked_headers_and_member_identity() {
        let p = plan();
        assert!(Plan::validate_archived(&p.target, &p.root, &p.path, &[]).is_ok());
        assert!(Plan::validate_archived(&p.target, &p.root, &p.path, &p.members[1..]).is_ok());
        assert!(Plan::validate_archived(&p.target, "21", &p.path, &p.members).is_err());
        assert!(Plan::validate_archived(&p.target, &p.root, "outside/Movie", &[]).is_err());
    }
    #[test]
    fn media_identity_and_review_budget_cannot_be_aliased() {
        let p = plan();
        let mut ms = p.members.clone();
        ms.push(
            Member::new(
                "22".into(),
                p.root.clone(),
                "Movie/other.mkv".into(),
                Kind::File,
                p.members[1].media_id(),
                Some(1),
            )
            .unwrap(),
        );
        assert!(Plan::new(p.target.clone(), p.root.clone(), p.path.clone(), ms).is_err());
        assert!(
            Plan::new(
                p.target.clone(),
                p.root.clone(),
                p.path.clone(),
                vec![p.members[0].clone(); MAX_MEMBERS + 1]
            )
            .is_err()
        );
    }

    struct Memory {
        pending: std::sync::Mutex<Vec<Probe>>,
        facts: std::sync::Mutex<Vec<Fact>>,
        finished: std::sync::atomic::AtomicUsize,
    }
    #[async_trait::async_trait]
    impl Store for Memory {
        async fn next(&self) -> Result<Option<Probe>, Error> {
            Ok(self.pending.lock().unwrap().first().cloned())
        }
        async fn record(&self, p: &Probe, f: Fact) -> Result<(), Error> {
            let mut pending = self.pending.lock().unwrap();
            assert_eq!(pending[0].member.id(), p.member.id());
            pending.remove(0);
            self.facts.lock().unwrap().push(f);
            Ok(())
        }
        async fn finish(&self) -> Result<(), Error> {
            self.finished
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }
    struct Remote {
        checks: std::sync::atomic::AtomicUsize,
        fail_at: usize,
        fail_read: bool,
    }
    #[async_trait::async_trait]
    impl Reader for Remote {
        async fn check(&self) -> Result<(), Error> {
            let n = self
                .checks
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            if n == self.fail_at {
                Err(Error::Changed)
            } else {
                Ok(())
            }
        }
        async fn presence(&self, _: &str) -> Result<ObjectPresence, Error> {
            if self.fail_read {
                Err(Error::Unavailable)
            } else {
                Ok(ObjectPresence::Missing)
            }
        }
    }
    fn memory() -> Memory {
        let p = plan();
        Memory {
            pending: std::sync::Mutex::new(
                (0..7)
                    .map(|_| Probe {
                        review_id: Uuid::now_v7(),
                        member: p.members[0].clone(),
                    })
                    .collect(),
            ),
            facts: std::sync::Mutex::new(Vec::new()),
            finished: std::sync::atomic::AtomicUsize::new(0),
        }
    }
    #[tokio::test]
    async fn slices_resume_without_replaying_recorded_identity_probes() {
        let store = memory();
        let remote = Remote {
            checks: std::sync::atomic::AtomicUsize::new(0),
            fail_at: usize::MAX,
            fail_read: false,
        };
        assert_eq!(inspect(&store, &remote).await.unwrap(), Slice::Paused);
        assert_eq!(store.facts.lock().unwrap().len(), 4);
        assert_eq!(store.finished.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(inspect(&store, &remote).await.unwrap(), Slice::Complete);
        assert_eq!(store.facts.lock().unwrap().len(), 7);
        assert_eq!(store.finished.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    #[tokio::test]
    async fn changed_binding_or_cancel_after_probe_does_not_publish_fact() {
        let store = memory();
        let remote = Remote {
            checks: std::sync::atomic::AtomicUsize::new(0),
            fail_at: 2,
            fail_read: false,
        };
        assert_eq!(inspect(&store, &remote).await, Err(Error::Changed));
        assert!(store.facts.lock().unwrap().is_empty());
        assert_eq!(store.pending.lock().unwrap().len(), 7);
    }
    #[tokio::test]
    async fn failed_lookup_leaves_the_original_probe_pending() {
        let store = memory();
        let remote = Remote {
            checks: std::sync::atomic::AtomicUsize::new(0),
            fail_at: usize::MAX,
            fail_read: true,
        };
        assert_eq!(inspect(&store, &remote).await, Err(Error::Unavailable));
        assert!(store.facts.lock().unwrap().is_empty());
        assert_eq!(store.pending.lock().unwrap().len(), 7);
    }
}
