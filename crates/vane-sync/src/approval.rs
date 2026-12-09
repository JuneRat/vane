//! Delete approval executor (database.md §4.4) — the engine behind the Admin
//! API's `approve` / `reject` endpoints (T3.2 wires it).
//!
//! Approval order, all under the task-level advisory lock:
//! 1. **DB revalidation** per entry: still `PENDING`, `local_root` unchanged,
//!    file `DELETE_FROZEN` with the exact `row_version`, unseen since the
//!    freeze, holding the recorded path with nobody else on it — otherwise
//!    `SKIPPED_STALE`, nothing deleted. Database failures abort approval and
//!    leave otherwise valid entries pending for retry;
//! 2. **remote recheck outside any transaction** (rate-limited on `list_qps`):
//!    `search_by_sha1` filtered by `file_id` (files without `sha1`: list the
//!    parent directory). A reappearing file cancels **only its own** entry
//!    (`AUTO_CANCELLED_REAPPEARED`); a driver protocol failure (e.g. two empty
//!    search bodies), incomplete negative search or auth/rate-limit error
//!    **aborts the whole recheck** —
//!    nothing unverified is deleted. `skip_remote_recheck` bypasses this;
//! 3. verified-missing files are unlinked relative to the verified root
//!    (`ENOENT` is success), empty directories pruned, then `DELETED` +
//!    `APPROVED_EXECUTED` in a short transaction.

use std::sync::Arc;

use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_cloud::credentials::Credentials;
use vane_core::{
    enums::{DriverKind, PendingDeleteResolution},
    ids::{MediaFileId, PendingDeleteId, SyncRunId, TaskId},
    path::validate_relative_path,
};
use vane_db::{
    json::QuotaConfigJson,
    repos::{accounts, cloud_dirs, media_files, pending_deletes, sync_tasks},
    rows::PendingDeleteRow,
};
use vane_drivers::{DriverError, ErrorKind, StorageDriver};
use vane_library::{
    entity::{MediaFile, SyncTask},
    enums::FileStatus,
};

use crate::{
    Channel, QuotaGovernor, RootDir, SyncEngine, SyncError, error::Result, fsops,
    materialize::unlink_owned,
};
use vane_library::names;

/// Which pending entries an approval/rejection applies to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalSelection {
    /// Every `PENDING` entry of the task.
    All,
    /// Only these entries (others stay pending).
    Only(Vec<PendingDeleteId>),
}

impl ApprovalSelection {
    fn includes(&self, id: &Uuid) -> bool {
        match self {
            Self::All => true,
            Self::Only(ids) => ids.iter().any(|p| p.as_uuid() == *id),
        }
    }
}

/// Approval switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ApprovalOptions {
    /// Skip the remote recheck (administrator explicitly accepts the risk).
    pub skip_remote_recheck: bool,
}

/// One entry that was not acted upon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StaleEntry {
    /// Pending delete id.
    pub id: Uuid,
    /// Why it was skipped.
    pub reason: String,
}

/// Outcome of an approval or rejection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ApprovalReport {
    /// Entries approved and unlinked (`APPROVED_EXECUTED`) or rejected
    /// (`REJECTED_DISCARDED`), depending on the operation.
    pub resolved: Vec<Uuid>,
    /// Entries skipped because they failed revalidation.
    pub skipped_stale: Vec<StaleEntry>,
    /// Entries cancelled because the file reappeared remotely.
    pub cancelled_reappeared: Vec<Uuid>,
    /// Entries left `PENDING` because the recheck was aborted.
    pub left_pending: usize,
    /// Why the remote recheck stopped early.
    pub aborted: Option<String>,
}

/// What the netdisk says about a frozen file.
enum Remote {
    /// Not found under the task root.
    Missing,
    /// The same `file_id` exists again.
    Present,
    /// Could not be verified without a batch abort (e.g. parent directory
    /// unknown) — the entry is skipped, nothing deleted.
    Unknown(String),
}

struct RecheckCtx {
    driver: Arc<dyn StorageDriver>,
    creds: Credentials,
    source: Arc<dyn crate::CredentialSource>,
    governor: Arc<QuotaGovernor>,
    account_id: vane_core::ids::AccountId,
    page_size: u64,
}

impl RecheckCtx {
    /// One listing slot for a remote recheck — a background probe, P2. An
    /// open SyncBreaker aborts the whole recheck round (entries stay pending)
    /// instead of hammering a throttled account.
    async fn acquire(&self) -> Result<crate::quota::Admission> {
        self.governor
            .acquire_owned(
                self.account_id,
                Channel::List,
                vane_core::enums::QuotaClass::Background,
            )
            .await
            .map_err(|e| SyncError::RecheckAborted(format!("quota: {e}")))
    }

    async fn request<T, Fut>(
        &mut self,
        pool: &sqlx::PgPool,
        call: impl FnOnce(Credentials) -> Fut,
    ) -> Result<T>
    where
        Fut: std::future::Future<Output = std::result::Result<T, DriverError>>,
    {
        let permit = self.acquire().await?;
        self.creds = self.source.load(self.account_id).await?;
        let result = call(self.creds.clone()).await;
        let rate_limited = matches!(
            &result,
            Err(DriverError::Upstream {
                kind: ErrorKind::RateLimited,
                ..
            })
        );
        if result.is_ok() {
            permit.success();
        } else {
            drop(permit);
        }
        if rate_limited {
            self.governor
                .on_rate_limited(self.account_id, crate::Domain::Sync);
        }
        if rate_limited {
            for write in self.governor.pending_cooldowns(self.account_id) {
                if write.domain() != crate::Domain::Sync {
                    continue;
                }
                accounts::extend_cooldown(pool, self.account_id, write.domain(), write.until())
                    .await?;
                self.governor.acknowledge_cooldown(&write);
            }
        }
        result.map_err(Into::into)
    }
}

impl SyncEngine {
    /// Approve pending deletes of a task (database.md §4.4).
    pub async fn approve_pending(
        &self,
        task_id: TaskId,
        selection: ApprovalSelection,
        opts: ApprovalOptions,
    ) -> Result<ApprovalReport> {
        let _capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = crate::lock_task(&self.locks, task_id).await?;
        fsops::with_task_lock(guard, self.approve_locked(task_id, selection, opts)).await
    }

    /// Reject pending deletes: files stay, `delete_protected = TRUE` until the
    /// file reappears or an administrator lifts the protection.
    pub async fn reject_pending(
        &self,
        task_id: TaskId,
        selection: ApprovalSelection,
    ) -> Result<ApprovalReport> {
        let guard = crate::lock_task(&self.locks, task_id).await?;
        let out = self.reject_locked(task_id, selection).await;
        if let Err(e) = guard.unlock().await {
            tracing::error!(error = %e, "advisory unlock failed; session detached");
        }
        out
    }

    async fn approve_locked(
        &self,
        task_id: TaskId,
        selection: ApprovalSelection,
        opts: ApprovalOptions,
    ) -> Result<ApprovalReport> {
        vane_db::repos::recovery::require(&self.pool).await?;
        let pool = &self.pool;
        let task = sync_tasks::get(pool, task_id)
            .await?
            .ok_or(SyncError::TaskNotFound(task_id))?;
        if task.retired_at().is_some() {
            return Err(SyncError::TaskRetired(task_id));
        }
        let pending: Vec<PendingDeleteRow> = pending_deletes::list_pending(pool, task_id)
            .await?
            .into_iter()
            .filter(|p| selection.includes(&p.id))
            .collect();
        let mut report = ApprovalReport::default();
        let now = OffsetDateTime::now_utc();

        // Phase 1: DB revalidation.
        let mut verified: Vec<(PendingDeleteRow, MediaFile)> = Vec::new();
        for p in pending {
            match revalidate(pool, &task, &p).await {
                Ok(file) => verified.push((p, file)),
                Err(RevalidationError::Database(error)) => return Err(error.into()),
                Err(RevalidationError::Stale(reason)) => {
                    pending_deletes::resolve(
                        pool,
                        PendingDeleteId::from_uuid(p.id),
                        PendingDeleteResolution::SkippedStale,
                        now,
                    )
                    .await?;
                    report.skipped_stale.push(StaleEntry { id: p.id, reason });
                }
            }
        }

        // Phase 2: remote recheck, outside any transaction.
        let mut executable: Vec<(PendingDeleteRow, MediaFile)> = Vec::new();
        if opts.skip_remote_recheck {
            executable = verified;
        } else {
            let account = accounts::get(pool, task.account_id())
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
            let limits: vane_cloud::account::RateLimits =
                serde_json::from_value::<QuotaConfigJson>(account.quota_config.clone())
                    .map_err(|e| SyncError::Inconsistent(format!("accounts.quota_config: {e}")))?
                    .to_limits()?;
            self.governor
                .configure_versioned(task.account_id(), account.quota_revision()?, limits);
            if let Some(q) = accounts::quota_state(pool, task.account_id()).await? {
                self.governor.seed_cooldowns(
                    task.account_id(),
                    q.sync_cooldown_until,
                    q.playback_cooldown_until,
                );
            }
            let mut recheck = RecheckCtx {
                driver,
                creds: self.creds.load(task.account_id()).await?,
                source: Arc::clone(&self.creds),
                governor: Arc::clone(&self.governor),
                account_id: task.account_id(),
                page_size: self.policy().config.page_size,
            };
            let root = self.open_root(task.local_root().as_str()).await?;
            let mut aborted: Option<String> = None;
            for (p, file) in verified {
                if aborted.is_some() {
                    report.left_pending += 1;
                    continue;
                }
                let run = vane_db::repos::sync_runs::get(pool, SyncRunId::from_uuid(p.sync_run_id))
                    .await?
                    .ok_or_else(|| SyncError::Inconsistent("frozen run missing".into()))?;
                let identity_only = run.library_scope()? == vane_library::Scope::Directory;
                match remote_state(pool, &task, &mut recheck, &self.creds, &file, identity_only)
                    .await
                {
                    Ok(Remote::Missing) => executable.push((p, file)),
                    Ok(Remote::Present) => {
                        // §4.3: the row and its entry settle in one transaction.
                        let status = reappeared_status(&self.blocking_fs, &root, &file).await?;
                        match pending_deletes::cancel_reappeared_together(
                            pool,
                            file.id(),
                            file.row_version(),
                            status,
                            file.local_rel_path(),
                            now,
                        )
                        .await?
                        {
                            Some(_) => report.cancelled_reappeared.push(p.id),
                            None => {
                                tracing::warn!(file = %file.id(), "row changed while cancelling its reappeared delete")
                            }
                        }
                    }
                    Ok(Remote::Unknown(reason)) => {
                        pending_deletes::resolve(
                            pool,
                            PendingDeleteId::from_uuid(p.id),
                            PendingDeleteResolution::SkippedStale,
                            now,
                        )
                        .await?;
                        report.skipped_stale.push(StaleEntry { id: p.id, reason });
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "remote recheck aborted; remaining entries stay pending");
                        aborted = Some(e.to_string());
                        report.left_pending += 1;
                    }
                }
            }
            report.aborted = aborted;
        }

        // Phase 3: unlink + short transaction per entry.
        let root = self.open_root(task.local_root().as_str()).await?;
        for (p, file) in executable {
            let Some(fresh) = media_files::get(pool, file.id()).await? else {
                continue;
            };
            // Re-check the version right before touching the disk: the remote
            // recheck took time and the row must be exactly the frozen one.
            if fresh.row_version() != u64::try_from(p.expected_row_version).unwrap_or(u64::MAX)
                || fresh.status() != FileStatus::DeleteFrozen
            {
                pending_deletes::resolve(
                    pool,
                    PendingDeleteId::from_uuid(p.id),
                    PendingDeleteResolution::SkippedStale,
                    now,
                )
                .await?;
                report.skipped_stale.push(StaleEntry {
                    id: p.id,
                    reason: "row changed during the remote recheck".into(),
                });
                continue;
            }
            unlink_owned(&self.blocking_fs, &root, &self.policy(), &fresh).await?;
            // One short transaction: DELETED (path kept for the audit) and
            // APPROVED_EXECUTED land together (database.md §4.4 #4).
            match pending_deletes::approve_together(
                pool,
                PendingDeleteId::from_uuid(p.id),
                fresh.id(),
                fresh.row_version(),
                fresh.local_rel_path(),
                now,
            )
            .await?
            {
                Some(_) => report.resolved.push(p.id),
                None => {
                    // The row moved on between the re-check and the write; the
                    // entry is closed as stale so it is never re-executed.
                    pending_deletes::resolve(
                        pool,
                        PendingDeleteId::from_uuid(p.id),
                        PendingDeleteResolution::SkippedStale,
                        now,
                    )
                    .await?;
                    report.skipped_stale.push(StaleEntry {
                        id: p.id,
                        reason: "row changed before the approval could be recorded".into(),
                    });
                }
            }
        }
        Ok(report)
    }

    async fn reject_locked(
        &self,
        task_id: TaskId,
        selection: ApprovalSelection,
    ) -> Result<ApprovalReport> {
        let pool = &self.pool;
        if sync_tasks::get(pool, task_id).await?.is_none() {
            return Err(SyncError::TaskNotFound(task_id));
        }
        let pending: Vec<PendingDeleteRow> = pending_deletes::list_pending(pool, task_id)
            .await?
            .into_iter()
            .filter(|p| selection.includes(&p.id))
            .collect();
        let mut report = ApprovalReport::default();
        let now = OffsetDateTime::now_utc();
        for p in pending {
            let id = PendingDeleteId::from_uuid(p.id);
            let Some(file) =
                media_files::get(pool, MediaFileId::from_uuid(p.media_file_id)).await?
            else {
                pending_deletes::resolve(pool, id, PendingDeleteResolution::SkippedStale, now)
                    .await?;
                report.skipped_stale.push(StaleEntry {
                    id: p.id,
                    reason: "media file missing".into(),
                });
                continue;
            };
            // One transaction: back to ACTIVE protected and REJECTED_DISCARDED.
            match pending_deletes::reject_together(pool, id, file.id(), file.row_version(), now)
                .await?
            {
                Some(_) => report.resolved.push(p.id),
                None => {
                    pending_deletes::resolve(pool, id, PendingDeleteResolution::SkippedStale, now)
                        .await?;
                    report.skipped_stale.push(StaleEntry {
                        id: p.id,
                        reason: format!(
                            "file is no longer DELETE_FROZEN ({}), version {}",
                            file.status(),
                            file.row_version()
                        ),
                    });
                }
            }
        }
        Ok(report)
    }
}

#[derive(Debug, thiserror::Error)]
enum RevalidationError {
    #[error("{0}")]
    Stale(String),
    #[error(transparent)]
    Database(#[from] vane_db::DbError),
}

/// Revalidate a frozen entry. Only a proven business mismatch is stale;
/// query and domain-restoration failures must leave the approval retryable.
async fn revalidate(
    pool: &sqlx::PgPool,
    task: &SyncTask,
    p: &PendingDeleteRow,
) -> std::result::Result<MediaFile, RevalidationError> {
    if task.local_root().as_str() != p.local_root_snapshot {
        return Err(RevalidationError::Stale(
            "local_root changed since the freeze".into(),
        ));
    }
    let file = media_files::get(pool, MediaFileId::from_uuid(p.media_file_id))
        .await?
        .ok_or_else(|| RevalidationError::Stale("media file missing".to_owned()))?;
    if file.status() != FileStatus::DeleteFrozen {
        return Err(RevalidationError::Stale(format!(
            "file status is {}",
            file.status()
        )));
    }
    let expected = u64::try_from(p.expected_row_version).unwrap_or(u64::MAX);
    if file.row_version() != expected {
        return Err(RevalidationError::Stale(format!(
            "row_version {} != frozen {}",
            file.row_version(),
            expected
        )));
    }
    let freeze_seq = u64::try_from(p.sync_run_seq).unwrap_or(0);
    if file.last_seen_run_seq() >= freeze_seq {
        return Err(RevalidationError::Stale(
            "file was seen after the freeze".into(),
        ));
    }
    if file.local_rel_path() != Some(p.local_rel_path.as_str()) {
        return Err(RevalidationError::Stale(
            "local_rel_path changed since the freeze".into(),
        ));
    }
    if validate_relative_path(&p.local_rel_path).is_err() {
        return Err(RevalidationError::Stale(
            "local_rel_path is not a safe relative path".into(),
        ));
    }
    let holders = media_files::find_by_local_path(pool, task.id(), &p.local_rel_path).await?;
    if holders.iter().any(|h| h.id() != file.id()) {
        return Err(RevalidationError::Stale(
            "another managed row holds the same path".into(),
        ));
    }
    Ok(file)
}

/// Directory reconciliation uses authoritative current-ID evidence even after
/// budget freezing. Older full-run approvals retain their legacy adapter.
/// Any driver failure aborts the round with unverified entries still pending.
async fn remote_state(
    pool: &sqlx::PgPool,
    task: &SyncTask,
    ctx: &mut RecheckCtx,
    creds: &Arc<dyn crate::CredentialSource>,
    file: &MediaFile,
    identity_only: bool,
) -> Result<Remote> {
    let first = recheck_once(pool, task, ctx, file, identity_only).await;
    if !matches!(
        &first,
        Err(SyncError::Driver(DriverError::Upstream {
            kind: ErrorKind::AuthExpired,
            ..
        }))
    ) {
        mark_if_reauth(creds, ctx.account_id, &first).await;
        return first;
    }
    // Exactly one refresh and one replay per entry.
    ctx.creds = creds.refresh_rejected(ctx.account_id, &ctx.creds).await?;
    let second = recheck_once(pool, task, ctx, file, identity_only).await;
    mark_if_reauth(creds, ctx.account_id, &second).await;
    match second {
        Err(SyncError::Driver(e)) => Err(SyncError::RecheckAborted(e.to_string())),
        other => other,
    }
}

/// A dead refresh token surfaces during a recheck too: flag the account.
async fn mark_if_reauth(
    creds: &Arc<dyn crate::CredentialSource>,
    account_id: vane_core::ids::AccountId,
    outcome: &Result<Remote>,
) {
    if matches!(
        outcome,
        Err(SyncError::Driver(DriverError::Upstream {
            kind: ErrorKind::ReauthRequired,
            ..
        }))
    ) && let Err(e) = creds.mark_reauth_required(account_id).await
    {
        tracing::error!(account = %account_id, error = %e, "marking the account REAUTH_REQUIRED failed");
    }
}

async fn recheck_once(
    pool: &sqlx::PgPool,
    task: &SyncTask,
    ctx: &mut RecheckCtx,
    file: &MediaFile,
    identity_only: bool,
) -> Result<Remote> {
    if identity_only {
        use vane_drivers::ObjectPresence;
        let driver = Arc::clone(&ctx.driver);
        let id = file.file_id().clone();
        return match ctx
            .request(pool, move |creds| async move {
                driver.object_presence(&creds, &id).await
            })
            .await?
        {
            ObjectPresence::Present(id) if id == *file.file_id() => Ok(Remote::Present),
            ObjectPresence::Missing => Ok(Remote::Missing),
            ObjectPresence::Unknown | ObjectPresence::Present(_) => Err(SyncError::RecheckAborted(
                "current object identity is uncertain; frozen entries remain pending".into(),
            )),
        };
    }
    match file.sha1() {
        Some(sha1) => {
            let driver = Arc::clone(&ctx.driver);
            let sha1 = sha1.clone();
            let root = task.remote_root_id().clone();
            let hits = ctx
                .request(pool, move |creds| async move {
                    driver.search_by_sha1(&creds, &sha1, &root, 1000).await
                })
                .await?;
            if hits.entries.iter().any(|h| h.file_id == *file.file_id()) {
                Ok(Remote::Present)
            } else if hits.complete {
                Ok(Remote::Missing)
            } else {
                Err(SyncError::RecheckAborted(
                    "SHA1 search is incomplete; file absence could not be verified".into(),
                ))
            }
        }
        None => {
            let parent = names::parent_of(file.remote_rel_path());
            let Some(dir) = cloud_dirs::by_rel_path(pool, task.id(), parent).await? else {
                // Cannot verify this one entry; it is skipped, the batch continues.
                return Ok(Remote::Unknown(format!(
                    "parent directory {parent:?} is unknown; cannot recheck without sha1"
                )));
            };
            let mut offset = 0u64;
            loop {
                let dir_id = vane_core::ids::FileId::new(&dir.dir_id)?;
                let driver = Arc::clone(&ctx.driver);
                let page_size = ctx.page_size;
                let page = ctx
                    .request(pool, move |creds| async move {
                        driver.list_dir(&creds, &dir_id, offset, page_size).await
                    })
                    .await?;
                if page.entries.iter().any(|e| e.file_id == *file.file_id()) {
                    return Ok(Remote::Present);
                }
                match page.next_offset {
                    Some(next) => offset = next,
                    None => return Ok(Remote::Missing),
                }
            }
        }
    }
}

/// A frozen file reappeared (§4.3): the status its row takes — `ACTIVE` when
/// the local copy is still there, `DELETED` so the next scan re-creates it.
async fn reappeared_status(
    worker: &crate::BlockingFs,
    root: &RootDir,
    file: &MediaFile,
) -> Result<FileStatus> {
    let path = file.local_rel_path().unwrap_or_default().to_owned();
    let root = root.file().try_clone()?;
    let present = worker
        .run(move || {
            let Ok((dirs, name)) = names::split_remote(&path) else {
                return Ok(false);
            };
            let refs: Vec<&str> = dirs;
            match fsops::open_dir_below(&root, &refs, false) {
                Ok(dir) => Ok(matches!(
                    fsops::entry_kind(&dir, name)?,
                    Some(fsops::EntryKind::Regular)
                )),
                Err(_) => Ok(false),
            }
        })
        .await?;
    Ok(if present {
        FileStatus::Active
    } else {
        FileStatus::Deleted
    })
}
