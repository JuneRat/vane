//! One synchronisation run: the eight-step pipeline (architecture.md §6.2)
//! around a bounded, checkpointed BFS — plus the two partial-run modes of
//! Phase 2 (P2-1.3).
//!
//! ```text
//! 1 lock + start/resume run   2 listing (BFS | flat recent | target subtree)
//! 3 converge intents + diff   4 moves   5 creates / content updates
//! 6 missing counters          7 delete budget → unlink or freeze   (FULL only)
//! 8 finalize + watermark + notify                                     (lock released by the caller)
//! ```
//! Hard rules: no HTTP inside an open transaction; rate limits pause with the
//! checkpoint and staged items kept; listing interruptions skip diff/delete,
//! while materialization interruptions skip deletion and watermarks.
//!
//! Modes (architecture.md §6.1, database.md §2.8):
//! - `FULL` — manual BFS over an explicitly selected subtree; the only mode that
//!   converges crash-leftover intents, adopts moved identities, prunes
//!   `cloud_dirs`, advances `missing_scans` and may delete;
//! - `INCREMENTAL` — the flat reverse-chronological listing with early stop at
//!   the watermark; new arrivals only;
//! - `PATH_TRIGGER` — a bounded BFS seeded at one caller-named directory.
//! - `EVENT` — bounded current-state reconciliation of a changed directory.
//! - `FILE_REPAIR` — revalidate and repair explicitly selected files.
//!
//! The partial modes share steps 3–5 (write-ahead intents, sticky naming,
//! strong-fingerprint adoption, metadata download) but **never** advance
//! `missing_scans` and **never** enter the delete phase: their view of the
//! tree is partial, so "not listed" is not "gone".

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::progress::{ActivityKind, IssueCode, Stage, Tracker};
use futures_util::future::try_join_all;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::sync::Mutex as AsyncMutex;
use vane_cloud::{account::RateLimits, credentials::Credentials};
use vane_core::{
    enums::{DriverKind, QuotaClass, SyncRunMode, SyncRunStatus},
    ids::{AccountId, FileId, SyncRunId, TaskId},
    path::validate_relative_path,
};
use vane_db::{
    LockDomain, PgAdvisoryLockGuard,
    json::QuotaConfigJson,
    repos::{accounts, media_files, sync_runs, sync_tasks},
    rows::{CloudDirRecord, StagedItem, SyncRunRow},
};
use vane_drivers::{DriverError, ErrorKind, ListPage, PathNode, StorageDriver};
use vane_library::{entity::SyncTask, enums::FileCategory};

use crate::{
    AcquireError, Channel, Domain, RootDir, SyncEngine, SyncError,
    bfs::{BfsState, QueueEntry},
    error::Result,
    incremental, path_trigger,
};
use vane_library::names;

/// Caller-controlled switches for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunOptions {
    /// Run even when the task is `enabled = FALSE` (manual trigger).
    pub force: bool,
    /// Fail fast with [`SyncError::TaskBusy`] instead of waiting for the
    /// task lock (manual triggers from the Admin API).
    pub nowait: bool,
    /// A fresh run's mode. FULL requires the explicit scoped entry point.
    /// INCREMENTAL always remains bounded incremental work, including its first run.
    /// Paused FULL runs require a manual request for the same saved directory.
    pub mode: SyncRunMode,
}

impl RunOptions {
    fn validate_target(self, target: Option<&str>) -> Result<()> {
        if let Some(path) = target {
            if self.mode != SyncRunMode::Full || !path.is_empty() {
                validate_relative_path(path)?;
            }
        } else if matches!(
            self.mode,
            SyncRunMode::Full
                | SyncRunMode::PathTrigger
                | SyncRunMode::FileRepair
                | SyncRunMode::Event
        ) {
            return Err(SyncError::Inconsistent(
                "targeted runs require their dedicated entry point".into(),
            ));
        }
        Ok(())
    }
}

/// Counters written to `sync_runs.stats`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunStats {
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
    /// Rows whose `missing_scans` advanced this run (below threshold).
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
    /// Legacy audit counter. New runs never fall back to FULL.
    pub degraded_to_full: u64,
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

/// Summary of a finished (or paused/aborted) run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunReport {
    /// Run id.
    pub run_id: SyncRunId,
    /// Task-monotonic sequence number.
    pub run_seq: u64,
    /// Whether this run resumed a `PAUSED_COOLDOWN` checkpoint.
    pub resumed: bool,
    /// Final status.
    pub status: SyncRunStatus,
    /// Counters.
    pub stats: RunStats,
    /// Error summary for aborted runs.
    pub error: Option<String>,
}

impl Serialize for RunReport {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(6))?;
        m.serialize_entry("run_id", &self.run_id.to_string())?;
        m.serialize_entry("run_seq", &self.run_seq)?;
        m.serialize_entry("resumed", &self.resumed)?;
        m.serialize_entry("status", self.status.as_str())?;
        m.serialize_entry("stats", &self.stats)?;
        m.serialize_entry("error", &self.error)?;
        m.end()
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq)]
pub enum RunOutcome {
    /// Reached the end of the pipeline.
    Completed(RunReport),
    /// Paused by a 429; the checkpoint is kept for automatic resume.
    PausedCooldown(RunReport),
    /// Aborted (auth/app error or failed directories); nothing was deleted.
    Aborted(RunReport),
    /// Finished with the delete phase frozen for approval.
    DeleteFrozen(RunReport),
    /// Operator stopped the run; already completed file operations are retained.
    Cancelled(RunReport),
}

impl RunOutcome {
    /// The report regardless of the variant.
    #[must_use]
    pub fn report(&self) -> &RunReport {
        match self {
            Self::Completed(r)
            | Self::PausedCooldown(r)
            | Self::Aborted(r)
            | Self::DeleteFrozen(r)
            | Self::Cancelled(r) => r,
        }
    }

    /// Whether the run ended in a terminal state.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::PausedCooldown(_))
    }
}

/// Result of one driver call after retries / auth reload.
pub(crate) enum DriverOutcome<T> {
    /// The answer.
    Ok(T),
    /// HTTP 429: pause the run.
    Paused,
    /// Unrecoverable for this account: abort the run.
    Aborted(String),
    /// Failed after retries: the page/lookup is unusable.
    Failed,
}

/// Result of one page fetch after retries / auth reload.
pub(crate) enum PageResult {
    /// A page.
    Page(ListPage),
    /// HTTP 429: pause the run.
    Paused,
    /// Unrecoverable for this account: abort the run.
    Aborted(String),
    /// Directory failed after retries: skip it, disable the delete phase.
    Failed,
}

impl From<DriverOutcome<ListPage>> for PageResult {
    fn from(o: DriverOutcome<ListPage>) -> Self {
        match o {
            DriverOutcome::Ok(p) => Self::Page(p),
            DriverOutcome::Paused => Self::Paused,
            DriverOutcome::Aborted(r) => Self::Aborted(r),
            DriverOutcome::Failed => Self::Failed,
        }
    }
}

/// Outcome of the listing phase, shared by every mode.
#[derive(Debug, Clone, Default)]
pub(crate) struct ListingResult {
    pub(crate) paused: bool,
    pub(crate) abort: Option<String>,
    /// Listings that failed after retries (directories or flat pages).
    pub(crate) failed: u32,
}

impl ListingResult {
    pub(crate) fn aborted(reason: impl Into<String>) -> Self {
        Self {
            abort: Some(reason.into()),
            ..Self::default()
        }
    }

    pub(crate) fn failed() -> Self {
        Self {
            failed: 1,
            ..Self::default()
        }
    }

    pub(crate) fn paused() -> Self {
        Self {
            paused: true,
            ..Self::default()
        }
    }
}

/// Why a listing helper stopped short of its answer. `Paused` / `Aborted` /
/// `Failed` mirror the driver state machine and end the listing phase the
/// same way a failed page does; `Error` carries a hard failure (database,
/// path, JSON) so helpers can use `?` across both kinds of calls.
pub(crate) enum Stop {
    /// HTTP 429 (the helper already persisted its checkpoint).
    Paused,
    /// Unrecoverable for this account.
    Aborted(String),
    /// Failed after retries.
    Failed,
    /// Hard failure that propagates out of the run (boxed: `SyncError` is
    /// large and the variant is rare).
    Error(Box<SyncError>),
}

impl From<SyncError> for Stop {
    fn from(e: SyncError) -> Self {
        Self::Error(Box::new(e))
    }
}

// The helpers mix database, path and JSON calls; every error `?` converts
// becomes a hard stop.
impl From<vane_db::DbError> for Stop {
    fn from(e: vane_db::DbError) -> Self {
        Self::from(SyncError::from(e))
    }
}

impl From<vane_core::ids::IdError> for Stop {
    fn from(e: vane_core::ids::IdError) -> Self {
        Self::from(SyncError::from(e))
    }
}

impl From<serde_json::Error> for Stop {
    fn from(e: serde_json::Error) -> Self {
        Self::from(SyncError::from(e))
    }
}

impl Stop {
    /// Fold a helper's stop into the listing result, propagating hard errors.
    pub(crate) fn into_listing(self) -> Result<ListingResult> {
        Ok(match self {
            Self::Paused => ListingResult::paused(),
            Self::Aborted(r) => ListingResult::aborted(r),
            Self::Failed => ListingResult::failed(),
            Self::Error(e) => return Err(*e),
        })
    }
}

/// Per-run context shared by every phase.
pub(crate) struct RunCtx<'a> {
    pub engine: &'a SyncEngine,
    /// Policy snapshot taken when the run started.
    pub policy: Arc<crate::SyncPolicy>,
    pub pool: PgPool,
    pub task: SyncTask,
    pub account_id: AccountId,
    pub driver_kind: DriverKind,
    pub driver: Arc<dyn StorageDriver>,
    /// Quota class of this run's listings: full scans are P2, incremental
    /// and path-triggered runs are P1.
    pub class: QuotaClass,
    /// The mode this run was started with (a resumed run keeps its own).
    pub mode: SyncRunMode,
    /// `true` for `INCREMENTAL` / `PATH_TRIGGER`: the run sees part of the
    /// tree, so no intent convergence, no move-candidate adoption, no
    /// `missing_scans` and no delete phase.
    pub partial: bool,
    pub run_id: SyncRunId,
    pub run_seq: u64,
    pub resumed: bool,
    /// `sync_runs.started_at` of this run (the original start when resumed).
    pub started_at: OffsetDateTime,
    pub root: RootDir,
    pub stats: Mutex<RunStats>,
    pub progress: Tracker,
    /// Set when materialization must pause or abort: skip further downloads.
    downloads_halted: AtomicBool,
    /// Semantic materialization result, kept separately from observation counters.
    materialize_state: Mutex<MaterializeState>,
    /// Incremental-run state (parent cache, watermark threshold); idle in
    /// the other modes.
    pub inc: incremental::State,
    /// `PATH_TRIGGER` only: the target path of a fresh run (a resumed run
    /// reads it back from its checkpoint).
    pub path_target: Option<String>,
    /// Fixed requests reject a replacement directory at the same path.
    pub path_requested_id: Option<FileId>,
    pub repair: Option<crate::repair::RepairRequest>,
    pub directory_request: Option<vane_library::Request>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MaterializeInterrupt {
    Paused,
    Aborted(String),
}

#[derive(Debug)]
struct MaterializeState {
    interrupt: Option<MaterializeInterrupt>,
    watermark_eligible: bool,
}

impl Default for MaterializeState {
    fn default() -> Self {
        Self {
            interrupt: None,
            watermark_eligible: true,
        }
    }
}

impl RunCtx<'_> {
    pub(crate) fn covers(&self, path: &str) -> bool {
        if let Some(request) = &self.directory_request {
            return vane_library::observation::contains(
                request.scope(),
                &request.target().relative_path,
                path,
            );
        }
        self.mode == SyncRunMode::Full
            && self.path_target.as_deref().is_some_and(|scope| {
                scope.is_empty()
                    || path
                        .strip_prefix(scope)
                        .is_some_and(|tail| tail.starts_with('/'))
            })
    }

    pub(crate) fn db(&self) -> &PgPool {
        &self.pool
    }

    /// Bump a counter.
    pub(crate) fn stat(&self, f: impl FnOnce(&mut RunStats)) {
        let mut s = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut s);
    }

    /// Snapshot of the counters.
    pub(crate) fn stats_snapshot(&self) -> RunStats {
        self.stats.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Recheck current account access after a quota wait. The shared source
    /// owns rotation, pending persistence and account availability.
    pub(crate) async fn current_creds(&self) -> Result<Credentials> {
        let result = self
            .cancel_safe(self.engine.creds.load(self.account_id))
            .await?;
        self.check_cancelled().await?;
        result
    }

    /// Replace `rejected` after `AuthExpired`: the token was kicked or simply
    /// expired mid-run. Callers bound this to one attempt per failed request
    /// and replay once; there is no per-run budget, so a scan that outlives
    /// several access tokens refreshes as often as needed.
    pub(crate) async fn refresh_creds(&self, rejected: &Credentials) -> bool {
        let _activity = self
            .progress
            .activity(ActivityKind::RefreshingCredentials, None, None);
        match self
            .engine
            .creds
            .refresh_rejected(self.account_id, rejected)
            .await
        {
            Ok(_) => true,
            Err(e) => {
                tracing::error!(account = %self.account_id, error = %e, "credential refresh after AuthExpired failed");
                false
            }
        }
    }

    /// The refresh token is dead: flag the account so nothing keeps retrying
    /// until an administrator re-authorises it.
    pub(crate) async fn mark_reauth_required(&self) {
        if let Err(e) = self
            .engine
            .creds
            .mark_reauth_required(self.account_id)
            .await
        {
            tracing::error!(account = %self.account_id, error = %e, "marking the account REAUTH_REQUIRED failed");
        }
    }

    /// Whether metadata downloads were halted by a run-level condition.
    pub(crate) fn downloads_halted(&self) -> bool {
        self.downloads_halted.load(Ordering::SeqCst)
    }

    pub(crate) fn pause_materialization(&self) {
        self.downloads_halted.store(true, Ordering::SeqCst);
        let mut state = self
            .materialize_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.interrupt.is_none() {
            state.interrupt = Some(MaterializeInterrupt::Paused);
        }
    }

    pub(crate) fn abort_materialization(&self, reason: impl Into<String>) {
        self.downloads_halted.store(true, Ordering::SeqCst);
        let mut state = self
            .materialize_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.interrupt = Some(MaterializeInterrupt::Aborted(reason.into()));
    }

    pub(crate) fn materialize_interrupt(&self) -> Option<MaterializeInterrupt> {
        self.materialize_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .interrupt
            .clone()
    }

    pub(crate) fn watermark_eligible(&self) -> bool {
        self.materialize_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watermark_eligible
    }

    pub(crate) fn record_download_failure(&self) {
        self.stat(|s| s.download_failures += 1);
        self.materialize_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watermark_eligible = false;
    }

    pub(crate) fn record_fs_error(&self) {
        self.stat(|s| s.fs_errors += 1);
        self.materialize_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watermark_eligible = false;
    }

    /// Acquire a listing slot through the governor (P2 for a full scan, P1
    /// for an incremental run). P2 waits while P0 is active; an open
    /// `SyncBreaker` fails fast so the run pauses instead of hammering.
    pub(crate) async fn acquire_list(
        &self,
    ) -> std::result::Result<crate::quota::Admission, AcquireError> {
        let _activity = self.progress.activity(ActivityKind::Quota, None, None);
        self.engine
            .governor
            .acquire_owned(self.account_id, Channel::List, self.class)
            .await
    }

    /// Acquire a download-link slot for a metadata fetch (P1).
    pub(crate) async fn acquire_downurl(
        &self,
    ) -> std::result::Result<crate::quota::Admission, AcquireError> {
        let _activity = self.progress.activity(ActivityKind::Quota, None, None);
        tokio::select! {
            result = self.engine.governor.acquire_owned(self.account_id, Channel::Downurl, QuotaClass::Incremental) => result,
            _ = self.wait_for_cancel() => Err(AcquireError::RateLimited),
        }
    }

    /// Persist the already recorded sync incident. Local admission refusal
    /// and finalization do not create or extend an upstream 429.
    pub(crate) async fn cool_down(&self) {
        for write in self.engine.governor.pending_cooldowns(self.account_id) {
            if write.domain() != Domain::Sync {
                continue;
            }
            match accounts::extend_cooldown(
                &self.pool,
                self.account_id,
                write.domain(),
                write.until(),
            )
            .await
            {
                Ok(()) => self.engine.governor.acknowledge_cooldown(&write),
                Err(e) => tracing::error!(error = %e, "writing sync cooldown failed"),
            }
        }
    }

    /// One driver call with the full state machine (architecture.md §6.7):
    /// governor slot → page timeout → one credential refresh + replay on
    /// `AuthExpired` → `ReauthRequired` flags the account → bounded backoff
    /// retries for transient failures. `label` names the call in error
    /// summaries. Every listing-shaped call of the engine goes through here.
    pub(crate) async fn call_driver<T, F, Fut>(&self, label: &str, f: F) -> DriverOutcome<T>
    where
        F: Fn(Credentials) -> Fut,
        Fut: Future<Output = std::result::Result<T, DriverError>>,
    {
        let cfg = &self.policy.config;
        let mut attempt: u32 = 0;
        let mut refreshed = false;
        loop {
            if let Err(error) = self.check_cancelled().await {
                return DriverOutcome::Aborted(error.to_string());
            }
            let permit = match self.cancel_safe(self.acquire_list()).await {
                Ok(Ok(permit)) => permit,
                Ok(Err(_)) => return DriverOutcome::Paused,
                Err(error) => return DriverOutcome::Aborted(error.to_string()),
            };
            let creds = match self.current_creds().await {
                Ok(creds) => creds,
                Err(error) => return DriverOutcome::Aborted(error.to_string()),
            };
            let call = match self
                .cancel_safe(tokio::time::timeout(cfg.page_timeout, f(creds.clone())))
                .await
            {
                Ok(result) => result,
                Err(error) => return DriverOutcome::Aborted(error.to_string()),
            };
            let err = match call {
                Ok(Ok(v)) => {
                    permit.success();
                    return DriverOutcome::Ok(v);
                }
                Ok(Err(e)) => e,
                Err(_) => DriverError::Transport("page timeout".into()),
            };
            // The actual incident is recorded before another response can
            // arrive; pause/finalization only persists this same deadline.
            if matches!(
                &err,
                DriverError::Upstream {
                    kind: ErrorKind::RateLimited,
                    ..
                }
            ) {
                self.engine
                    .governor
                    .on_rate_limited(self.account_id, Domain::Sync);
            }
            drop(permit);
            match &err {
                DriverError::Upstream {
                    kind: ErrorKind::RateLimited,
                    ..
                } => return DriverOutcome::Paused,
                DriverError::Upstream {
                    kind: ErrorKind::AuthExpired,
                    ..
                } if !refreshed => {
                    // Exactly one refresh and one replay per call.
                    refreshed = true;
                    if self.refresh_creds(&creds).await {
                        continue;
                    }
                    return DriverOutcome::Aborted(format!(
                        "{label}: access token refused and could not be refreshed"
                    ));
                }
                DriverError::Upstream {
                    kind: ErrorKind::ReauthRequired,
                    code,
                    ..
                } => {
                    // The refresh token is dead: nothing will work until the
                    // account is re-authorised — flag it, then abort.
                    self.mark_reauth_required().await;
                    return DriverOutcome::Aborted(format!(
                        "{label} failed with ReauthRequired ({code})"
                    ));
                }
                DriverError::Upstream { kind, code, .. } => {
                    return match kind {
                        ErrorKind::AuthExpired
                        | ErrorKind::ReauthRequired
                        | ErrorKind::AppMisconfigured
                        | ErrorKind::RefreshThrottled
                        | ErrorKind::RefreshFailed => {
                            DriverOutcome::Aborted(format!("{label} failed with {kind:?} ({code})"))
                        }
                        ErrorKind::Retryable | ErrorKind::RateLimited | ErrorKind::Permanent => {
                            if *kind == ErrorKind::Permanent || attempt >= cfg.retry_attempts {
                                self.progress.issue(IssueCode::ListingFailed, None, None);
                                DriverOutcome::Failed
                            } else {
                                attempt += 1;
                                if let Err(error) = self.cancel_safe(self.backoff(attempt)).await {
                                    return DriverOutcome::Aborted(error.to_string());
                                }
                                continue;
                            }
                        }
                    };
                }
                DriverError::AdmissionDenied
                | DriverError::Protocol(_)
                | DriverError::Transport(_) => {
                    if attempt >= cfg.retry_attempts {
                        self.progress.issue(IssueCode::ListingFailed, None, None);
                        return DriverOutcome::Failed;
                    }
                    attempt += 1;
                    if let Err(error) = self.cancel_safe(self.backoff(attempt)).await {
                        return DriverOutcome::Aborted(error.to_string());
                    }
                }
            }
        }
    }

    /// One page of `dir_id` (directory listing, pinned ordering).
    pub(crate) async fn list_page(
        &self,
        dir_id: &vane_core::ids::FileId,
        offset: u64,
    ) -> PageResult {
        let _activity = self
            .progress
            .activity(ActivityKind::Listing, None, Some(dir_id.as_str()));
        let driver = Arc::clone(&self.driver);
        let dir = dir_id.clone();
        let size = self.policy.config.page_size;
        self.call_driver(&format!("listing dir {dir_id}"), move |c| {
            let driver = Arc::clone(&driver);
            let dir = dir.clone();
            async move {
                self.stat(|s| s.directory_requests += 1);
                driver.list_dir(&c, &dir, offset, size).await
            }
        })
        .await
        .into()
    }

    /// One page of the flat reverse-chronological listing under `dir_id`
    /// (`INCREMENTAL`). The driver clamps `limit` to its own ceiling (115:
    /// 1150).
    pub(crate) async fn list_flat(
        &self,
        dir_id: &vane_core::ids::FileId,
        offset: u64,
    ) -> DriverOutcome<ListPage> {
        let _activity = self
            .progress
            .activity(ActivityKind::Listing, None, Some(dir_id.as_str()));
        let driver = Arc::clone(&self.driver);
        let dir = dir_id.clone();
        let size = self.policy.config.page_size;
        self.call_driver(&format!("flat listing under {dir_id}"), move |c| {
            let driver = Arc::clone(&driver);
            let dir = dir.clone();
            async move { driver.list_flat_recent(&c, &dir, offset, size).await }
        })
        .await
    }

    /// The ancestor chain of `dir_id` (`path[]`, one request).
    pub(crate) async fn ancestors(
        &self,
        dir_id: &vane_core::ids::FileId,
    ) -> DriverOutcome<Vec<PathNode>> {
        let _activity = self
            .progress
            .activity(ActivityKind::Listing, None, Some(dir_id.as_str()));
        let driver = Arc::clone(&self.driver);
        let dir = dir_id.clone();
        self.call_driver(&format!("ancestor chain of {dir_id}"), move |c| {
            let driver = Arc::clone(&driver);
            let dir = dir.clone();
            async move { driver.dir_ancestors(&c, &dir).await }
        })
        .await
    }

    /// Pause the run: persist `checkpoint` (whatever the mode's cursor is)
    /// and flip the row to `PAUSED_COOLDOWN`; the cooldown column is written
    /// by [`Self::cool_down`] right after.
    pub(crate) async fn pause_with(&self, checkpoint: &serde_json::Value) -> Result<()> {
        sync_runs::commit_page(&self.pool, self.run_id, &[], checkpoint).await?;
        sync_runs::set_status(
            &self.pool,
            self.run_id,
            SyncRunStatus::PausedCooldown,
            Some("HTTP 429: cooldown"),
        )
        .await?;
        self.cool_down().await;
        Ok(())
    }

    async fn backoff(&self, attempt: u32) {
        let _activity = self
            .progress
            .activity(ActivityKind::RetryBackoff, None, None);
        let base = self.policy.config.retry_backoff;
        let mult = 1u64 << attempt.min(6);
        tokio::time::sleep(base.saturating_mul(u32::try_from(mult).unwrap_or(64))).await;
    }

    /// Persist one fetched page together with the checkpoint (same transaction).
    pub(crate) async fn commit_page(
        &self,
        items: &[StagedItem],
        dirs: &[CloudDirRecord],
        checkpoint: &serde_json::Value,
    ) -> Result<()> {
        sync_runs::commit_page(&self.pool, self.run_id, items, checkpoint).await?;
        self.stat(|s| {
            s.pages += 1;
            s.remote_files += items.len() as u64;
            s.dirs += dirs.len() as u64;
        });
        cloud_dirs_upsert(&self.pool, self.task.id(), self.run_seq, dirs).await?;
        Ok(())
    }

    /// Serialize checkpoint publication with its durable page. HTTP has already
    /// finished; another worker must not snapshot progress that is still in SQL.
    async fn commit_bfs_page(
        &self,
        state: &AsyncMutex<BfsState>,
        worker: usize,
        next_offset: Option<u64>,
        queued: Vec<QueueEntry>,
        items: &[StagedItem],
        dirs: &[CloudDirRecord],
    ) -> Result<()> {
        let mut current = state.lock().await;
        let mut next = current.clone();
        next.advance(worker, next_offset, queued);
        self.commit_page(items, dirs, &serde_json::to_value(next.snapshot())?)
            .await?;
        *current = next;
        Ok(())
    }

    /// Bounded BFS over the remote tree (step 2). A `FULL` run starts at the
    /// explicitly selected directory; a `PATH_TRIGGER` run is seeded at its target by
    /// the caller and bounded to `path_trigger_max_dirs`.
    pub(crate) async fn bfs(
        &self,
        checkpoint: Option<crate::bfs::Checkpoint>,
    ) -> Result<ListingResult> {
        // The root itself is part of the directory snapshot: the approval
        // fallback lists a file's parent, and root-level files have "" as parent.
        cloud_dirs_upsert(
            &self.pool,
            self.task.id(),
            self.run_seq,
            &[CloudDirRecord {
                dir_id: self.task.remote_root_id().as_str().to_owned(),
                parent_dir_id: None,
                remote_rel_path: String::new(),
                remote_mtime: None,
            }],
        )
        .await?;
        let workers = usize::from(self.policy.config.max_concurrent_dir_fetches);
        let state = Arc::new(AsyncMutex::new(BfsState::new(
            checkpoint,
            self.task.remote_root_id().as_str(),
            workers,
        )));
        let control = Arc::new(Mutex::new(BfsControl {
            // The seed directory counts towards the path-trigger bound.
            dirs_listed: u32::from(self.mode == SyncRunMode::PathTrigger),
            ..BfsControl::default()
        }));
        let futures =
            (0..workers).map(|w| bfs_worker(self, Arc::clone(&state), Arc::clone(&control), w));
        try_join_all(futures).await?;
        let c = control.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if c.truncated > 0 {
            tracing::warn!(
                task = %self.task.id(),
                run = %self.run_id,
                truncated = c.truncated,
                max = self.policy.config.path_trigger_max_dirs,
                "path trigger hit its directory bound; the rest of the subtree is left to the next scan"
            );
            self.stat(|s| s.truncated_dirs += u64::from(c.truncated));
        }
        if !c.paused && c.abort.is_none() && !state.lock().await.is_exhausted() {
            tracing::warn!("BFS ended with directories still queued");
        }
        let failed_dirs = sync_runs::get(&self.pool, self.run_id)
            .await?
            .ok_or_else(|| SyncError::Inconsistent("sync run vanished during listing".into()))?
            .failed_dirs;
        let failed = u32::try_from(failed_dirs)
            .map_err(|_| SyncError::Inconsistent("negative failed_dirs".into()))?;
        if c.paused {
            // The workers persisted the exact page cursor before stopping;
            // only the status and the cooldown column remain.
            sync_runs::set_status(
                &self.pool,
                self.run_id,
                SyncRunStatus::PausedCooldown,
                Some("HTTP 429: cooldown"),
            )
            .await?;
            self.cool_down().await;
        }
        Ok(ListingResult {
            paused: c.paused,
            abort: c.abort,
            failed,
        })
    }
}

#[derive(Default, Clone)]
struct BfsControl {
    paused: bool,
    abort: Option<String>,
    /// Directories the run has committed to listing (seed included).
    dirs_listed: u32,
    /// Subdirectories dropped because of the path-trigger bound.
    truncated: u32,
}

impl BfsControl {
    /// Apply the path-trigger directory bound to the directories a page
    /// discovered: the ones within the bound are queued, the rest are
    /// counted as truncated. `FULL` runs have no bound.
    fn admit(&mut self, bound: Option<u32>, queued: &mut Vec<QueueEntry>) {
        let Some(cap) = bound else {
            self.dirs_listed += queued.len() as u32;
            return;
        };
        let room = cap.saturating_sub(self.dirs_listed) as usize;
        if queued.len() > room {
            self.truncated += (queued.len() - room) as u32;
            queued.truncate(room);
        }
        self.dirs_listed += queued.len() as u32;
    }
}

/// Classify one listing page into staged files, sub-directories and the
/// checkpoint-friendly queue entries. Pure; used by the worker and tests.
pub(crate) struct PageItems {
    pub items: Vec<StagedItem>,
    pub dirs: Vec<(CloudDirRecord, QueueEntry)>,
    /// Directories beyond `max_depth` (counted as failures: the scan is incomplete).
    pub too_deep: u32,
    /// Video samples below the size threshold.
    pub samples: u32,
}

/// Classify one listing page into staged files, sub-directories and counters.
pub(crate) fn classify_page(
    classifier: &names::Classifier,
    options: &vane_library::sync_options::SyncOptions,
    entry: &QueueEntry,
    page: &ListPage,
    max_depth: u32,
) -> PageItems {
    let mut items = Vec::new();
    let mut dirs = Vec::new();
    let mut too_deep = 0;
    let mut samples = 0;
    for e in &page.entries {
        let rel = if entry.rel_path.is_empty() {
            e.name.clone()
        } else {
            format!("{}/{}", entry.rel_path, e.name)
        };
        if e.is_dir {
            if !options.includes_directory(&rel) {
                continue;
            }
            if entry.depth >= max_depth {
                too_deep += 1;
                continue;
            }
            let record = CloudDirRecord {
                dir_id: e.file_id.as_str().to_owned(),
                parent_dir_id: Some(entry.dir_id.clone()),
                remote_rel_path: rel.clone(),
                remote_mtime: e.mtime,
            };
            let q = QueueEntry {
                dir_id: e.file_id.as_str().to_owned(),
                rel_path: rel,
                depth: entry.depth + 1,
            };
            dirs.push((record, q));
            continue;
        }
        let Some(category) = classifier.category(&e.name) else {
            continue;
        };
        if category == FileCategory::Video && e.size_bytes < options.params().min_video_bytes {
            samples += 1;
            continue;
        }
        if !options.includes_file(&rel, category, e.size_bytes) {
            continue;
        }
        items.push(StagedItem {
            file_id: e.file_id.as_str().to_owned(),
            play_key: e.play_key.as_ref().map(|k| k.as_str().to_owned()),
            file_category: category,
            remote_rel_path: rel,
            size_bytes: e.size_bytes,
            sha1: e.sha1.as_ref().map(|s| s.as_str().to_owned()),
            remote_mtime: e.mtime,
        });
    }
    PageItems {
        items,
        dirs,
        too_deep,
        samples,
    }
}

async fn bfs_worker(
    ctx: &RunCtx<'_>,
    state: Arc<AsyncMutex<BfsState>>,
    control: Arc<Mutex<BfsControl>>,
    worker: usize,
) -> Result<()> {
    let bound =
        (ctx.mode == SyncRunMode::PathTrigger).then_some(ctx.policy.config.path_trigger_max_dirs);
    loop {
        let next = {
            let mut s = state.lock().await;
            s.next(worker)
        };
        let Some((entry, offset)) = next else {
            return Ok(());
        };
        if !ctx.task.sync_options().includes_directory(&entry.rel_path) {
            ctx.commit_bfs_page(&state, worker, None, vec![], &[], &[])
                .await?;
            continue;
        }
        match ctx
            .list_page(&vane_core::ids::FileId::new(&entry.dir_id)?, offset)
            .await
        {
            PageResult::Page(page) => {
                let PageItems {
                    items,
                    dirs,
                    too_deep,
                    samples,
                } = classify_page(
                    &ctx.policy.config.classifier,
                    ctx.task.sync_options(),
                    &entry,
                    &page,
                    ctx.policy.config.max_depth,
                );
                if samples > 0 {
                    ctx.stat(|s| s.samples_skipped += u64::from(samples));
                }
                if too_deep > 0 {
                    sync_runs::add_failed_dirs(ctx.db(), ctx.run_id, too_deep).await?;
                    ctx.progress.issue(
                        IssueCode::DepthLimit,
                        Some(&entry.rel_path),
                        Some(&entry.dir_id),
                    );
                    tracing::warn!(dir = %entry.rel_path, count = too_deep, "directories beyond max_depth skipped; delete phase will be skipped");
                }
                let (records, mut queued): (Vec<_>, Vec<_>) = dirs.into_iter().unzip();
                control
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .admit(bound, &mut queued);
                ctx.commit_bfs_page(&state, worker, page.next_offset, queued, &items, &records)
                    .await?;
            }
            PageResult::Paused => {
                control.lock().unwrap_or_else(|e| e.into_inner()).paused = true;
                state.lock().await.stop();
                return Ok(());
            }
            PageResult::Aborted(reason) => {
                {
                    let mut c = control.lock().unwrap_or_else(|e| e.into_inner());
                    if c.abort.is_none() {
                        c.abort = Some(reason);
                    }
                }
                state.lock().await.stop();
                return Ok(());
            }
            PageResult::Failed => {
                // Record the failure before a later checkpoint can omit this directory.
                sync_runs::add_failed_dirs(ctx.db(), ctx.run_id, 1).await?;
                ctx.progress.issue(
                    IssueCode::ListingFailed,
                    Some(&entry.rel_path),
                    Some(&entry.dir_id),
                );
                state.lock().await.abandon(worker);
                tracing::warn!(dir = %entry.dir_id, rel = %entry.rel_path, "directory listing failed; delete phase will be skipped");
            }
        }
    }
}

async fn cloud_dirs_upsert(
    pool: &PgPool,
    task: TaskId,
    run_seq: u64,
    dirs: &[CloudDirRecord],
) -> Result<()> {
    if dirs.is_empty() {
        return Ok(());
    }
    vane_db::repos::cloud_dirs::upsert_many(pool, task, run_seq, dirs).await?;
    Ok(())
}

/// Names managed rows hold per local directory (`"a/b/"`), used to plan
/// collision-free names for new arrivals.
pub(crate) type Taken = HashMap<String, HashSet<String>>;

/// Registry key of a local directory.
pub(crate) fn dir_key(dir: &[vane_core::path::Component]) -> String {
    let mut s = String::new();
    for c in dir {
        s.push_str(c.as_str());
        s.push('/');
    }
    s
}

/// Where a fresh run starts its listing, decoded from a resumed run's
/// checkpoint (each mode has its own cursor shape).
enum Resume {
    Full(Option<crate::bfs::Checkpoint>),
    Incremental(Option<incremental::OffsetCheckpoint>),
    PathTrigger(Option<crate::bfs::Checkpoint>),
    FileRepair(Option<crate::repair::RepairRequest>),
    Event(Option<crate::events::EventBatch>),
    Broken(String),
}

// Resolved while holding the task lock, before acknowledging a manual trigger.
struct RunSetup {
    task: SyncTask,
    paused: Option<SyncRunRow>,
    watermark: Option<OffsetDateTime>,
    mode: SyncRunMode,
    target: Option<String>,
    driver: Arc<dyn StorageDriver>,
    limits: RateLimits,
    quota_revision: vane_cloud::quota::PolicyRevision,
    repair: Option<crate::repair::RepairRequest>,
    admitted: Option<SyncRunRow>,
    directory_request: Option<vane_library::Request>,
}

/// A manual run admitted under its task lock. Moving it into a background
/// worker keeps the same PostgreSQL session locked through execution.
pub struct ReservedRun {
    _capacity: vane_jobs::capacity::Permit,
    engine: Arc<SyncEngine>,
    setup: RunSetup,
    guard: PgAdvisoryLockGuard,
}

/// Admission of a caller-owned durable path request, independent of its producer.
pub enum PathRequestAdmission {
    Reserved(Box<ReservedRun>),
    Settled(SyncRunId),
}

impl ReservedRun {
    /// Admissions are durable before the API acknowledges them.
    pub fn run_id(&self) -> Option<SyncRunId> {
        self.setup
            .admitted
            .as_ref()
            .or(self.setup.paused.as_ref())
            .map(|r| SyncRunId::from_uuid(r.id))
    }
    /// Actual mode, including a resumed run.
    pub fn mode(&self) -> SyncRunMode {
        self.setup.mode
    }

    /// Whether a paused run takes precedence over the new request.
    pub fn is_resume(&self) -> bool {
        self.setup.paused.is_some()
    }

    /// Execute the admitted run without releasing its lock between tasks.
    pub async fn run(self) -> Result<RunOutcome> {
        let _capacity = self._capacity;
        self.engine.run_with_guard(self.setup, self.guard).await
    }

    /// A producer was stopped after durable admission but before dispatch.
    /// Preserve paused work; settle a new RUNNING row before unlocking.
    pub async fn abandon(self) -> Result<()> {
        if let Some(run) = self.setup.admitted {
            sync_runs::finish(
                &self.engine.pool,
                SyncRunId::from_uuid(run.id),
                SyncRunStatus::AbortedError,
                Some("server stopped before dispatch"),
                &serde_json::json!({}),
                None,
            )
            .await?;
        }
        self.guard.unlock().await?;
        Ok(())
    }
}

impl SyncEngine {
    /// Explicit library scope and policy; the old run mode remains an adapter detail.
    pub async fn try_reserve_library_request(
        self: &Arc<Self>,
        request: &vane_library::Request,
    ) -> Result<PathRequestAdmission> {
        if request.events().is_some() {
            return self.try_reserve_event_request(request).await;
        }
        if request.scan_mode().is_some() {
            return self.try_reserve_scan_request(request).await;
        }
        let target = request.target();
        if request.scope() == vane_library::Scope::Subtree {
            return self
                .try_reserve_path_request(
                    TaskId::from_uuid(target.binding.task_id),
                    SyncRunId::from_uuid(request.id()),
                    &target.relative_path,
                    &FileId::new(&target.directory_id)?,
                )
                .await;
        }
        target
            .validate_scope(request.scope())
            .map_err(|_| SyncError::Inconsistent("invalid directory request".into()))?;
        let task = TaskId::from_uuid(target.binding.task_id);
        let run_id = SyncRunId::from_uuid(request.id());
        let capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let admission = async {
            let existing = sync_runs::get(&self.pool, run_id).await?;
            if let Some(row) = &existing {
                if row.task_id != task.as_uuid()
                    || row.mode()? != SyncRunMode::PathTrigger
                    || row.library_scope()? != vane_library::Scope::Directory
                    || row.scope_path.as_deref() != Some(target.relative_path.as_str())
                    || row.requested_target_id.as_deref() != Some(target.directory_id.as_str())
                    || (row.finished_at.is_none()
                        && row
                            .bfs_checkpoint
                            .as_ref()
                            .and_then(|cp| cp.get("directory_observation"))
                            .and_then(serde_json::Value::as_bool)
                            != Some(true))
                {
                    return Err(SyncError::Inconsistent(
                        "directory run binding mismatch".into(),
                    ));
                }
                if !matches!(
                    row.status()?,
                    SyncRunStatus::Running | SyncRunStatus::PausedCooldown
                ) {
                    return Ok(None);
                }
            }
            if sync_runs::has_other_unsettled(&self.pool, task, run_id).await? {
                return Err(SyncError::TaskBusy(task));
            }
            let mut setup = self
                .prepare_run_for(
                    task,
                    RunOptions {
                        mode: SyncRunMode::PathTrigger,
                        ..RunOptions::default()
                    },
                    Some(&target.relative_path),
                    Some(run_id),
                )
                .await?;
            if let Some(quota) = accounts::quota_state(&self.pool, setup.task.account_id()).await?
                && quota
                    .sync_cooldown_until
                    .is_some_and(|until| until > OffsetDateTime::now_utc())
            {
                return Err(SyncError::CoolingDown(task));
            }
            if let Some(row) = existing {
                setup.paused = Some(row.clone());
                setup.admitted = Some(row);
            } else {
                sync_runs::start_directory_request(&self.pool, request).await?;
                setup.admitted = sync_runs::get(&self.pool, run_id).await?;
            }
            setup.directory_request = Some(request.clone());
            Ok(Some(setup))
        }
        .await;
        match admission {
            Ok(Some(setup)) => Ok(PathRequestAdmission::Reserved(Box::new(ReservedRun {
                _capacity: capacity,
                engine: Arc::clone(self),
                setup,
                guard,
            }))),
            Ok(None) => {
                guard.unlock().await?;
                Ok(PathRequestAdmission::Settled(run_id))
            }
            Err(error) => {
                guard.unlock().await?;
                Err(error)
            }
        }
    }

    /// Manual and cron scans retain their strategy and exact run, including after a crash
    /// between allocation and dispatch. No other paused run may be consumed.
    async fn try_reserve_scan_request(
        self: &Arc<Self>,
        request: &vane_library::Request,
    ) -> Result<PathRequestAdmission> {
        if request.scan_mode().is_none() {
            return Err(SyncError::Inconsistent("scan strategy missing".into()));
        }
        let target = request.target();
        let task = TaskId::from_uuid(target.binding.task_id);
        let run_id = SyncRunId::from_uuid(request.id());
        let mode = vane_db::repos::library_requests::run_mode(request);
        let capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let admission = async {
            let existing = sync_runs::get(&self.pool, run_id).await?;
            if let Some(row) = &existing {
                if row.task_id != task.as_uuid()
                    || row.mode()? != mode
                    || row.library_scope()? != vane_library::Scope::Subtree
                    || row.scope_path.as_deref() != Some(&target.relative_path)
                    || row.requested_target_id.as_deref() != Some(&target.directory_id)
                {
                    return Err(SyncError::Inconsistent("scan run binding mismatch".into()));
                }
                if !matches!(
                    row.status()?,
                    SyncRunStatus::Running | SyncRunStatus::PausedCooldown
                ) {
                    return Ok(None);
                }
            }
            if sync_runs::has_other_unsettled(&self.pool, task, run_id).await? {
                return Err(SyncError::TaskBusy(task));
            }
            let mut setup = self
                .prepare_run_for(
                    task,
                    RunOptions {
                        mode,
                        force: request.manual().is_some_and(|options| options.force),
                        ..RunOptions::default()
                    },
                    (mode == SyncRunMode::Full).then_some(target.relative_path.as_str()),
                    Some(run_id),
                )
                .await?;
            if accounts::quota_state(&self.pool, setup.task.account_id())
                .await?
                .is_some_and(|q| {
                    q.sync_cooldown_until
                        .is_some_and(|until| until > OffsetDateTime::now_utc())
                })
            {
                return Err(SyncError::CoolingDown(task));
            }
            if let Some(row) = existing {
                setup.paused = Some(row.clone());
                setup.admitted = Some(row);
            } else {
                let initial = if mode == SyncRunMode::Incremental {
                    serde_json::json!({"next_offset":0})
                } else {
                    serde_json::to_value(crate::bfs::Checkpoint::locating(
                        QueueEntry {
                            dir_id: target.binding.root_id.clone(),
                            rel_path: String::new(),
                            depth: 0,
                        },
                        usize::from(self.policy().config.max_concurrent_dir_fetches),
                        &target.relative_path,
                    ))?
                };
                sync_runs::start_scan_request(&self.pool, request, &initial).await?;
                setup.admitted = sync_runs::get(&self.pool, run_id).await?;
            }
            Ok(Some(setup))
        }
        .await;
        match admission {
            Ok(Some(setup)) => Ok(PathRequestAdmission::Reserved(Box::new(ReservedRun {
                _capacity: capacity,
                engine: Arc::clone(self),
                setup,
                guard,
            }))),
            Ok(None) => {
                guard.unlock().await?;
                Ok(PathRequestAdmission::Settled(run_id))
            }
            Err(error) => {
                guard.unlock().await?;
                Err(error)
            }
        }
    }

    async fn try_reserve_event_request(
        self: &Arc<Self>,
        request: &vane_library::Request,
    ) -> Result<PathRequestAdmission> {
        let target = request.target();
        let task = TaskId::from_uuid(target.binding.task_id);
        let run_id = SyncRunId::from_uuid(request.id());
        let mode = SyncRunMode::Event;
        let batch = request
            .events()
            .ok_or_else(|| SyncError::Inconsistent("event selection required".into()))?;
        let capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let admission = async {
            let existing = sync_runs::get(&self.pool, run_id).await?;
            if let Some(row) = &existing {
                if row.task_id != task.as_uuid()
                    || row.mode()? != mode
                    || row.library_scope()? != vane_library::Scope::Selection
                    || row.scope_path.as_deref() != Some(&target.relative_path)
                    || row.requested_target_id.as_deref() != Some(&target.directory_id)
                {
                    return Err(SyncError::Inconsistent("event run binding mismatch".into()));
                }
                if !matches!(
                    row.status()?,
                    SyncRunStatus::Running | SyncRunStatus::PausedCooldown
                ) {
                    return Ok(None);
                }
                if row.bfs_checkpoint.as_ref() != Some(&batch.checkpoint()) {
                    return Err(SyncError::Inconsistent(
                        "event selection checkpoint mismatch".into(),
                    ));
                }
            }
            if sync_runs::has_other_unsettled(&self.pool, task, run_id).await? {
                return Err(SyncError::TaskBusy(task));
            }
            let mut setup = self
                .prepare_run_for(
                    task,
                    RunOptions {
                        mode,
                        force: false,
                        ..RunOptions::default()
                    },
                    None,
                    Some(run_id),
                )
                .await?;
            if accounts::quota_state(&self.pool, setup.task.account_id())
                .await?
                .is_some_and(|q| {
                    q.sync_cooldown_until
                        .is_some_and(|until| until > OffsetDateTime::now_utc())
                })
            {
                return Err(SyncError::CoolingDown(task));
            }
            if !setup.driver.capabilities().ancestor_chain {
                return Err(SyncError::Unsupported(
                    "event sync requires ancestor chains".into(),
                ));
            }
            if let Some(row) = existing {
                setup.paused = Some(row.clone());
                setup.admitted = Some(row);
            } else {
                sync_runs::start_event_request(&self.pool, request).await?;
                setup.admitted = sync_runs::get(&self.pool, run_id).await?;
            }
            Ok(Some(setup))
        }
        .await;
        match admission {
            Ok(Some(setup)) => Ok(PathRequestAdmission::Reserved(Box::new(ReservedRun {
                _capacity: capacity,
                engine: Arc::clone(self),
                setup,
                guard,
            }))),
            Ok(None) => {
                guard.unlock().await?;
                Ok(PathRequestAdmission::Settled(run_id))
            }
            Err(error) => {
                guard.unlock().await?;
                Err(error)
            }
        }
    }

    /// Resume or admit this exact request once, retaining its object identity.
    /// Holding the task lock proves that an existing RUNNING row has no owner.
    pub async fn try_reserve_path_request(
        self: &Arc<Self>,
        task: TaskId,
        run_id: SyncRunId,
        relative_path: &str,
        expected_directory_id: &FileId,
    ) -> Result<PathRequestAdmission> {
        validate_relative_path(relative_path)?;
        if expected_directory_id.as_str() == "0" {
            return Err(SyncError::Inconsistent(
                "fixed request cannot target a root".into(),
            ));
        }
        let capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let admission = async {
            let existing = sync_runs::get(&self.pool, run_id).await?;
            if let Some(row) = &existing {
                if row.task_id != task.as_uuid()
                    || row.mode()? != SyncRunMode::PathTrigger
                    || row.scope_path.as_deref() != Some(relative_path)
                    || row.requested_target_id.as_deref() != Some(expected_directory_id.as_str())
                {
                    return Err(SyncError::Inconsistent(
                        "fixed request run binding mismatch".into(),
                    ));
                }
                if !matches!(
                    row.status()?,
                    SyncRunStatus::Running | SyncRunStatus::PausedCooldown
                ) {
                    return Ok(None);
                }
            }
            if sync_runs::has_other_unsettled(&self.pool, task, run_id).await? {
                return Err(SyncError::TaskBusy(task));
            }
            let mut setup = self
                .prepare_run_for(
                    task,
                    RunOptions {
                        mode: SyncRunMode::PathTrigger,
                        ..RunOptions::default()
                    },
                    Some(relative_path),
                    Some(run_id),
                )
                .await?;
            if let Some(quota) = accounts::quota_state(&self.pool, setup.task.account_id()).await?
                && quota
                    .sync_cooldown_until
                    .is_some_and(|until| until > OffsetDateTime::now_utc())
            {
                return Err(SyncError::CoolingDown(task));
            }
            if let Some(existing) = existing {
                setup.paused = Some(existing.clone());
                setup.admitted = Some(existing);
            } else {
                let initial = serde_json::to_value(crate::bfs::Checkpoint::locating(
                    QueueEntry {
                        dir_id: setup.task.remote_root_id().as_str().into(),
                        rel_path: String::new(),
                        depth: 0,
                    },
                    usize::from(self.policy().config.max_concurrent_dir_fetches),
                    relative_path,
                ))?;
                sync_runs::start_path_request(
                    &self.pool,
                    task,
                    run_id,
                    relative_path,
                    expected_directory_id.as_str(),
                    &initial,
                )
                .await?;
                setup.admitted =
                    Some(sync_runs::get(&self.pool, run_id).await?.ok_or_else(|| {
                        SyncError::Inconsistent("fixed path run disappeared".into())
                    })?);
            }
            Ok(Some(setup))
        }
        .await;
        match admission {
            Ok(Some(setup)) => Ok(PathRequestAdmission::Reserved(Box::new(ReservedRun {
                _capacity: capacity,
                engine: Arc::clone(self),
                setup,
                guard,
            }))),
            Ok(None) => {
                guard.unlock().await?;
                Ok(PathRequestAdmission::Settled(run_id))
            }
            Err(error) => {
                guard.unlock().await?;
                Err(error)
            }
        }
    }

    /// Admit one durable event hint; never resume a different request implicitly.
    pub async fn try_reserve_event(
        self: &Arc<Self>,
        task: TaskId,
        request: crate::events::EventRequest,
    ) -> Result<ReservedRun> {
        self.try_reserve_event_batch(task, crate::events::EventBatch::single(request))
            .await
    }

    /// Admit a bounded batch; task locking keeps it separate from all other runs.
    pub async fn try_reserve_event_batch(
        self: &Arc<Self>,
        task: TaskId,
        request: crate::events::EventBatch,
    ) -> Result<ReservedRun> {
        request.validate()?;
        let capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let mut setup = self
            .prepare_run(
                task,
                RunOptions {
                    mode: SyncRunMode::Incremental,
                    ..RunOptions::default()
                },
                None,
            )
            .await?;
        if setup.paused.is_some() {
            return Err(SyncError::TaskBusy(task));
        }
        if !setup.driver.capabilities().ancestor_chain {
            return Err(SyncError::Unsupported(
                "event sync requires ancestor chains".into(),
            ));
        }
        let run = sync_runs::start_with_checkpoint(
            &self.pool,
            task,
            SyncRunMode::Event,
            0,
            0,
            Some(&serde_json::to_value(request)?),
        )
        .await?;
        setup.mode = SyncRunMode::Event;
        setup.admitted = sync_runs::get(&self.pool, run.id).await?;
        Ok(ReservedRun {
            _capacity: capacity,
            engine: Arc::clone(self),
            setup,
            guard,
        })
    }

    /// Admit an explicit selection under the same lock as sync and approvals.
    /// A paused run must finish or be stopped before a new repair is admitted.
    pub async fn try_reserve_repair(
        self: &Arc<Self>,
        task: TaskId,
        request: crate::repair::RepairRequest,
    ) -> Result<ReservedRun> {
        let capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let mut setup = self.prepare_run(task, RunOptions::default(), None).await?;
        if setup.paused.is_some() {
            return Err(SyncError::TaskBusy(task));
        }
        crate::repair::validate_selection(&self.pool, &setup.task, &request).await?;
        if !setup.driver.capabilities().ancestor_chain {
            return Err(SyncError::Unsupported(
                "file repair requires ancestor chains".into(),
            ));
        }
        let account = accounts::get(&self.pool, setup.task.account_id())
            .await?
            .ok_or_else(|| SyncError::RepairSelection("account missing".into()))?;
        if account.status != vane_core::enums::AccountStatus::Active.as_str() {
            return Err(SyncError::RepairSelection("account is not active".into()));
        }
        setup.mode = SyncRunMode::FileRepair;
        // Check the mount before creating a background audit record.
        drop(self.open_root(setup.task.local_root().as_str()).await?);
        let run = sync_runs::start_with_checkpoint(
            &self.pool,
            task,
            SyncRunMode::FileRepair,
            0,
            0,
            Some(&serde_json::to_value(&request)?),
        )
        .await?;
        setup.admitted = sync_runs::get(&self.pool, run.id).await?;
        setup.repair = Some(request);
        Ok(ReservedRun {
            _capacity: capacity,
            engine: Arc::clone(self),
            setup,
            guard,
        })
    }

    /// Run (or resume) one task end to end while holding the task-level
    /// advisory lock (step 1 and step 8). A `PAUSED_COOLDOWN` run of the
    /// task is resumed in its own mode, except FULL requires the explicit
    /// directory entry point and cannot be resumed here.
    pub async fn run_task(&self, task_id: TaskId, opts: RunOptions) -> Result<RunOutcome> {
        self.run_locked_entry(task_id, opts, None).await
    }

    /// Targeted ingestion (architecture.md §6.1, `POST /api/v1/sync/trigger-path`):
    /// locate the directory at `remote_rel_path` (relative to the task's
    /// remote root) and run a bounded BFS over that subtree only. Never
    /// advances `missing_scans`, never deletes. A `PAUSED_COOLDOWN` run of the
    /// task is resumed first (priority rule) and the target left to the next
    /// call, except a paused FULL is refused.
    pub async fn run_path_trigger(
        &self,
        task_id: TaskId,
        remote_rel_path: &str,
        opts: RunOptions,
    ) -> Result<RunOutcome> {
        self.run_locked_entry(
            task_id,
            RunOptions {
                mode: SyncRunMode::PathTrigger,
                ..opts
            },
            Some(remote_rel_path),
        )
        .await
    }

    /// Manual reconciliation of an explicitly selected directory. Empty means the task root.
    pub async fn run_scoped_full(
        &self,
        task: TaskId,
        directory: &str,
        opts: RunOptions,
    ) -> Result<RunOutcome> {
        self.run_locked_entry(
            task,
            RunOptions {
                mode: SyncRunMode::Full,
                ..opts
            },
            Some(directory),
        )
        .await
    }

    /// Admit a background run now or return TaskBusy to its caller.
    pub async fn try_reserve(
        self: &Arc<Self>,
        task: TaskId,
        opts: RunOptions,
        target: Option<&str>,
    ) -> Result<ReservedRun> {
        opts.validate_target(target)?;
        let capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let setup = async {
            let mut setup = self.prepare_run(task, opts, target).await?;
            if setup.paused.is_none() {
                let initial = if setup.mode == SyncRunMode::Incremental {
                    serde_json::json!({"next_offset":0})
                } else {
                    serde_json::to_value(crate::bfs::Checkpoint::locating(
                        QueueEntry {
                            dir_id: setup.task.remote_root_id().as_str().into(),
                            rel_path: String::new(),
                            depth: 0,
                        },
                        usize::from(self.policy().config.max_concurrent_dir_fetches),
                        target
                            .ok_or_else(|| SyncError::Inconsistent("directory required".into()))?,
                    ))?
                };
                let (video, meta) =
                    media_files::baseline_counts_in_scope(&self.pool, task, target).await?;
                let run = sync_runs::start_with_checkpoint(
                    &self.pool,
                    task,
                    setup.mode,
                    u32::try_from(video).unwrap_or(u32::MAX),
                    u32::try_from(meta).unwrap_or(u32::MAX),
                    Some(&initial),
                )
                .await?;
                setup.admitted = sync_runs::get(&self.pool, run.id).await?;
            }
            Ok::<_, SyncError>(setup)
        }
        .await;
        match setup {
            Ok(setup) => Ok(ReservedRun {
                _capacity: capacity,
                engine: Arc::clone(self),
                setup,
                guard,
            }),
            Err(error) => {
                guard.unlock().await?;
                Err(error)
            }
        }
    }

    async fn try_lock_task(&self, task: TaskId) -> Result<PgAdvisoryLockGuard> {
        self.locks
            .try_acquire(LockDomain::SyncTask, task.as_uuid())
            .await?
            .ok_or(SyncError::TaskBusy(task))
    }

    async fn run_locked_entry(
        &self,
        task_id: TaskId,
        opts: RunOptions,
        target: Option<&str>,
    ) -> Result<RunOutcome> {
        opts.validate_target(target)?;
        let _capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = if opts.nowait {
            self.try_lock_task(task_id).await?
        } else {
            crate::lock_task(&self.locks, task_id).await?
        };
        let setup = self.prepare_run(task_id, opts, target).await?;
        self.run_with_guard(setup, guard).await
    }

    async fn run_with_guard(
        &self,
        setup: RunSetup,
        guard: PgAdvisoryLockGuard,
    ) -> Result<RunOutcome> {
        vane_db::repos::recovery::require(&self.pool).await?;
        let task_id = setup.task.id();
        let admitted = setup.admitted.as_ref().map(|r| SyncRunId::from_uuid(r.id));
        let outcome = crate::fsops::with_task_lock(guard, async {
            let outcome = self.run_locked(setup).await;
            if outcome.is_err()
                && let Some(run) = admitted
                && sync_runs::get(&self.pool, run)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|r| r.status == SyncRunStatus::Running.as_str())
            {
                let _ = sync_runs::finish(
                    &self.pool,
                    run,
                    SyncRunStatus::AbortedError,
                    Some("sync could not complete; check account, mount and run issues"),
                    &serde_json::json!({}),
                    None,
                )
                .await;
            }
            outcome
        })
        .await?;
        if outcome.is_terminal()
            && let Some(n) = &self.notifier
        {
            n.schedule(task_id);
        }
        Ok(outcome)
    }

    async fn prepare_run(
        &self,
        task_id: TaskId,
        opts: RunOptions,
        target: Option<&str>,
    ) -> Result<RunSetup> {
        self.prepare_run_for(task_id, opts, target, None).await
    }

    async fn prepare_run_for(
        &self,
        task_id: TaskId,
        opts: RunOptions,
        target: Option<&str>,
        owner: Option<SyncRunId>,
    ) -> Result<RunSetup> {
        vane_db::repos::recovery::require(&self.pool).await?;
        if vane_db::repos::organizer_executions::blocks_task(&self.pool, task_id.as_uuid()).await? {
            return Err(SyncError::TaskBusy(task_id));
        }
        if sync_runs::has_caller_owned_unsettled(&self.pool, task_id, owner).await? {
            return Err(SyncError::TaskBusy(task_id));
        }
        let row = sync_tasks::get_row(&self.pool, task_id)
            .await?
            .ok_or(SyncError::TaskNotFound(task_id))?;
        let watermark = row.incremental_watermark;
        let task = SyncTask::try_from(row)?;
        if task.retired_at().is_some() {
            return Err(SyncError::TaskRetired(task_id));
        }
        if !task.enabled() && !opts.force {
            return Err(SyncError::TaskDisabled(task_id));
        }
        let account = accounts::get(&self.pool, task.account_id())
            .await?
            .ok_or_else(|| {
                SyncError::Credentials(format!("account {} missing", task.account_id()))
            })?;
        let driver_kind: DriverKind = account
            .driver_kind
            .parse()
            .map_err(|e| SyncError::Inconsistent(format!("accounts.driver_kind: {e}")))?;
        let driver = self
            .drivers
            .get(driver_kind)
            .ok_or_else(|| SyncError::NoDriver(driver_kind.to_string()))?;
        let limits: RateLimits =
            serde_json::from_value::<QuotaConfigJson>(account.quota_config.clone())
                .map_err(|e| SyncError::Inconsistent(format!("accounts.quota_config: {e}")))?
                .to_limits()?;
        sync_runs::supersede_extra_paused(&self.pool, task_id).await?;
        let paused = sync_runs::paused_run(&self.pool, task_id).await?;
        let requested = opts.mode;
        if let Some(row) = &paused {
            if row.mode()? == SyncRunMode::Full {
                let saved = row
                    .bfs_checkpoint
                    .as_ref()
                    .and_then(|cp| cp.get("target"))
                    .and_then(|v| v.as_str());
                if requested != SyncRunMode::Full
                    || saved != target
                    || saved.is_none()
                    || row.scope_path.as_deref() != saved
                {
                    return Err(SyncError::TaskBusy(task_id));
                }
            } else if requested == SyncRunMode::Full {
                return Err(SyncError::TaskBusy(task_id));
            }
        }
        let mode = match &paused {
            Some(row) => row.mode()?,
            None => requested,
        };
        let caps = driver.capabilities();
        match mode {
            SyncRunMode::Incremental if !caps.flat_recent_listing || !caps.ancestor_chain => {
                return Err(SyncError::Unsupported(
                    "INCREMENTAL requires flat listing and ancestor chains".into(),
                ));
            }
            SyncRunMode::PathTrigger if !caps.ancestor_chain => {
                return Err(SyncError::Unsupported(
                    "PATH_TRIGGER requires ancestor chains".into(),
                ));
            }
            _ => {}
        }
        Ok(RunSetup {
            task,
            paused,
            mode,
            watermark,
            target: target.map(str::to_owned),
            driver,
            limits,
            quota_revision: account.quota_revision()?,
            repair: None,
            admitted: None,
            directory_request: None,
        })
    }

    async fn run_locked(&self, setup: RunSetup) -> Result<RunOutcome> {
        let RunSetup {
            task,
            paused,
            mode: run_mode,
            watermark,
            target,
            driver,
            limits,
            quota_revision,
            repair,
            admitted,
            directory_request,
        } = setup;
        let task_id = task.id();
        let driver_kind = driver.kind();
        let account_id = task.account_id();
        self.governor
            .configure_versioned(account_id, quota_revision, limits);
        // Capture before the read; an incident during it or an unconfirmed
        // local write cannot be undone by an older database observation.
        let observation = self.governor.observe_cooldowns(account_id);
        let quota = accounts::quota_state(&self.pool, account_id).await?;
        if let Some(q) = &quota {
            self.governor.restore(account_id, &q.window_snapshot);
        }
        self.governor.align_cooldowns(
            observation,
            quota.as_ref().and_then(|q| q.sync_cooldown_until),
            quota.as_ref().and_then(|q| q.playback_cooldown_until),
        );
        self.creds.load(task.account_id()).await?;
        let root = self.open_root(task.local_root().as_str()).await?;
        let resumed = paused.is_some();
        let paused = paused.or(admitted);
        let path_requested_id = paused
            .as_ref()
            .and_then(|r| r.requested_target_id.as_deref())
            .map(FileId::new)
            .transpose()?;
        let requested_scope = paused.as_ref().and_then(|r| r.scope_path.clone());
        let saved_stats: RunStats = paused
            .as_ref()
            .and_then(|r| serde_json::from_value(r.stats.clone()).ok())
            .unwrap_or_default();
        let saved_progress = paused
            .as_ref()
            .and_then(|r| serde_json::from_value(r.progress.clone()).ok())
            .unwrap_or_default();
        let (run_id, run_seq, resume, started_at) = match paused {
            Some(row) => {
                let run_id = SyncRunId::from_uuid(row.id);
                let seq = row.seq();
                let resume = Resume::decode(run_mode, row.bfs_checkpoint);
                sync_runs::set_status(&self.pool, run_id, SyncRunStatus::Running, None).await?;
                (run_id, seq, resume, row.started_at)
            }
            None => {
                let (n_video, n_meta) =
                    media_files::baseline_counts_in_scope(&self.pool, task_id, target.as_deref())
                        .await?;
                let started_at = OffsetDateTime::now_utc();
                let initial = if run_mode == SyncRunMode::Full {
                    Some(serde_json::to_value(crate::bfs::Checkpoint::locating(
                        QueueEntry {
                            dir_id: task.remote_root_id().as_str().into(),
                            rel_path: String::new(),
                            depth: 0,
                        },
                        usize::from(self.policy().config.max_concurrent_dir_fetches),
                        target.as_deref().ok_or_else(|| {
                            SyncError::Inconsistent("FULL requires a directory".into())
                        })?,
                    ))?)
                } else {
                    None
                };
                let nr = sync_runs::start_with_checkpoint(
                    &self.pool,
                    task_id,
                    run_mode,
                    u32::try_from(n_video).unwrap_or(u32::MAX),
                    u32::try_from(n_meta).unwrap_or(u32::MAX),
                    initial.as_ref(),
                )
                .await?;
                let resume = if run_mode == SyncRunMode::FileRepair {
                    Resume::FileRepair(repair)
                } else if run_mode == SyncRunMode::Full {
                    Resume::decode(run_mode, initial)
                } else {
                    Resume::fresh(run_mode)
                };
                (nr.id, nr.run_seq, resume, started_at)
            }
        };
        let policy = self.policy();
        let inc = incremental::State::new(incremental::stop_threshold(
            watermark.or(Some(started_at)),
            policy.config.incremental_safety_margin,
        ));
        let ctx = RunCtx {
            engine: self,
            policy,
            pool: self.pool.clone(),
            task,
            account_id,
            driver_kind,
            driver,
            class: if directory_request.is_some() {
                QuotaClass::Background
            } else {
                run_class(run_mode)
            },
            mode: run_mode,
            // Durable manual requests are upsert-only, even with a recursive
            // FULL listing strategy. Missing reconciliation remains separate.
            partial: run_mode != SyncRunMode::Full || path_requested_id.is_some(),
            run_id,
            run_seq,
            resumed,
            started_at,
            root,
            stats: Mutex::new(saved_stats),
            progress: Tracker::restore(saved_progress),
            downloads_halted: AtomicBool::new(false),
            materialize_state: Mutex::new(MaterializeState::default()),
            inc,
            path_target: if path_requested_id.is_some() {
                requested_scope
            } else {
                match &resume {
                    Resume::Full(Some(cp)) | Resume::PathTrigger(Some(cp)) => cp.target.clone(),
                    _ => target,
                }
            },
            path_requested_id,
            directory_request,
            repair: match &resume {
                Resume::FileRepair(request) => request.clone(),
                _ => None,
            },
        };
        let started = std::time::Instant::now();
        // The observer lives inside the run future: dropping/aborting the run
        // cannot leave a detached writer racing its resumed replacement.
        let execution = {
            let work = ctx.execute(resume);
            tokio::pin!(work);
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    result = &mut work => break result,
                    _ = tick.tick() => ctx.persist_progress().await,
                }
            }
        };
        let outcome = match execution {
            Err(SyncError::Cancelled) => {
                let stats = serde_json::to_value(ctx.stats_snapshot())?;
                sync_runs::merge_stats(&self.pool, run_id, &stats).await?;
                sync_runs::finish_cancelled(&self.pool, run_id).await?;
                Ok(RunOutcome::Cancelled(
                    ctx.report(SyncRunStatus::Cancelled, Some("stopped by operator".into()))
                        .await,
                ))
            }
            Err(error) => {
                // Best effort terminalization; no raw driver/filesystem error
                // is copied into the admin response.
                if ctx
                    .finish(
                        SyncRunStatus::AbortedError,
                        Some("sync operation failed; inspect run issues and server logs"),
                        None,
                    )
                    .await
                    .is_ok()
                {
                    ctx.progress.stage(Stage::Finished);
                }
                Err(error)
            }
            result => result,
        };
        match &outcome {
            Ok(RunOutcome::PausedCooldown(_)) => ctx.progress.stage(Stage::Paused),
            Ok(_) => ctx.progress.stage(Stage::Finished),
            Err(_) => {}
        }
        ctx.persist_progress().await;
        let status = outcome
            .as_ref()
            .map_or("ERROR", |out| out.report().status.as_str());
        vane_core::metrics::sync_duration(
            started.elapsed().as_secs_f64(),
            run_mode.as_str(),
            status,
        );
        if let Ok(outcome) = &outcome {
            let r = outcome.report();
            tracing::info!(task = %task_id, run = %run_id, seq = run_seq, mode = %run_mode, status = %r.status, "sync run finished");
        }
        outcome
    }
}

impl Resume {
    fn fresh(mode: SyncRunMode) -> Self {
        match mode {
            SyncRunMode::Full => Self::Full(None),
            SyncRunMode::Incremental => Self::Incremental(None),
            SyncRunMode::PathTrigger => Self::PathTrigger(None),
            SyncRunMode::FileRepair => Self::FileRepair(None),
            SyncRunMode::Event => Self::Event(None),
        }
    }

    fn decode(mode: SyncRunMode, value: Option<serde_json::Value>) -> Self {
        let Some(value) = value else {
            return if matches!(
                mode,
                SyncRunMode::Full
                    | SyncRunMode::PathTrigger
                    | SyncRunMode::FileRepair
                    | SyncRunMode::Event
            ) {
                Self::Broken("targeted checkpoint without its selection".into())
            } else {
                Self::fresh(mode)
            };
        };
        let decoded = match mode {
            SyncRunMode::Event => crate::events::EventBatch::decode(value).map(|request| {
                if request.validate().is_ok() {
                    Self::Event(Some(request))
                } else {
                    Self::Broken("invalid event checkpoint".into())
                }
            }),
            SyncRunMode::Full => {
                serde_json::from_value::<crate::bfs::Checkpoint>(value).map(|cp| {
                    if cp
                        .target
                        .as_deref()
                        .is_some_and(|p| p.is_empty() || validate_relative_path(p).is_ok())
                    {
                        Self::Full(Some(cp))
                    } else {
                        Self::Broken("FULL checkpoint requires an explicit directory".into())
                    }
                })
            }
            SyncRunMode::Incremental => {
                serde_json::from_value(value).map(|cp| Self::Incremental(Some(cp)))
            }
            SyncRunMode::PathTrigger => serde_json::from_value::<crate::bfs::Checkpoint>(value)
                .map(|cp| {
                    if cp
                        .target
                        .as_deref()
                        .is_some_and(|p| validate_relative_path(p).is_ok())
                    {
                        Self::PathTrigger(Some(cp))
                    } else {
                        Self::Broken("PATH_TRIGGER checkpoint without a valid target path".into())
                    }
                }),
            SyncRunMode::FileRepair => {
                serde_json::from_value::<crate::repair::RepairRequest>(value).map(|request| {
                    if request.validate().is_ok() {
                        Self::FileRepair(Some(request))
                    } else {
                        Self::Broken("invalid file repair selection".into())
                    }
                })
            }
        };
        decoded.unwrap_or_else(|_| Self::Broken(format!("invalid {mode} checkpoint")))
    }
}

impl RunCtx<'_> {
    async fn persist_progress(&self) {
        let (Ok(stats), Ok(progress)) = (
            serde_json::to_value(self.stats_snapshot()),
            serde_json::to_value(self.progress.snapshot()),
        ) else {
            return;
        };
        // Observation failures must never interrupt an in-flight file intent.
        if !matches!(
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                sync_runs::save_progress(&self.pool, self.run_id, &stats, &progress)
            )
            .await,
            Ok(Ok(()))
        ) {
            tracing::warn!(run = %self.run_id, "sync progress snapshot could not be saved");
        }
    }

    async fn report(&self, status: SyncRunStatus, error: Option<String>) -> RunReport {
        RunReport {
            run_id: self.run_id,
            run_seq: self.run_seq,
            resumed: self.resumed,
            status,
            stats: self.stats_snapshot(),
            error,
        }
    }

    async fn finish(
        &self,
        status: SyncRunStatus,
        error: Option<&str>,
        watermark: Option<OffsetDateTime>,
    ) -> Result<SyncRunStatus> {
        let stats = serde_json::to_value(self.stats_snapshot())?;
        Ok(sync_runs::finish(&self.pool, self.run_id, status, error, &stats, watermark).await?)
    }

    async fn abort(&self, reason: String) -> Result<RunOutcome> {
        let status = self
            .finish(SyncRunStatus::AbortedError, Some(&reason), None)
            .await?;
        Ok(if status == SyncRunStatus::Cancelled {
            RunOutcome::Cancelled(
                self.report(status, Some("stopped by operator".into()))
                    .await,
            )
        } else {
            RunOutcome::Aborted(self.report(status, Some(reason)).await)
        })
    }

    /// Checked between complete file operations, never halfway through an intent.
    pub(crate) async fn check_cancelled(&self) -> Result<()> {
        if sync_runs::cancel_requested(&self.pool, self.run_id).await? {
            return Err(SyncError::Cancelled);
        }
        Ok(())
    }

    async fn wait_for_cancel(&self) -> Result<()> {
        loop {
            self.check_cancelled().await?;
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }

    async fn cancel_safe<T>(&self, future: impl Future<Output = T>) -> Result<T> {
        tokio::select! {
            result = future => Ok(result),
            stopped = self.wait_for_cancel() => { stopped?; Err(SyncError::Cancelled) },
        }
    }

    async fn list(&self, resume: Resume) -> Result<ListingResult> {
        if self.directory_request.is_some() {
            return crate::directory::list(self).await;
        }
        Ok(match resume {
            Resume::Broken(reason) => ListingResult::aborted(reason),
            Resume::Full(cp) => path_trigger::run(self, cp).await?,
            Resume::PathTrigger(cp) => match path_trigger::run(self, cp).await {
                Ok(listing) => listing,
                Err(SyncError::PathNotFound(path)) => ListingResult::aborted(format!(
                    "path trigger target {path:?} was not found under the task root"
                )),
                Err(e) => return Err(e),
            },
            Resume::Incremental(cp) => incremental::run(self, cp).await?,
            Resume::FileRepair(Some(request)) => crate::repair::list(self, &request).await?,
            Resume::FileRepair(None) => ListingResult::aborted("missing file repair selection"),
            Resume::Event(Some(request)) => crate::events::list(self, &request).await?,
            Resume::Event(None) => ListingResult::aborted("missing event selection"),
        })
    }

    async fn execute(&self, resume: Resume) -> Result<RunOutcome> {
        self.check_cancelled().await?;
        // Step 2: decode the saved cursor for this run's actual mode.
        // Only read-only listing requests and quota waits are cancellable.
        // Token rotation and page transactions must settle before stopping.
        let listing = self.list(resume).await?;
        self.check_cancelled().await?;
        self.stat(|s| s.failed_dirs = u64::from(listing.failed));
        if listing.paused {
            let stats = serde_json::to_value(self.stats_snapshot())?;
            sync_runs::merge_stats(&self.pool, self.run_id, &stats).await?;
            return Ok(RunOutcome::PausedCooldown(
                self.report(
                    SyncRunStatus::PausedCooldown,
                    Some(if self.directory_request.is_some() {
                        "directory observation paused; inspect observation and quota state"
                            .to_owned()
                    } else {
                        "HTTP 429".to_owned()
                    }),
                )
                .await,
            ));
        }
        if let Some(reason) = listing.abort {
            // Auth / app errors never reach the diff or delete phase.
            return self.abort(reason).await;
        }
        if listing.failed > 0 {
            let reason = format!(
                "{} listing{} failed after retries; diff and delete phases skipped",
                listing.failed,
                if listing.failed == 1 { "" } else { "s" }
            );
            return self.abort(reason).await;
        }
        // Only FULL completely lists its explicit scope. A partial run cannot prune.
        if self.mode == SyncRunMode::Full && !self.partial {
            vane_db::repos::cloud_dirs::prune_scope(
                &self.pool,
                self.task.id(),
                self.run_seq,
                self.path_target
                    .as_deref()
                    .ok_or_else(|| SyncError::Inconsistent("FULL scope missing".into()))?,
            )
            .await?;
        }

        // Steps 3–5: converge leftover intents (FULL only), diff, move,
        // create/update.
        self.progress.stage(Stage::Reconciling);
        let materialization = crate::materialize::run(self).await?;
        self.check_cancelled().await?;
        let watermark_eligible = match materialization {
            crate::materialize::MaterializeOutcome::Completed { watermark_eligible } => {
                watermark_eligible
            }
            crate::materialize::MaterializeOutcome::Paused => {
                let stats = serde_json::to_value(self.stats_snapshot())?;
                sync_runs::merge_stats(&self.pool, self.run_id, &stats).await?;
                sync_runs::set_status(
                    &self.pool,
                    self.run_id,
                    SyncRunStatus::PausedCooldown,
                    Some("HTTP 429: metadata download cooldown"),
                )
                .await?;
                return Ok(RunOutcome::PausedCooldown(
                    self.report(
                        SyncRunStatus::PausedCooldown,
                        Some("HTTP 429: metadata download cooldown".to_owned()),
                    )
                    .await,
                ));
            }
            crate::materialize::MaterializeOutcome::Aborted(reason) => {
                return self.abort(reason).await;
            }
        };
        // Steps 6–7: missing counters, delete budget, unlink or freeze —
        // FULL only. The delete module refuses partial runs on its own.
        let frozen = if (self.mode == SyncRunMode::Full && !self.partial)
            || self
                .directory_request
                .as_ref()
                .is_some_and(|r| r.actions() == vane_library::Actions::Reconcile)
        {
            self.progress.stage(Stage::Deleting);
            crate::deletes::run(self).await?
        } else {
            false
        };

        self.check_cancelled().await?;
        self.progress.stage(Stage::Finalizing);
        // Step 8: finalize. The watermark is read before the staging rows go.
        let watermark = match self.mode {
            // A selected subtree says nothing about the global time watermark.
            SyncRunMode::Full => None,
            // The newest timestamp the run listed; a partial view of one
            // subtree says nothing about the rest of the tree.
            SyncRunMode::Incremental => {
                if !watermark_eligible {
                    None
                } else {
                    Some(
                        sync_runs::max_staged_mtime(&self.pool, self.run_id)
                            .await?
                            .unwrap_or(self.started_at)
                            .max(self.started_at),
                    )
                }
            }
            SyncRunMode::PathTrigger | SyncRunMode::FileRepair | SyncRunMode::Event => None,
        };
        let status = if frozen {
            SyncRunStatus::DeleteFrozen
        } else {
            SyncRunStatus::Completed
        };
        let status = self.finish(status, None, watermark).await?;
        Ok(if status == SyncRunStatus::Cancelled {
            RunOutcome::Cancelled(
                self.report(status, Some("stopped by operator".into()))
                    .await,
            )
        } else if frozen {
            RunOutcome::DeleteFrozen(self.report(status, None).await)
        } else {
            RunOutcome::Completed(self.report(status, None).await)
        })
    }
}

/// Quota class of a run's listings by its mode (architecture.md §5.3).
fn run_class(mode: SyncRunMode) -> QuotaClass {
    match mode {
        SyncRunMode::Full => QuotaClass::Background,
        SyncRunMode::Incremental
        | SyncRunMode::PathTrigger
        | SyncRunMode::FileRepair
        | SyncRunMode::Event => QuotaClass::Incremental,
    }
}
