use serde::{Deserialize, Serialize};

/// Counters written to `sync_runs.stats`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunStats {
    /// Explicit final materialization eligibility, including uncounted incomplete receipts.
    pub materialization_incomplete: bool,
    /// Remote directories listed successfully.
    pub dirs: u64,
    /// Pages fetched.
    pub pages: u64,
    /// Actual directory-list attempts, including retries (not ancestor/flat calls).
    pub directory_requests: u64,
    /// Hints represented by an EVENT batch; overwritten when replaying its checkpoint.
    pub event_hints: u64,
    /// Redundant directory reconciliations eliminated by a fully listed batch.
    pub event_merged: u64,
    /// Live targets outside this task, for per-hint result reconciliation.
    pub event_outside_directories: Vec<String>,
    /// Remote files staged (after whitelist filtering).
    pub remote_files: u64,
    /// Directories whose listing failed after retries.
    pub failed_dirs: u64,
    /// New `.strm` / metadata files written.
    pub created: u64,
    /// Existing on-disk files adopted by strong fingerprint (zero overwrite).
    pub adopted: u64,
    /// Creates blocked by a foreign file at the target.
    pub conflicts_create: u64,
    /// Completed non-clobbering moves/renames.
    pub moved: u64,
    /// Moves blocked by an occupied target (old path kept).
    pub conflicts_move: u64,
    /// Moves refused because the filesystem lacks `RENAME_NOREPLACE`.
    pub unsupported_renames: u64,
    /// Rows whose remote metadata changed in place.
    pub updated: u64,
    /// Owned files rewritten in place (content changed).
    pub rewritten: u64,
    /// `WRITING` / `MOVING` leftovers converged after a crash.
    pub intents_converged: u64,
    /// Files reappearing after a freeze (`AUTO_CANCELLED_REAPPEARED`).
    pub unfrozen: u64,
    /// Videos below the sample threshold.
    pub samples_skipped: u64,
    /// Videos without a play key (cannot be materialised).
    pub skipped_no_play_key: u64,
    /// Metadata downloads that failed or exceeded the size cap.
    pub download_failures: u64,
    /// `CONFLICT_CREATE` rows whose file vanished remotely.
    pub conflict_create_expired: u64,
    /// Objects whose current absence observation advanced below the grace threshold.
    pub missing_advanced: u64,
    /// Files unlinked.
    pub deleted: u64,
    /// Missing objects retained because a current absence proof was unavailable.
    #[serde(default)]
    pub cleanup_deferred: u64,
    /// Files frozen into `pending_deletes`.
    pub frozen: u64,
    /// Empty directories removed after deletions.
    pub empty_dirs_removed: u64,
    /// Stale `.vane.tmp.*` leftovers swept.
    pub temp_files_swept: u64,
    /// Per-file filesystem failures (logged, run continues).
    pub fs_errors: u64,
    /// Incremental arrivals skipped: their parent directory could not be
    /// resolved.
    pub unknown_parent_skipped: u64,
    /// Incremental arrivals refused: their parent is not under the task root
    /// (fail-closed, never materialised).
    pub cross_root_skipped: u64,
    /// Directories backfilled into `cloud_dirs` from `path[]` chains.
    pub backfilled_dirs: u64,
    /// `PATH_TRIGGER` directories not listed because the run hit its bound.
    pub truncated_dirs: u64,
    /// Selected files that could not be safely repaired (see typed issues).
    pub repair_skipped: u64,
}

impl RunStats {
    /// Work failures without per-object attribution cannot certify an in-scope member.
    pub(crate) fn incomplete_work(&self) -> bool {
        self.materialization_incomplete
            || [
                self.truncated_dirs,
                self.failed_dirs,
                self.download_failures,
                self.fs_errors,
                self.conflicts_create,
                self.conflicts_move,
                self.unsupported_renames,
                self.skipped_no_play_key,
                self.unknown_parent_skipped,
                self.repair_skipped,
            ]
            .into_iter()
            .any(|count| count > 0)
    }

    /// Only for a completed event run. A fallback parent from a failed position
    /// lookup proves nothing about the object, even when that parent is outside.
    pub fn event_issue(
        &self,
        directory: &str,
        known: bool,
        requires_review: bool,
    ) -> Option<crate::enums::EventIssue> {
        use crate::enums::EventIssue;
        if self.truncated_dirs > 0 {
            return Some(EventIssue::Bound);
        }
        if requires_review {
            return Some(EventIssue::Review);
        }
        if self
            .event_outside_directories
            .iter()
            .any(|id| id == directory)
        {
            return known.then_some(EventIssue::Review);
        }
        self.incomplete_work().then_some(EventIssue::Review)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enums::EventIssue::{Bound, Review};

    #[test]
    fn independent_event_results_require_reliable_position_and_scope() {
        let mut stats = RunStats {
            event_outside_directories: vec!["20".into()],
            ..RunStats::default()
        };
        assert_eq!(stats.event_issue("20", false, false), None);
        assert_eq!(stats.event_issue("20", true, false), Some(Review));
        // A deletion or unknown position may use the same fallback directory.
        assert_eq!(stats.event_issue("20", false, true), Some(Review));
        assert_eq!(stats.event_issue("10", false, true), Some(Review));
        assert_eq!(stats.event_issue("10", true, false), None);
        stats.materialization_incomplete = true;
        assert_eq!(stats.event_issue("10", false, false), Some(Review));
        assert_eq!(stats.event_issue("20", false, false), None);
        stats.materialization_incomplete = false;
        stats.failed_dirs = 1;
        assert_eq!(stats.event_issue("10", true, false), Some(Review));
        stats.truncated_dirs = 1;
        assert_eq!(stats.event_issue("20", false, false), Some(Bound));
        assert_eq!(stats.event_issue("10", true, false), Some(Bound));
    }
}
