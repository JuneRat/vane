//! Single source of truth for every status / type string (AGENTS.md §3).
//!
//! Each enum carries its wire spelling in one place; SQL literals in
//! migrations and partial indexes must be verified against `as_str()` by the
//! `vane-db` test-suite (docs/database.md §1).

use std::{fmt, str::FromStr};

use crate::error::EnumParseError;

/// Generate an enum with `as_str()` / `FromStr` / `Display` / `ALL` / `EXPECTED`
/// from a single `Variant => "wire"` table.
macro_rules! str_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $wire:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        $vis enum $name {
            $( $(#[$vmeta])* $variant, )+
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [$name] = &[ $( $name::$variant, )+ ];

            /// Accepted wire values, for error messages.
            pub const EXPECTED: &'static [&'static str] = &[ $( $wire, )+ ];

            /// Canonical wire spelling. Use this instead of string literals.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( $name::$variant => $wire, )+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = EnumParseError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $( $wire => Ok($name::$variant), )+
                    other => Err(EnumParseError {
                        type_name: core::any::type_name::<$name>(),
                        input: other.to_owned(),
                        expected: Self::EXPECTED,
                    }),
                }
            }
        }

        impl $name {
            /// Parse a wire value, same as `FromStr` but callable in const-free
            /// expression positions where `str::parse` reads poorly.
            pub fn parse(s: &str) -> Result<Self, EnumParseError> {
                s.parse()
            }
        }
    };
}

str_enum! {
    /// Organizer audit mode; cloud execution is protocol-gated.
    pub enum OrganizerRunMode { DryRun => "DRY_RUN", Execute => "EXECUTE" }
}
str_enum! {
    /// Organizer run lifecycle.
    pub enum OrganizerRunStatus {
        Planned => "PLANNED", Running => "RUNNING", Completed => "COMPLETED",
        Partial => "PARTIAL", PausedRateLimit => "PAUSED_RATE_LIMIT", Failed => "FAILED",
    }
}

str_enum! {
    /// The provider environment is fixed when a preview is consumed.
    pub enum OrganizerExecutionEnvironment { Offline => "OFFLINE", Open115 => "OPEN115" }
}
str_enum! {
    /// Organizer journal lifecycle; independent of immutable dry-run records.
    pub enum OrganizerExecutionStatus {
        Pending => "PENDING", Running => "RUNNING", Completed => "COMPLETED",
        Cancelled => "CANCELLED", PausedRateLimit => "PAUSED_RATE_LIMIT",
        NeedsReview => "NEEDS_REVIEW", Failed => "FAILED",
    }
}
str_enum! {
    /// A dispatch is durable before HTTP; uncertain writes are never reset blindly.
    pub enum OrganizerStepStatus {
        Pending => "PENDING", InFlight => "IN_FLIGHT", Verified => "VERIFIED",
        Refused => "REFUSED",
    }
}
str_enum! {
    /// Durable organizer operator requests, independent of journal revisions.
    pub enum OrganizerControlKind { CancelRequested => "CANCEL_REQUESTED", ResumeRequested => "RESUME_REQUESTED" }
}
str_enum! {
    /// Closing the remaining plan preserves verified effects and the original lifecycle.
    pub enum OrganizerDispositionKind { AbandonRemaining => "abandon_remaining" }
}
str_enum! {
    /// Delivery of a verified archive to an existing targeted sync task.
    pub enum OrganizerSyncStatus {
        Pending => "PENDING", Accepted => "ACCEPTED", Skipped => "SKIPPED",
        NoMatch => "NO_MATCH", NeedsReview => "NEEDS_REVIEW",
    }
}
str_enum! {
    /// Netdisk driver family. The wire value is the `{driver}` segment of `/p/`
    /// URLs and `driver_kind` columns. Code identifiers use `open115`, the wire
    /// uses `115` (architecture.md §1.3 naming rule).
    pub enum DriverKind {
        /// 115 开放平台 (Phase 1 launch driver).
        Open115 => "115",
    }
}

str_enum! {
    /// `accounts.status` (database.md §2.1).
    pub enum AccountStatus {
        /// Credentials valid and usable.
        Active => "ACTIVE",
        /// User interaction is required to re-authorize the account.
        ReauthRequired => "REAUTH_REQUIRED",
        /// Administratively disabled; never contacted.
        Disabled => "DISABLED",
    }
}

str_enum! {
    /// Cloud download task state; independent of Vane synchronization runs.
    pub enum OfflineTaskStatus {
        /// Waiting for upstream allocation.
        Pending => "PENDING",
        /// Download in progress at the netdisk.
        Downloading => "DOWNLOADING",
        /// The netdisk reports success.
        Completed => "COMPLETED",
        /// The netdisk reports failure.
        Failed => "FAILED",
        /// Missing or newly introduced upstream state.
        Unknown => "UNKNOWN",
    }
}

str_enum! {
    /// Task records that can be cleared while retaining their source files.
    pub enum OfflineClearScope {
        /// Completed task records.
        Completed => "COMPLETED",
        /// Failed task records.
        Failed => "FAILED",
    }
}

str_enum! {
    /// `accounts.ip_scope` — cache-key isolation granularity for CDN links.
    pub enum IpScope {
        /// One cache entry per `(account, play_key, ua)`.
        Global => "GLOBAL",
        /// Additionally isolated by IP family (IPv4 vs IPv6).
        IpFamily => "IP_FAMILY",
        /// Additionally isolated by exact client IP.
        ClientIp => "CLIENT_IP",
    }
}

str_enum! {
    /// `media_servers.server_kind`.
    pub enum ServerKind {
        /// Emby.
        Emby => "EMBY",
        /// Jellyfin.
        Jellyfin => "JELLYFIN",
    }
}

str_enum! {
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

str_enum! {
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

str_enum! {
    /// `sync_runs.mode`.
    pub enum SyncRunMode {
        /// Bounded BFS full scan (Phase 1).
        Full => "FULL",
        /// Flat reverse-chronological incremental scan (`[Phase 2]`, P2-1.3):
        /// lists the account's recent uploads and reconciles new arrivals;
        /// renames / moves / deletes are left to the low-frequency full scan.
        Incremental => "INCREMENTAL",
        /// Targeted ingestion triggered through `POST /api/v1/sync/trigger-path`
        /// (`[Phase 2]`): syncs one remote subtree named by the caller.
        PathTrigger => "PATH_TRIGGER",
        /// Administrator-selected managed files; never performs deletion.
        FileRepair => "FILE_REPAIR",
        /// Bounded reconciliation of a directory named by an event hint.
        Event => "EVENT",
    }
}

str_enum! {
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

impl Default for SyncRunMode {
    /// A run without an explicit mode is a full scan.
    fn default() -> Self {
        Self::Full
    }
}

str_enum! {
    /// Request class of the three-channel quota (architecture.md §5.3).
    /// `vane-proxy` picks the class for playback lookups and carries it as a
    /// hint in `ResolveRequest`; `vane-sync`'s quota governor enforces it.
    pub enum QuotaClass {
        /// P0 — playback and active transcodes: hard reserve, 3 s queue, then 503.
        Playback => "P0_PLAYBACK",
        /// P1 — incremental sync, webhook targets, metadata downloads: non-reserved pool only.
        Incremental => "P1_INCREMENTAL",
        /// P2 — full BFS and inactive background probes: only while P0 is idle
        /// and the hour window is below the utilisation threshold.
        Background => "P2_BACKGROUND",
    }
}

str_enum! {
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

str_enum! {
    /// `VANE_LOG_LEVEL` / `log_level` (static configuration, architecture.md §7.1).
    #[derive(Default)]
    pub enum LogLevel {
        /// Most verbose.
        Trace => "trace",
        /// Debug.
        Debug => "debug",
        /// Default.
        #[default]
        Info => "info",
        /// Warnings only.
        Warn => "warn",
        /// Errors only.
        Error => "error",
    }
}

impl<'de> serde::Deserialize<'de> for LogLevel {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

str_enum! {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_kind_wire_value_is_115() {
        assert_eq!(DriverKind::Open115.as_str(), "115");
        assert_eq!("115".parse::<DriverKind>().unwrap(), DriverKind::Open115);
        assert!("open115".parse::<DriverKind>().is_err());
        assert!("P115".parse::<DriverKind>().is_err());
        assert_eq!(DriverKind::ALL, &[DriverKind::Open115]);
    }

    #[test]
    fn every_enum_roundtrips_and_lists_all_variants() {
        macro_rules! check {
            ($ty:ty) => {
                for v in <$ty>::ALL {
                    assert_eq!(<$ty>::from_str(v.as_str()).unwrap(), *v);
                    assert_eq!(v.to_string(), v.as_str());
                }
                let err = "nope".parse::<$ty>().unwrap_err();
                assert!(err.to_string().contains("nope"));
                assert!(err.to_string().contains(<$ty>::ALL[0].as_str()));
            };
        }
        check!(DriverKind);
        check!(AccountStatus);
        check!(OfflineTaskStatus);
        check!(OfflineClearScope);
        check!(IpScope);
        check!(ServerKind);
        check!(FileCategory);
        check!(FileStatus);
        check!(SyncRunMode);
        check!(QuotaClass);
        check!(SyncRunStatus);
        check!(PendingDeleteResolution);
        check!(LogLevel);
        assert_eq!(LogLevel::default(), LogLevel::Info);
    }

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
        assert_eq!(
            SyncRunStatus::ALL
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>(),
            [
                "RUNNING",
                "PAUSED_COOLDOWN",
                "COMPLETED",
                "ABORTED_ERROR",
                "CANCELLED",
                "DELETE_FROZEN"
            ]
        );
        assert_eq!(
            PendingDeleteResolution::ALL
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>(),
            [
                "PENDING",
                "APPROVED_EXECUTED",
                "REJECTED_DISCARDED",
                "AUTO_CANCELLED_REAPPEARED",
                "SKIPPED_STALE"
            ]
        );
        // database.md §2.8: scan modes followed by explicit file repair.
        assert_eq!(
            SyncRunMode::ALL
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>(),
            [
                "FULL",
                "INCREMENTAL",
                "PATH_TRIGGER",
                "FILE_REPAIR",
                "EVENT"
            ]
        );
    }
}
