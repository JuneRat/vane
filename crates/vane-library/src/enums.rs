//! Library file categories and lifecycle wire values.
vane_core::str_enum! {
    /// `media_files.file_category`.
    pub enum FileCategory {
        /// Video (materialised as `.strm`).
        Video => "VIDEO",
        /// Subtitle sidecar.
        Subtitle => "SUBTITLE",
        /// NFO metadata.
        Nfo => "NFO",
        /// Poster / fanart / still.
        Image => "IMAGE",
    }
}

vane_core::str_enum! {
    /// `media_files.status` — write-ahead intent states included
    /// (database.md §4.1 state table).
    pub enum FileStatus {
        /// Write-ahead intent: about to be created on disk at `local_rel_path`.
        Writing => "WRITING",
        /// On disk and tracked.
        Active => "ACTIVE",
        /// Write-ahead intent: a non-clobbering move is in flight.
        Moving => "MOVING",
        /// Delete frozen by the budget; awaiting manual approval.
        DeleteFrozen => "DELETE_FROZEN",
        /// Deleted from disk; kept as history.
        Deleted => "DELETED",
        /// Never written: target path is occupied by an unmanaged file.
        ConflictCreate => "CONFLICT_CREATE",
        /// Move blocked: target path occupied; still holds the old path.
        ConflictMove => "CONFLICT_MOVE",
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_status_matches_database_state_table() {
        assert_eq!(
            FileStatus::ALL
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>(),
            [
                "WRITING",
                "ACTIVE",
                "MOVING",
                "DELETE_FROZEN",
                "DELETED",
                "CONFLICT_CREATE",
                "CONFLICT_MOVE"
            ]
        );
    }
    #[test]
    fn library_enums_roundtrip_and_reject_unknown_values() {
        macro_rules! check {
            ($ty:ty) => {
                for value in <$ty>::ALL {
                    assert_eq!(value.as_str().parse::<$ty>().unwrap(), *value);
                    assert_eq!(value.to_string(), value.as_str());
                }
                assert!("unknown".parse::<$ty>().is_err());
            };
        }
        check!(FileCategory);
        check!(FileStatus);
    }
}

vane_core::str_enum! {
    /// `sync_runs.mode`.
    #[derive(Default)]
    pub enum SyncRunMode {
        /// Bounded traversal of an explicit directory.
        #[default]
        Full => "FULL",
        /// Flat reverse-chronological incremental scan (`[Phase 2]`, P2-1.3):
        /// lists the account's recent uploads and reconciles new arrivals;
        /// renames / moves / deletes are left to the low-frequency full scan.
        Incremental => "INCREMENTAL",
        /// Fixed-request subtree ingestion; no independent admission path.
        PathTrigger => "PATH_TRIGGER",
        /// Administrator-selected managed files; never performs deletion.
        FileRepair => "FILE_REPAIR",
        /// Bounded reconciliation of a directory named by an event hint.
        Event => "EVENT",
    }
}

vane_core::str_enum! {
    /// `sync_runs.status`.
    pub enum SyncRunStatus {
        /// Currently executing.
        Running => "RUNNING",
        /// Paused by a rate-limit cooldown; resumable from `bfs_checkpoint`.
        PausedCooldown => "PAUSED_COOLDOWN",
        /// Finished cleanly.
        Completed => "COMPLETED",
        /// Aborted by an error (not resumable).
        AbortedError => "ABORTED_ERROR",
        /// Stopped by the operator at a safe boundary; never resumed.
        Cancelled => "CANCELLED",
        /// Finished with the delete phase frozen.
        DeleteFrozen => "DELETE_FROZEN",
    }
}

vane_core::str_enum! {
    /// `pending_deletes.resolution`.
    pub enum PendingDeleteResolution {
        /// Awaiting administrator decision.
        Pending => "PENDING",
        /// Approved and the file was unlinked.
        ApprovedExecuted => "APPROVED_EXECUTED",
        /// Rejected; local file kept (`delete_protected = TRUE`).
        RejectedDiscarded => "REJECTED_DISCARDED",
        /// The file reappeared on the netdisk before approval.
        AutoCancelledReappeared => "AUTO_CANCELLED_REAPPEARED",
        /// Re-validation before unlink failed; nothing was deleted.
        SkippedStale => "SKIPPED_STALE",
    }
}

vane_core::str_enum! {
    /// Operator-visible event coverage and processing issues.
    pub enum EventIssue {
        Auth => "AUTH_REQUIRED",
        RateLimited => "RATE_LIMITED",
        Unavailable => "UPSTREAM_UNAVAILABLE",
        Coverage => "COVERAGE_LIMIT",
        Review => "MANUAL_REVIEW",
        Bound => "WORK_LIMIT",
        Failed => "RECONCILE_FAILED",
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    #[test]
    fn lifecycle_values_roundtrip_and_reject_unknown() {
        for v in SyncRunMode::ALL {
            assert_eq!(v.as_str().parse::<SyncRunMode>().unwrap(), *v);
            assert_eq!(v.to_string(), v.as_str());
        }
        assert!("unknown".parse::<SyncRunMode>().is_err());
        for v in SyncRunStatus::ALL {
            assert_eq!(v.as_str().parse::<SyncRunStatus>().unwrap(), *v);
            assert_eq!(v.to_string(), v.as_str());
        }
        assert!("unknown".parse::<SyncRunStatus>().is_err());
        for v in PendingDeleteResolution::ALL {
            assert_eq!(v.as_str().parse::<PendingDeleteResolution>().unwrap(), *v);
            assert_eq!(v.to_string(), v.as_str());
        }
        assert!("unknown".parse::<PendingDeleteResolution>().is_err());
        for v in EventIssue::ALL {
            assert_eq!(v.as_str().parse::<EventIssue>().unwrap(), *v);
            assert_eq!(v.to_string(), v.as_str());
        }
        assert!("unknown".parse::<EventIssue>().is_err());
    }
}
