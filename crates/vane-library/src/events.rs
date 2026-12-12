//! Immutable event selections and the generations they acknowledge. No hint grants cleanup.
use crate::{Binding, Error, Request};
use std::collections::HashSet;
use uuid::Uuid;
use vane_core::ids::FileId;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "SavedMember")]
pub struct Member {
    job_id: Uuid,
    generation: i64,
    file_id: String,
    directory_id: String,
    recursive: bool,
    requires_review: bool,
    known: bool,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedMember {
    job_id: Uuid,
    generation: i64,
    file_id: String,
    directory_id: String,
    recursive: bool,
    requires_review: bool,
    known: bool,
}
impl TryFrom<SavedMember> for Member {
    type Error = Error;
    fn try_from(v: SavedMember) -> Result<Self, Error> {
        Self::new(
            v.job_id,
            v.generation,
            v.file_id,
            v.directory_id,
            v.recursive,
            v.requires_review,
            v.known,
        )
    }
}
impl Member {
    pub fn new(
        job_id: Uuid,
        generation: i64,
        file_id: String,
        directory_id: String,
        recursive: bool,
        requires_review: bool,
        known: bool,
    ) -> Result<Self, Error> {
        if job_id.is_nil()
            || generation < 1
            || FileId::new(&file_id).is_err()
            || FileId::new(&directory_id).is_err()
            || (requires_review && recursive)
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            job_id,
            generation,
            file_id,
            directory_id,
            recursive,
            requires_review,
            known,
        })
    }
    pub fn job_id(&self) -> Uuid {
        self.job_id
    }
    pub fn generation(&self) -> i64 {
        self.generation
    }
    pub fn file_id(&self) -> &str {
        &self.file_id
    }
    pub fn directory_id(&self) -> &str {
        &self.directory_id
    }
    pub fn recursive(&self) -> bool {
        self.recursive
    }
    pub fn requires_review(&self) -> bool {
        self.requires_review
    }
    pub fn known(&self) -> bool {
        self.known
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "SavedBatch")]
pub struct Batch {
    source_generation: i64,
    members: Vec<Member>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedBatch {
    source_generation: i64,
    members: Vec<Member>,
}
impl TryFrom<SavedBatch> for Batch {
    type Error = Error;
    fn try_from(v: SavedBatch) -> Result<Self, Error> {
        Self::new(v.source_generation, v.members)
    }
}
impl Batch {
    pub fn new(source_generation: i64, mut members: Vec<Member>) -> Result<Self, Error> {
        let mut jobs = HashSet::new();
        let mut files = HashSet::new();
        if source_generation < 1
            || members.is_empty()
            || members.len() > 64
            || members
                .iter()
                .any(|m| !jobs.insert(m.job_id) || !files.insert(m.file_id.clone()))
        {
            return Err(Error::Invalid);
        }
        members.sort_by_key(|m| m.job_id);
        Ok(Self {
            source_generation,
            members,
        })
    }
    pub fn source_generation(&self) -> i64 {
        self.source_generation
    }
    pub fn members(&self) -> &[Member] {
        &self.members
    }
    /// Membership, rather than its mutable current position, identifies a delivery.
    pub fn key(&self) -> String {
        let mut hash = blake3::Hasher::new();
        hash.update(&self.source_generation.to_be_bytes());
        for member in &self.members {
            hash.update(member.job_id.as_bytes());
            hash.update(&member.generation.to_be_bytes());
        }
        format!("events:{}", hash.finalize().to_hex())
    }
    /// Execution input stays independent of queue bookkeeping and credentials.
    pub fn checkpoint(&self) -> serde_json::Value {
        serde_json::json!({"requests":self.members.iter().map(|m| serde_json::json!({"directory_id":m.directory_id,"recursive":m.recursive})).collect::<Vec<_>>()})
    }
}

#[async_trait::async_trait]
pub trait Store: Send + Sync {
    /// Recheck source, binding and every member, then persist the request and claims atomically.
    async fn accept_events(&self, binding: &Binding, batch: &Batch) -> Result<Request, Error>;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn member() -> Member {
        Member::new(
            Uuid::now_v7(),
            1,
            "9223372036854775800".into(),
            "0".into(),
            false,
            false,
            false,
        )
        .unwrap()
    }
    #[test]
    fn restored_batches_validate_and_preserve_precise_ids() {
        let m = member();
        assert!(Batch::new(0, vec![m.clone()]).is_err());
        assert!(Batch::new(1, vec![]).is_err());
        assert!(Batch::new(1, vec![m.clone(); 65]).is_err());
        assert!(Batch::new(1, vec![m.clone(), m.clone()]).is_err());
        let batch = Batch::new(1, vec![m]).unwrap();
        let mut value = serde_json::to_value(&batch).unwrap();
        assert_eq!(value["members"][0]["file_id"], "9223372036854775800");
        assert_eq!(
            serde_json::from_value::<Batch>(value.clone()).unwrap(),
            batch
        );
        value["members"][0]["generation"] = serde_json::json!(0);
        assert!(serde_json::from_value::<Batch>(value).is_err());
    }

    #[test]
    fn event_request_requires_root_binding_selection_and_upsert_policy() {
        use crate::{Actions, Origin, Scope, State, Target};
        let batch = Batch::new(1, vec![member()]).unwrap();
        let target = Target {
            binding: Binding {
                task_id: Uuid::now_v7(),
                account_id: Uuid::now_v7(),
                root_id: "0".into(),
                root_path: "/".into(),
                generation: 1,
                revision: "a".repeat(64),
            },
            relative_path: String::new(),
            directory_id: "0".into(),
        };
        let build = |origin, scope, actions, key, target| {
            Request::restore_with_events(
                Uuid::now_v7(),
                origin,
                key,
                target,
                State::Waiting,
                None,
                false,
                scope,
                actions,
                None,
                None,
                Some(batch.clone()),
            )
        };
        assert!(
            build(
                Origin::EventBatch,
                Scope::Selection,
                Actions::Upsert,
                batch.key(),
                target.clone()
            )
            .is_ok()
        );
        for (origin, scope, actions) in [
            (Origin::Event, Scope::Selection, Actions::Upsert),
            (Origin::Manual, Scope::Selection, Actions::Upsert),
            (Origin::EventBatch, Scope::Subtree, Actions::Upsert),
            (Origin::EventBatch, Scope::Selection, Actions::Reconcile),
        ] {
            assert!(build(origin, scope, actions, batch.key(), target.clone()).is_err());
        }
        assert!(
            build(
                Origin::EventBatch,
                Scope::Selection,
                Actions::Upsert,
                "wrong-key".into(),
                target.clone()
            )
            .is_err()
        );
        let mut child = target.clone();
        child.directory_id = "10".into();
        child.relative_path = "Movie".into();
        assert!(
            build(
                Origin::EventBatch,
                Scope::Selection,
                Actions::Upsert,
                batch.key(),
                child
            )
            .is_err()
        );
        assert!(!crate::observation::contains(
            Scope::Selection,
            "",
            "Movie/video.mkv"
        ));
    }
}

/// Durable input consists only of an immutable remote directory ID and traversal policy.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EventRequest {
    pub directory_id: String,
    pub recursive: bool,
}
impl EventRequest {
    pub fn validate(&self) -> std::result::Result<(), crate::Error> {
        vane_core::ids::FileId::new(&self.directory_id).map_err(|_| crate::Error::Invalid)?;
        Ok(())
    }
}

/// A bounded batch in one task. Repeated directories are deliberate: they represent
/// distinct hints and allow the run to report how many reconciliations were merged.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EventBatch {
    pub requests: Vec<EventRequest>,
}
impl EventBatch {
    pub fn single(request: EventRequest) -> Self {
        Self {
            requests: vec![request],
        }
    }
    pub fn validate(&self) -> std::result::Result<(), crate::Error> {
        if self.requests.is_empty() || self.requests.len() > 64 {
            return Err(crate::Error::Invalid);
        }
        for request in &self.requests {
            request.validate()?;
        }
        Ok(())
    }
    pub fn decode(value: serde_json::Value) -> serde_json::Result<Self> {
        serde_json::from_value(value)
    }
}

#[cfg(test)]
mod checkpoint_format_tests {
    use super::*;
    #[test]
    fn checkpoint_accepts_only_current_bounded_batch() {
        let request = EventRequest {
            directory_id: "12".into(),
            recursive: true,
        };
        assert!(EventBatch::decode(serde_json::to_value(&request).unwrap()).is_err());
        let batch = EventBatch::single(request);
        assert!(
            EventBatch::decode(serde_json::to_value(&batch).unwrap())
                .unwrap()
                .validate()
                .is_ok()
        );
        assert!(EventBatch { requests: vec![] }.validate().is_err());
        assert!(
            EventBatch {
                requests: vec![batch.requests[0].clone(); 65]
            }
            .validate()
            .is_err()
        );
    }
}
