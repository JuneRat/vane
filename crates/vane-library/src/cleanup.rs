//! Shared cleanup qualification. Adapters supply complete observations and
//! fresh original-ID facts; listing absence alone never authorizes an effect.
use crate::entity::{DeleteBudget, MediaFile};
use crate::enums::{FileCategory, FileStatus};
use crate::{Binding, Error, Scope};
use vane_core::{ids::FileId, path::validate_relative_path};

/// Stable fingerprint used by request admission and cleanup revalidation.
pub fn policy_revision(policy: &impl std::fmt::Debug) -> String {
    blake3::hash(format!("library-policy-v1:{policy:?}").as_bytes())
        .to_hex()
        .to_string()
}

pub const MAX_MANAGED: usize = 50_000;
pub const MAX_EFFECTS: usize = 100;
pub const GRACE_SECONDS: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "SavedSnapshot")]
pub struct Snapshot {
    binding: Binding,
    scope: Scope,
    path: String,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedSnapshot {
    binding: Binding,
    scope: Scope,
    path: String,
}
impl TryFrom<SavedSnapshot> for Snapshot {
    type Error = Error;
    fn try_from(saved: SavedSnapshot) -> Result<Self, Error> {
        Self::new(saved.binding, saved.scope, saved.path)
    }
}
impl Snapshot {
    pub fn new(binding: Binding, scope: Scope, path: String) -> Result<Self, Error> {
        binding.validate()?;
        if scope == Scope::Selection || path.len() > 1024 || path.split('/').count() > 64 {
            return Err(Error::Invalid);
        }
        if !path.is_empty() {
            validate_relative_path(&path).map_err(|_| Error::Invalid)?;
        }
        Ok(Self {
            binding,
            scope,
            path,
        })
    }
    pub fn validate(&self, directory: Option<&str>) -> Result<(), Error> {
        Self::new(self.binding.clone(), self.scope, self.path.clone())?;
        if let Some(id) = directory {
            FileId::new(id).map_err(|_| Error::Invalid)?;
            if (self.path.is_empty() && id != self.binding.root_id)
                || (!self.path.is_empty() && id == "0")
                || (id != "0" && id.starts_with('0'))
            {
                return Err(Error::Invalid);
            }
        }
        Ok(())
    }
    pub fn binding(&self) -> &Binding {
        &self.binding
    }
    pub fn scope(&self) -> Scope {
        self.scope
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn contains(&self, path: &str) -> bool {
        crate::observation::contains(self.scope, &self.path, path)
    }
}

pub fn grace_ready(observations: u32, first: i64, now: i64, minimum: u32) -> bool {
    observations >= minimum.max(2)
        && now
            .checked_sub(first)
            .is_some_and(|age| age >= GRACE_SECONDS)
}
pub fn eligible(file: &MediaFile, seq: u64) -> bool {
    file.last_seen_run_seq() < seq
        && !file.delete_protected()
        && file.local_rel_path().is_some()
        && matches!(file.status(), FileStatus::Active | FileStatus::ConflictMove)
}
pub fn counts<'a>(files: impl IntoIterator<Item = &'a MediaFile>) -> (u64, u64) {
    files.into_iter().fold((0, 0), |(v, m), f| {
        if f.category() == FileCategory::Video {
            (v + 1, m)
        } else {
            (v, m + 1)
        }
    })
}
pub fn frozen(budget: &DeleteBudget, candidates: (u64, u64), baseline: (u64, u64)) -> bool {
    budget.video.is_exceeded(candidates.0, baseline.0)
        || budget.meta.is_exceeded(candidates.1, baseline.1)
        || candidates.0.saturating_add(candidates.1) > MAX_EFFECTS as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_observations_and_time_are_both_required() {
        assert!(!grace_ready(1, 0, GRACE_SECONDS * 2, 1));
        assert!(!grace_ready(2, 0, GRACE_SECONDS - 1, 1));
        assert!(!grace_ready(2, 0, GRACE_SECONDS, 3));
        assert!(!grace_ready(2, 20, 10, 2));
        assert!(grace_ready(2, 0, GRACE_SECONDS, 2));
    }
    #[test]
    fn both_budgets_and_the_execution_window_freeze_the_batch() {
        let budget = DeleteBudget::DEFAULT;
        assert!(!frozen(&budget, (0, 0), (0, 0)));
        assert!(frozen(&budget, (101, 0), (10_000, 10_000)));
        assert!(frozen(&budget, (0, 101), (10_000, 10_000)));
        assert!(frozen(&budget, (100, 100), (100, 100)));
    }
    #[test]
    fn restored_cleanup_snapshots_cannot_bypass_scope_invariants() {
        let binding = Binding {
            task_id: uuid::Uuid::now_v7(),
            account_id: uuid::Uuid::now_v7(),
            root_id: "9".into(),
            root_path: "/Media".into(),
            generation: 1,
            revision: "a".repeat(64),
        };
        let snapshot = Snapshot::new(binding, Scope::Subtree, "Movie".into()).unwrap();
        let valid = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(
            serde_json::from_value::<Snapshot>(valid.clone()).unwrap(),
            snapshot
        );
        for (field, value) in [("scope", "selection"), ("path", "../Movie")] {
            let mut invalid = valid.clone();
            invalid[field] = serde_json::json!(value);
            assert!(serde_json::from_value::<Snapshot>(invalid).is_err());
        }
        assert!(snapshot.validate(Some("0")).is_err());
        assert!(snapshot.validate(Some("09")).is_err());
    }
}
