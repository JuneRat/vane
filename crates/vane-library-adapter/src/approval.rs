//! Budget approval preserves original observation qualification. Each entry
//! receives database revalidation, current-ID queries outside transactions,
//! then another current-ID and admission check immediately before its effect.

use std::sync::Arc;
use vane_library::enums::PendingDeleteResolution;

use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_cloud::credentials::Credentials;
use vane_core::{
    enums::DriverKind,
    ids::{MediaFileId, PendingDeleteId, TaskId},
    path::validate_relative_path,
};
use vane_db::{
    json::QuotaConfigJson,
    repos::{accounts, media_files, pending_deletes, sync_tasks},
    rows::PendingDeleteRow,
};
use vane_drivers::{DriverError, ErrorKind, StorageDriver};
use vane_library::{
    entity::{MediaFile, SyncTask},
    enums::FileStatus,
};

use crate::{
    AdapterError, Channel, LibraryRuntime, QuotaGovernor, RootDir, error::Result, fsops,
    materialize::unlink_owned,
};
use vane_library::cleanup::Snapshot;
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
}

struct RecheckCtx<'a> {
    engine: &'a LibraryRuntime,
    task: &'a SyncTask,
    policy: Arc<crate::SyncPolicy>,
    snapshot: Option<Snapshot>,
    directory: Option<String>,
    subtree_root: Option<String>,
    driver: Arc<dyn StorageDriver>,
    creds: Credentials,
    source: Arc<dyn crate::CredentialSource>,
    governor: Arc<QuotaGovernor>,
    account_id: vane_core::ids::AccountId,
}

impl RecheckCtx<'_> {
    async fn check(&self) -> Result<()> {
        let snapshot = self.snapshot.as_ref().ok_or_else(|| {
            AdapterError::RecheckAborted("original cleanup evidence missing".into())
        })?;
        let (binding, enabled) = vane_db::repos::library_requests::binding(
            &self.engine.pool,
            self.task.id().as_uuid(),
            self.engine.library_revision(),
        )
        .await
        .map_err(|_| AdapterError::RecheckAborted("cleanup binding unavailable".into()))?;
        if !enabled
            || binding != *snapshot.binding()
            || !Arc::ptr_eq(&self.policy, &self.engine.policy())
            || sync_tasks::get(&self.engine.pool, self.task.id())
                .await?
                .as_ref()
                != Some(self.task)
            || accounts::get(&self.engine.pool, self.account_id)
                .await?
                .is_none_or(|a| a.status != "ACTIVE")
            || !vane_db::repos::recovery::allowed(&self.engine.pool).await?
            || vane_db::repos::organizer_executions::blocks_task(
                &self.engine.pool,
                self.task.id().as_uuid(),
            )
            .await?
        {
            return Err(AdapterError::RecheckAborted(
                "cleanup binding or write admission changed".into(),
            ));
        }
        Ok(())
    }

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
            .map_err(|e| AdapterError::RecheckAborted(format!("quota: {e}")))
    }

    async fn request<T, Fut>(
        &mut self,
        pool: &sqlx::PgPool,
        call: impl FnOnce(Credentials) -> Fut,
    ) -> Result<T>
    where
        Fut: std::future::Future<Output = std::result::Result<T, DriverError>>,
    {
        self.check().await?;
        let permit = self.acquire().await?;
        self.check().await?;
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
        self.check().await?;
        result.map_err(Into::into)
    }
}

impl LibraryRuntime {
    /// Approve pending deletes of a task (database.md §4.4).
    pub async fn approve_pending(
        &self,
        task_id: TaskId,
        selection: ApprovalSelection,
    ) -> Result<ApprovalReport> {
        let _capacity = self
            .capacity
            .try_acquire()
            .map_err(AdapterError::Capacity)?;
        let guard = crate::lock_task(&self.locks, task_id).await?;
        fsops::with_task_lock(guard, self.approve_locked(task_id, selection)).await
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
    ) -> Result<ApprovalReport> {
        vane_db::repos::recovery::require(&self.pool).await?;
        let pool = &self.pool;
        let task = sync_tasks::get(pool, task_id)
            .await?
            .ok_or(AdapterError::TaskNotFound(task_id))?;
        if task.retired_at().is_some() {
            return Err(AdapterError::TaskRetired(task_id));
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

        // Bound each approval round, including remote rechecks and effects.
        if verified.len() > vane_library::cleanup::MAX_EFFECTS {
            report.left_pending += verified.len() - vane_library::cleanup::MAX_EFFECTS;
            verified.truncate(vane_library::cleanup::MAX_EFFECTS);
        }
        if verified.is_empty() {
            return Ok(report);
        }
        let account = accounts::get(pool, task.account_id())
            .await?
            .ok_or_else(|| AdapterError::Credentials("approval account missing".into()))?;
        let driver_kind: DriverKind = account
            .driver_kind
            .parse()
            .map_err(|e| AdapterError::Inconsistent(format!("accounts.driver_kind: {e}")))?;
        let driver = self
            .drivers
            .get(driver_kind)
            .ok_or_else(|| AdapterError::NoDriver(driver_kind.to_string()))?;
        let limits = serde_json::from_value::<QuotaConfigJson>(account.quota_config.clone())
            .map_err(|e| AdapterError::Inconsistent(format!("accounts.quota_config: {e}")))?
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
            engine: self,
            task: &task,
            policy: self.policy(),
            snapshot: None,
            directory: None,
            subtree_root: None,
            driver,
            creds: self.creds.load(task.account_id()).await?,
            source: Arc::clone(&self.creds),
            governor: Arc::clone(&self.governor),
            account_id: task.account_id(),
        };
        let root = self.open_root(task.local_root().as_str()).await?;
        let mut executable = Vec::new();
        for (p, file) in verified {
            if report.aborted.is_some() {
                report.left_pending += 1;
                continue;
            }
            let evidence = vane_db::repos::library_cleanup::get(pool, p.sync_run_id).await?;
            let Some(evidence) = evidence.filter(|o| o.completed_at.is_some()) else {
                report.aborted = Some(
                    "original complete cleanup evidence missing; start a new reconciliation".into(),
                );
                report.left_pending += 1;
                continue;
            };
            let snapshot = evidence.snapshot()?;
            let subtree_root = if !snapshot.contains(file.remote_rel_path())
                && snapshot.scope() == vane_library::Scope::Directory
            {
                vane_db::repos::library_subtrees::approval_root(pool, p.sync_run_id, &file).await?
            } else {
                None
            };
            if !snapshot.contains(file.remote_rel_path()) && subtree_root.is_none() {
                report.aborted = Some("file is outside the original reviewed scope".into());
                report.left_pending += 1;
                continue;
            }
            if !vane_db::repos::library_cleanup::qualified(
                pool,
                p.sync_run_id,
                file.id(),
                task.soft_delete_scans(),
            )
            .await?
            {
                report.aborted = Some("original cleanup grace is no longer qualified".into());
                report.left_pending += 1;
                continue;
            }
            recheck.subtree_root = subtree_root.clone();
            recheck.directory = evidence.directory_id.clone();
            recheck.snapshot = Some(snapshot.clone());
            let result = async {
                recheck.check().await?;
                verify_directory(pool, &mut recheck).await?;
                remote_state(pool, &mut recheck, &self.creds, &file).await
            }
            .await;
            match result {
                Ok(Remote::Missing) => {
                    executable.push((p, file, snapshot, evidence.directory_id, subtree_root))
                }
                Ok(Remote::Present) => cancel_present(self, &root, &p, &file, &mut report).await?,
                Err(e) => {
                    report.aborted = Some(e.to_string());
                    report.left_pending += 1;
                }
            }
        }
        // A failed round cannot use an earlier probe as deletion authority.
        if report.aborted.is_some() {
            report.left_pending += executable.len();
            return Ok(report);
        }
        let mut remaining = executable.into_iter();
        while let Some((p, file, snapshot, directory, subtree_root)) = remaining.next() {
            recheck.subtree_root = subtree_root;
            recheck.directory = directory;
            recheck.snapshot = Some(snapshot);
            let final_result = async {
                if !vane_db::repos::library_cleanup::qualified(
                    pool,
                    p.sync_run_id,
                    file.id(),
                    task.soft_delete_scans(),
                )
                .await?
                {
                    return Err(AdapterError::RecheckAborted("cleanup grace changed".into()));
                }
                recheck.check().await?;
                verify_directory(pool, &mut recheck).await?;
                remote_state(pool, &mut recheck, &self.creds, &file).await
            }
            .await;
            match final_result {
                Ok(Remote::Present) => {
                    cancel_present(self, &root, &p, &file, &mut report).await?;
                    continue;
                }
                Err(e) => {
                    report.aborted = Some(e.to_string());
                    report.left_pending += 1 + remaining.count();
                    break;
                }
                Ok(Remote::Missing) => {}
            }
            let fresh = match revalidate(pool, &task, &p).await {
                Ok(fresh) => fresh,
                Err(RevalidationError::Database(e)) => return Err(e.into()),
                Err(RevalidationError::Stale(reason)) => {
                    pending_deletes::resolve(
                        pool,
                        PendingDeleteId::from_uuid(p.id),
                        PendingDeleteResolution::SkippedStale,
                        now,
                    )
                    .await?;
                    report.skipped_stale.push(StaleEntry { id: p.id, reason });
                    continue;
                }
            };
            if let Err(e) = recheck.check().await {
                report.aborted = Some(e.to_string());
                report.left_pending += 1 + remaining.count();
                break;
            }
            unlink_owned(&self.blocking_fs, &root, &recheck.policy, &fresh).await?;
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
                    pending_deletes::resolve(
                        pool,
                        PendingDeleteId::from_uuid(p.id),
                        PendingDeleteResolution::SkippedStale,
                        now,
                    )
                    .await?;
                    report.skipped_stale.push(StaleEntry {
                        id: p.id,
                        reason: "row changed before approval was recorded".into(),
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
            return Err(AdapterError::TaskNotFound(task_id));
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
    let current = pending_deletes::get(pool, PendingDeleteId::from_uuid(p.id))
        .await?
        .ok_or_else(|| RevalidationError::Stale("pending entry missing".into()))?;
    if current.resolution != "PENDING"
        || current.expected_row_version != p.expected_row_version
        || current.local_rel_path != p.local_rel_path
        || current.file_id != p.file_id
    {
        return Err(RevalidationError::Stale(
            "pending entry changed during approval".into(),
        ));
    }
    if task.local_root().as_str() != p.local_root_snapshot {
        return Err(RevalidationError::Stale(
            "local_root changed since the freeze".into(),
        ));
    }
    let file = media_files::get(pool, MediaFileId::from_uuid(p.media_file_id))
        .await?
        .ok_or_else(|| RevalidationError::Stale("media file missing".to_owned()))?;
    if file.delete_protected() {
        return Err(RevalidationError::Stale("file is protected".into()));
    }
    if file.status() != FileStatus::DeleteFrozen {
        return Err(RevalidationError::Stale(format!(
            "file status is {}",
            file.status()
        )));
    }
    if file.file_id().as_str() != p.file_id
        || file.task_id() != task.id()
        || file.account_id() != task.account_id()
    {
        return Err(RevalidationError::Stale(
            "file identity changed since freeze".into(),
        ));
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

/// Every approval uses current-ID evidence after budget freezing.
/// Any driver failure aborts the round with unverified entries still pending.
async fn remote_state(
    pool: &sqlx::PgPool,
    ctx: &mut RecheckCtx<'_>,
    creds: &Arc<dyn crate::CredentialSource>,
    file: &MediaFile,
) -> Result<Remote> {
    if let Some(root) = ctx.subtree_root.clone() {
        let id = vane_core::ids::FileId::new(&root)?;
        if !matches!(remote_id(pool, ctx, creds, &id).await?, Remote::Missing) {
            return Err(AdapterError::RecheckAborted(
                "known subtree root is no longer missing".into(),
            ));
        }
    }
    remote_id(pool, ctx, creds, file.file_id()).await
}

async fn remote_id(
    pool: &sqlx::PgPool,
    ctx: &mut RecheckCtx<'_>,
    creds: &Arc<dyn crate::CredentialSource>,
    id: &vane_core::ids::FileId,
) -> Result<Remote> {
    let first = recheck_once(pool, ctx, id).await;
    if !matches!(
        &first,
        Err(AdapterError::Driver(DriverError::Upstream {
            kind: ErrorKind::AuthExpired,
            ..
        }))
    ) {
        mark_if_reauth(creds, ctx.account_id, &first).await;
        return first;
    }
    // Exactly one refresh and one replay per entry.
    ctx.creds = creds.refresh_rejected(ctx.account_id, &ctx.creds).await?;
    let second = recheck_once(pool, ctx, id).await;
    mark_if_reauth(creds, ctx.account_id, &second).await;
    match second {
        Err(AdapterError::Driver(e)) => Err(AdapterError::RecheckAborted(e.to_string())),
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
        Err(AdapterError::Driver(DriverError::Upstream {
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
    ctx: &mut RecheckCtx<'_>,
    original: &vane_core::ids::FileId,
) -> Result<Remote> {
    use vane_drivers::ObjectPresence;
    let driver = Arc::clone(&ctx.driver);
    let id = original.clone();
    match ctx
        .request(pool, move |creds| async move {
            driver.object_presence(&creds, &id).await
        })
        .await?
    {
        ObjectPresence::Present(id) if id == *original => Ok(Remote::Present),
        ObjectPresence::Missing => Ok(Remote::Missing),
        ObjectPresence::Unknown | ObjectPresence::Present(_) => Err(AdapterError::RecheckAborted(
            "current object identity is uncertain; frozen entries remain pending".into(),
        )),
    }
}

struct ObservedAncestry(Vec<vane_cloud::Node>);
#[async_trait::async_trait]
impl vane_cloud::DirectoryReader for ObservedAncestry {
    async fn ancestors(
        &self,
        _: &str,
    ) -> std::result::Result<Vec<vane_cloud::Node>, vane_cloud::Error> {
        Ok(self.0.clone())
    }
    async fn list(
        &self,
        _: &str,
        _: u64,
    ) -> std::result::Result<vane_cloud::Page, vane_cloud::Error> {
        Err(vane_cloud::Error::Incomplete)
    }
}
async fn verify_directory(pool: &sqlx::PgPool, ctx: &mut RecheckCtx<'_>) -> Result<()> {
    let snapshot = ctx
        .snapshot
        .clone()
        .ok_or_else(|| AdapterError::RecheckAborted("cleanup scope missing".into()))?;
    let directory = ctx
        .directory
        .clone()
        .ok_or_else(|| AdapterError::RecheckAborted("cleanup directory missing".into()))?;
    let nodes = if directory == "0" {
        vec![vane_cloud::Node {
            id: "0".into(),
            name: String::new(),
        }]
    } else {
        let id = vane_core::ids::FileId::new(&directory)?;
        let driver = Arc::clone(&ctx.driver);
        ctx.request(pool, move |creds| async move {
            driver.dir_ancestors(&creds, &id).await
        })
        .await?
        .into_iter()
        .map(|node| vane_cloud::Node {
            id: node.cid,
            name: node.name,
        })
        .collect()
    };
    vane_cloud::verify(
        &ObservedAncestry(nodes),
        &snapshot.binding().root_id,
        &snapshot.binding().root_path,
        &directory,
        snapshot.path(),
    )
    .await
    .map_err(|_| {
        AdapterError::RecheckAborted("original cleanup directory identity changed".into())
    })?;
    ctx.check().await
}

async fn cancel_present(
    engine: &LibraryRuntime,
    root: &RootDir,
    p: &PendingDeleteRow,
    file: &MediaFile,
    report: &mut ApprovalReport,
) -> Result<()> {
    let status = reappeared_status(&engine.blocking_fs, root, file).await?;
    vane_db::repos::library_observations::record_presence(
        &engine.pool,
        file.id(),
        file.row_version(),
        u64::try_from(p.sync_run_seq).unwrap_or(0),
    )
    .await?;
    // record_presence changes the row version; restore the current frozen row
    // only when its original identity and path still match.
    if let Some(fresh) = media_files::get(&engine.pool, file.id()).await?
        && Some(fresh.row_version()) == file.row_version().checked_add(1)
        && fresh.file_id() == file.file_id()
        && fresh.local_rel_path() == file.local_rel_path()
        && fresh.status() == FileStatus::DeleteFrozen
        && pending_deletes::cancel_reappeared_together(
            &engine.pool,
            fresh.id(),
            fresh.row_version(),
            status,
            fresh.local_rel_path(),
            OffsetDateTime::now_utc(),
        )
        .await?
        .is_some()
    {
        report.cancelled_reappeared.push(p.id);
    } else {
        report.left_pending += 1;
    }
    Ok(())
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
