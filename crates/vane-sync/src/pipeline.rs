//! One synchronisation run: the eight-step pipeline (architecture.md §6.2)
//! around a bounded, checkpointed BFS.
//!
//! ```text
//! 1 lock + start/resume run   2 BFS (page-level checkpoints, list_qps)
//! 3 converge intents + diff   4 moves   5 creates / content updates
//! 6 missing counters          7 delete budget → unlink or freeze
//! 8 finalize + notify         (lock released by the caller)
//! ```
//! Hard rules: no HTTP inside an open transaction; a `429` pauses with the
//! checkpoint kept; any auth/rate-limit abort or `failed_dirs > 0` skips the
//! diff and delete phases entirely.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

use futures_util::future::try_join_all;
use serde::Serialize;
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::sync::Mutex as AsyncMutex;
use vane_core::{
    credentials::Credentials,
    entity::{RateLimits, SyncTask},
    enums::{DriverKind, FileCategory, QuotaClass, SyncRunMode, SyncRunStatus},
    ids::{AccountId, SyncRunId, TaskId},
};
use vane_db::{
    LockDomain, PgAdvisoryLockGuard,
    json::QuotaConfigJson,
    repos::{accounts, media_files, sync_runs, sync_tasks},
    rows::{CloudDirRecord, StagedItem},
};
use vane_drivers::{DriverError, ErrorKind, ListPage, StorageDriver};

use crate::{
    AcquireError, Channel, Domain, RootDir, SyncEngine, SyncError,
    bfs::{BfsState, QueueEntry},
    error::Result,
    names,
};

/// Caller-controlled switches for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunOptions {
    /// Run even when the task is `enabled = FALSE` (manual trigger).
    pub force: bool,
    /// Fail fast with [`SyncError::TaskBusy`] instead of waiting for the
    /// task lock (manual triggers from the Admin API).
    pub nowait: bool,
}

/// Counters written to `sync_runs.stats`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RunStats {
    /// Remote directories listed successfully.
    pub dirs: u64,
    /// Pages fetched.
    pub pages: u64,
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
    /// Files frozen into `pending_deletes`.
    pub frozen: u64,
    /// Empty directories removed after deletions.
    pub empty_dirs_removed: u64,
    /// Stale `.vane.tmp.*` leftovers swept.
    pub temp_files_swept: u64,
    /// Per-file filesystem failures (logged, run continues).
    pub fs_errors: u64,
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
}

impl RunOutcome {
    /// The report regardless of the variant.
    #[must_use]
    pub fn report(&self) -> &RunReport {
        match self {
            Self::Completed(r)
            | Self::PausedCooldown(r)
            | Self::Aborted(r)
            | Self::DeleteFrozen(r) => r,
        }
    }

    /// Whether the run ended in a terminal state.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::PausedCooldown(_))
    }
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

/// Outcome of the BFS phase.
struct BfsResult {
    paused: bool,
    abort: Option<String>,
    failed_dirs: u32,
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
    pub run_id: SyncRunId,
    pub run_seq: u64,
    pub resumed: bool,
    pub root: RootDir,
    pub stats: Mutex<RunStats>,
    creds: RwLock<Credentials>,
    /// Set when a download hit 429 / reauth: skip further downloads this run.
    downloads_halted: AtomicBool,
}

impl RunCtx<'_> {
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

    /// Current credentials.
    pub(crate) fn creds(&self) -> Credentials {
        self.creds.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Replace `rejected` after `AuthExpired`: the token was kicked or simply
    /// expired mid-run. Callers bound this to one attempt per failed request
    /// and replay once; there is no per-run budget, so a scan that outlives
    /// several access tokens refreshes as often as needed.
    pub(crate) async fn refresh_creds(&self, rejected: &Credentials) -> bool {
        match self
            .engine
            .creds
            .refresh_rejected(self.account_id, rejected)
            .await
        {
            Ok(c) => {
                *self.creds.write().unwrap_or_else(|e| e.into_inner()) = c;
                true
            }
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

    /// Whether downloads were halted by a 429 / reauth during this run.
    pub(crate) fn downloads_halted(&self) -> bool {
        self.downloads_halted.load(Ordering::SeqCst)
    }

    pub(crate) fn halt_downloads(&self) {
        self.downloads_halted.store(true, Ordering::SeqCst);
    }

    /// Acquire a listing slot through the governor (P2 for a full scan, P1
    /// for an incremental run). P2 waits while P0 is active; an open
    /// `SyncBreaker` fails fast so the run pauses instead of hammering.
    pub(crate) async fn acquire_list(&self) -> std::result::Result<(), AcquireError> {
        self.engine
            .governor
            .acquire(self.account_id, Channel::List, self.class)
            .await
    }

    /// Acquire a download-link slot for a metadata fetch (P1).
    pub(crate) async fn acquire_downurl(&self) -> std::result::Result<(), AcquireError> {
        self.engine
            .governor
            .acquire(self.account_id, Channel::Downurl, QuotaClass::Incremental)
            .await
    }

    /// A listing or metadata link succeeded: feed the `SyncBreaker`'s
    /// half-open probe and AIMD recovery.
    pub(crate) fn sync_succeeded(&self) {
        self.engine
            .governor
            .on_success(self.account_id, Domain::Sync);
    }

    /// A sync-channel `429`: open the `SyncBreaker` for the account's
    /// `sync_cooldown_secs` (playback is untouched — §5.3 isolation) and
    /// persist the same deadline as `sync_cooldown_until` so the scheduler
    /// holds off for exactly as long as the breaker does.
    pub(crate) async fn cool_down(&self) {
        self.engine
            .governor
            .on_rate_limited(self.account_id, Domain::Sync);
        let cooldown = self
            .engine
            .governor
            .retry_after(self.account_id, Domain::Sync)
            .and_then(|d| time::Duration::try_from(d).ok())
            .unwrap_or_else(|| {
                time::Duration::try_from(self.policy.config.cooldown)
                    .unwrap_or(time::Duration::seconds(1800))
            });
        let until = OffsetDateTime::now_utc() + cooldown;
        if let Err(e) = accounts::set_sync_cooldown(&self.pool, self.account_id, Some(until)).await
        {
            tracing::error!(error = %e, "writing sync cooldown failed");
        }
    }

    /// One page of `dir_id` with timeout, bounded retries and a single
    /// credential refresh + replay on `AuthExpired`.
    async fn list_page(&self, dir_id: &vane_core::ids::FileId, offset: u64) -> PageResult {
        let cfg = &self.policy.config;
        let mut attempt: u32 = 0;
        let mut refreshed = false;
        loop {
            if self.acquire_list().await.is_err() {
                // SyncBreaker open: pause with the checkpoint intact; the
                // scheduler resumes once the cooldown has passed.
                return PageResult::Paused;
            }
            let creds = self.creds();
            let page = tokio::time::timeout(
                cfg.page_timeout,
                self.driver.list_dir(&creds, dir_id, offset, cfg.page_size),
            )
            .await;
            let err = match page {
                Ok(Ok(page)) => {
                    self.sync_succeeded();
                    return PageResult::Page(page);
                }
                Ok(Err(e)) => e,
                Err(_) => DriverError::Transport("page timeout".into()),
            };
            match &err {
                DriverError::Upstream {
                    kind: ErrorKind::RateLimited,
                    ..
                } => return PageResult::Paused,
                DriverError::Upstream {
                    kind: ErrorKind::AuthExpired,
                    ..
                } if !refreshed => {
                    // Exactly one refresh and one replay per page fetch.
                    refreshed = true;
                    if self.refresh_creds(&creds).await {
                        continue;
                    }
                    return PageResult::Aborted(format!(
                        "listing dir {dir_id}: access token refused and could not be refreshed ({err})"
                    ));
                }
                DriverError::Upstream {
                    kind: ErrorKind::ReauthRequired,
                    code,
                    message,
                } => {
                    // The refresh token is dead: nothing will work until the
                    // account is re-authorised — flag it, then abort.
                    self.mark_reauth_required().await;
                    return PageResult::Aborted(format!(
                        "listing dir {dir_id} failed with ReauthRequired ({code}): {message}"
                    ));
                }
                DriverError::Upstream {
                    kind,
                    code,
                    message,
                } => {
                    return match kind {
                        ErrorKind::AuthExpired
                        | ErrorKind::ReauthRequired
                        | ErrorKind::AppMisconfigured
                        | ErrorKind::RefreshThrottled
                        | ErrorKind::RefreshFailed => PageResult::Aborted(format!(
                            "listing dir {dir_id} failed with {kind:?} ({code}): {message}"
                        )),
                        ErrorKind::Retryable | ErrorKind::RateLimited | ErrorKind::Permanent => {
                            if *kind == ErrorKind::Permanent || attempt >= cfg.retry_attempts {
                                PageResult::Failed
                            } else {
                                attempt += 1;
                                self.backoff(attempt).await;
                                continue;
                            }
                        }
                    };
                }
                DriverError::Protocol(_) | DriverError::Transport(_) => {
                    if attempt >= cfg.retry_attempts {
                        return PageResult::Failed;
                    }
                    attempt += 1;
                    self.backoff(attempt).await;
                }
            }
        }
    }

    async fn backoff(&self, attempt: u32) {
        let base = self.policy.config.retry_backoff;
        let mult = 1u64 << attempt.min(6);
        tokio::time::sleep(base.saturating_mul(u32::try_from(mult).unwrap_or(64))).await;
    }

    /// Persist one fetched page together with the checkpoint (same transaction).
    async fn commit_page(
        &self,
        items: &[StagedItem],
        dirs: &[CloudDirRecord],
        checkpoint: &crate::bfs::Checkpoint,
    ) -> Result<()> {
        sync_runs::commit_page(
            &self.pool,
            self.run_id,
            items,
            &serde_json::to_value(checkpoint)?,
        )
        .await?;
        self.stat(|s| {
            s.pages += 1;
            s.remote_files += items.len() as u64;
            s.dirs += dirs.len() as u64;
        });
        cloud_dirs_upsert(&self.pool, self.task.id(), self.run_seq, dirs).await?;
        Ok(())
    }

    /// Bounded BFS over the remote tree (step 2).
    async fn bfs(&self, checkpoint: Option<crate::bfs::Checkpoint>) -> Result<BfsResult> {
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
        let control = Arc::new(Mutex::new(BfsControl::default()));
        let futures =
            (0..workers).map(|w| bfs_worker(self, Arc::clone(&state), Arc::clone(&control), w));
        try_join_all(futures).await?;
        let c = control.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !c.paused && c.abort.is_none() && !state.lock().await.is_exhausted() {
            tracing::warn!("BFS ended with directories still queued");
        }
        if c.failed_dirs > 0 {
            sync_runs::add_failed_dirs(&self.pool, self.run_id, c.failed_dirs).await?;
        }
        if c.paused {
            sync_runs::set_status(
                &self.pool,
                self.run_id,
                SyncRunStatus::PausedCooldown,
                Some("HTTP 429: cooldown"),
            )
            .await?;
            self.cool_down().await;
        }
        Ok(BfsResult {
            paused: c.paused,
            abort: c.abort,
            failed_dirs: c.failed_dirs,
        })
    }
}

#[derive(Default, Clone)]
struct BfsControl {
    paused: bool,
    abort: Option<String>,
    failed_dirs: u32,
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
        if category == FileCategory::Video && e.size_bytes < names::VIDEO_SAMPLE_MAX_BYTES {
            samples += 1;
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
    loop {
        let next = {
            let mut s = state.lock().await;
            s.next(worker)
        };
        let Some((entry, offset)) = next else {
            return Ok(());
        };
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
                    &entry,
                    &page,
                    ctx.policy.config.max_depth,
                );
                if samples > 0 {
                    ctx.stat(|s| s.samples_skipped += u64::from(samples));
                }
                if too_deep > 0 {
                    control
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .failed_dirs += too_deep;
                    tracing::warn!(dir = %entry.rel_path, count = too_deep, "directories beyond max_depth skipped; delete phase will be skipped");
                }
                let (records, queued): (Vec<_>, Vec<_>) = dirs.into_iter().unzip();
                let next_offset = page.next_offset;
                let checkpoint = {
                    let mut s = state.lock().await;
                    s.advance(worker, next_offset, queued);
                    s.snapshot()
                };
                ctx.commit_page(&items, &records, &checkpoint).await?;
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
                control
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .failed_dirs += 1;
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

impl SyncEngine {
    /// Run (or resume) one task end to end while holding the task-level
    /// advisory lock (step 1 and step 8).
    pub async fn run_task(&self, task_id: TaskId, opts: RunOptions) -> Result<RunOutcome> {
        let guard = if opts.nowait {
            PgAdvisoryLockGuard::try_acquire(&self.pool, LockDomain::SyncTask, task_id.as_uuid())
                .await?
                .ok_or(SyncError::TaskBusy(task_id))?
        } else {
            crate::lock_task(&self.pool, task_id).await?
        };
        let outcome = self.run_locked(task_id, opts).await;
        // Step 8: explicit release. On error the guard's Drop detaches the
        // session, so the lock is never leaked either way.
        if let Err(e) = guard.unlock().await {
            tracing::error!(error = %e, "advisory unlock failed; session detached");
        }
        let outcome = outcome?;
        if outcome.is_terminal()
            && let Some(n) = &self.notifier
        {
            n.schedule(task_id);
        }
        Ok(outcome)
    }

    async fn run_locked(&self, task_id: TaskId, opts: RunOptions) -> Result<RunOutcome> {
        let task = sync_tasks::get(&self.pool, task_id)
            .await?
            .ok_or(SyncError::TaskNotFound(task_id))?;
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
        let account_id = task.account_id();
        self.governor.configure(account_id, limits);
        // The persisted cooldown columns are authoritative for the breakers
        // (restart, another process, or an administrator clearing one); the
        // last snapshot brings back the AIMD rates.
        if let Some(q) = accounts::quota_state(&self.pool, account_id).await? {
            self.governor.align_cooldowns(
                account_id,
                q.sync_cooldown_until,
                q.playback_cooldown_until,
            );
            self.governor.restore(account_id, &q.window_snapshot);
        }
        let creds = self.creds.load(task.account_id()).await?;
        let root = RootDir::open(task.local_root().as_str()).map_err(|e| {
            SyncError::LocalRootUnavailable(task.local_root().as_str().to_owned(), e)
        })?;

        // One resumable run per task, then resume it instead of starting another.
        sync_runs::supersede_extra_paused(&self.pool, task_id).await?;
        let paused = sync_runs::paused_run(&self.pool, task_id).await?;
        let (run_id, run_seq, checkpoint, resumed, run_mode) = match paused {
            Some(r) => {
                let vane_db::rows::SyncRunRow {
                    id: run_uuid,
                    run_seq: seq,
                    bfs_checkpoint,
                    mode,
                    ..
                } = r;
                let run_mode = mode
                    .parse()
                    .map_err(|e| SyncError::Inconsistent(format!("sync_runs.mode: {e}")))?;
                sync_runs::set_status(
                    &self.pool,
                    SyncRunId::from_uuid(run_uuid),
                    SyncRunStatus::Running,
                    None,
                )
                .await?;
                let checkpoint = match bfs_checkpoint {
                    Some(v) => match serde_json::from_value::<crate::bfs::Checkpoint>(v) {
                        Ok(cp) => Some(cp),
                        Err(e) => {
                            tracing::warn!(run = %run_uuid, error = %e, "unreadable checkpoint; restarting the scan from the root (staging is idempotent)");
                            None
                        }
                    },
                    None => None,
                };
                (
                    SyncRunId::from_uuid(run_uuid),
                    u64::try_from(seq).unwrap_or(0),
                    checkpoint,
                    true,
                    run_mode,
                )
            }
            None => {
                let (n_video, n_meta) = media_files::baseline_counts(&self.pool, task_id).await?;
                let nr = sync_runs::start(
                    &self.pool,
                    task_id,
                    SyncRunMode::Full,
                    u32::try_from(n_video).unwrap_or(u32::MAX),
                    u32::try_from(n_meta).unwrap_or(u32::MAX),
                )
                .await?;
                (nr.id, nr.run_seq, None, false, SyncRunMode::Full)
            }
        };
        let ctx = RunCtx {
            engine: self,
            policy: self.policy(),
            pool: self.pool.clone(),
            task,
            account_id,
            driver_kind,
            driver,
            class: run_class(run_mode),
            run_id,
            run_seq,
            resumed,
            root,
            stats: Mutex::new(RunStats::default()),
            creds: RwLock::new(creds),
            downloads_halted: AtomicBool::new(false),
        };
        let outcome = ctx.execute(checkpoint).await;
        if let Ok(outcome) = &outcome {
            let r = outcome.report();
            tracing::info!(task = %task_id, run = %run_id, seq = run_seq, status = %r.status, "sync run finished");
        }
        outcome
    }
}

impl RunCtx<'_> {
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

    async fn finish(&self, status: SyncRunStatus, error: Option<&str>) -> Result<()> {
        let stats = serde_json::to_value(self.stats_snapshot())?;
        sync_runs::merge_stats(&self.pool, self.run_id, &stats).await?;
        sync_runs::set_status(&self.pool, self.run_id, status, error).await?;
        sync_runs::clear_staged(&self.pool, self.run_id).await?;
        sync_runs::clear_checkpoint(&self.pool, self.run_id).await?;
        Ok(())
    }

    async fn execute(&self, checkpoint: Option<crate::bfs::Checkpoint>) -> Result<RunOutcome> {
        // Step 2: bounded BFS with page-level checkpoints.
        let bfs = self.bfs(checkpoint).await?;
        if bfs.paused {
            let stats = serde_json::to_value(self.stats_snapshot())?;
            sync_runs::merge_stats(&self.pool, self.run_id, &stats).await?;
            return Ok(RunOutcome::PausedCooldown(
                self.report(SyncRunStatus::PausedCooldown, Some("HTTP 429".to_owned()))
                    .await,
            ));
        }
        if let Some(reason) = bfs.abort {
            // Auth / app errors never reach the delete phase.
            self.finish(SyncRunStatus::AbortedError, Some(&reason))
                .await?;
            return Ok(RunOutcome::Aborted(
                self.report(SyncRunStatus::AbortedError, Some(reason)).await,
            ));
        }
        self.stat(|s| s.failed_dirs = u64::from(bfs.failed_dirs));
        if bfs.failed_dirs > 0 {
            let reason = format!(
                "{} director{} failed to list; diff and delete phases skipped",
                bfs.failed_dirs,
                if bfs.failed_dirs == 1 { "y" } else { "ies" }
            );
            self.finish(SyncRunStatus::AbortedError, Some(&reason))
                .await?;
            return Ok(RunOutcome::Aborted(
                self.report(SyncRunStatus::AbortedError, Some(reason)).await,
            ));
        }
        vane_db::repos::cloud_dirs::prune_before(&self.pool, self.task.id(), self.run_seq).await?;

        // Steps 3–5: converge leftover intents, diff, move, create/update.
        crate::materialize::run(self).await?;
        // Steps 6–7: missing counters, delete budget, unlink or freeze.
        let frozen = crate::deletes::run(self).await?;

        // Step 8: finalize (staging is dropped; the checkpoint is cleared).
        let status = if frozen {
            SyncRunStatus::DeleteFrozen
        } else {
            SyncRunStatus::Completed
        };
        self.finish(status, None).await?;
        Ok(if frozen {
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
        SyncRunMode::Incremental | SyncRunMode::PathTrigger => QuotaClass::Incremental,
    }
}
