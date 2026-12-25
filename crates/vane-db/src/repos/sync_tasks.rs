//! `sync_tasks` repository.

use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use vane_core::ids::{AccountId, TaskId};
use vane_library::entity::SyncTask;

use crate::{
    error::{DbError, Result},
    json::DeleteBudgetJson,
    rows::SyncTaskRow,
};

const COLUMNS: &str = "source_task_id, id, name, account_id, remote_root_id, remote_root_path, local_root, local_root_dev, local_root_ino, last_run_seq, delete_budget_config, soft_delete_scans, max_component_bytes, fsync_files, sync_options, enabled, incremental_watermark, incremental_cron_expr";

/// The physical identity recorded for a task's local root.
pub type RootIdentity = (u64, u64);

fn identity_columns(identity: Option<RootIdentity>) -> (Option<String>, Option<String>) {
    identity.map_or((None, None), |(dev, ino)| {
        (Some(dev.to_string()), Some(ino.to_string()))
    })
}

pub(crate) fn decode_identity(
    dev: Option<&str>,
    ino: Option<&str>,
) -> Result<Option<RootIdentity>> {
    match (dev, ino) {
        (None, None) => Ok(None),
        (Some(dev), Some(ino)) => Ok(Some((
            dev.parse()
                .map_err(|_| DbError::invariant("sync_tasks.local_root_dev is not a u64"))?,
            ino.parse()
                .map_err(|_| DbError::invariant("sync_tasks.local_root_ino is not a u64"))?,
        ))),
        _ => Err(DbError::invariant(
            "sync_tasks local root identity columns must be both null or non-null",
        )),
    }
}

/// Insert a task. The caller must already hold the account's task-level lock if
/// it is mutating an existing task; for inserts the unique indexes are the guard.
/// `incremental_watermark` starts `NULL` and is advanced only by
/// [`update_incremental_watermark`].
pub async fn insert(pool: &PgPool, task: &SyncTask) -> Result<SyncTaskRow> {
    let mut conn = pool.acquire().await?;
    insert_in_tx(&mut conn, task).await
}

/// Insert a task inside the caller's root-registry transaction.
pub async fn insert_in_tx(conn: &mut PgConnection, task: &SyncTask) -> Result<SyncTaskRow> {
    insert_output(conn, task, None).await
}

pub async fn insert_output(
    conn: &mut PgConnection,
    task: &SyncTask,
    source: Option<uuid::Uuid>,
) -> Result<SyncTaskRow> {
    insert_output_inner(conn, task, source, None).await
}

/// Insert a task and bind the local root to the observed physical directory.
pub async fn insert_output_with_identity(
    conn: &mut PgConnection,
    task: &SyncTask,
    source: Option<uuid::Uuid>,
    identity: RootIdentity,
) -> Result<SyncTaskRow> {
    insert_output_inner(conn, task, source, Some(identity)).await
}

async fn insert_output_inner(
    conn: &mut PgConnection,
    task: &SyncTask,
    source: Option<uuid::Uuid>,
    identity: Option<RootIdentity>,
) -> Result<SyncTaskRow> {
    let (root_dev, root_ino) = identity_columns(identity);
    sqlx::query_as::<_, SyncTaskRow>(&format!(
        "INSERT INTO sync_tasks (id, name, account_id, remote_root_id, remote_root_path, local_root,
                                 local_root_dev, local_root_ino,
                                 delete_budget_config, soft_delete_scans, max_component_bytes, fsync_files,
                                 enabled, incremental_cron_expr, sync_options,source_task_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
         RETURNING {COLUMNS}"
    ))
    .bind(task.id().as_uuid())
    .bind(task.name())
    .bind(task.account_id().as_uuid())
    .bind(task.remote_root_id().as_str())
    .bind(task.remote_root_path().as_str())
    .bind(task.local_root().as_str())
    .bind(root_dev)
    .bind(root_ino)
    .bind(DeleteBudgetJson::from_budget(task.delete_budget()).to_value())
    .bind(i32::try_from(task.soft_delete_scans()).map_err(|_| DbError::invariant("soft_delete_scans exceeds i32"))?)
    .bind(i32::try_from(task.max_component_bytes()).map_err(|_| DbError::invariant("max_component_bytes exceeds i32"))?)
    .bind(task.fsync_files())
    .bind(task.enabled())
    .bind(task.incremental_cron_expr())
    .bind(serde_json::to_value(task.sync_options().params())?)
    .bind(source)
    .fetch_one(&mut *conn)
    .await
    .map_err(Into::into)
}

/// Persist every mutable column except the Phase 1 immutable ownership fields
/// (`account_id`, `remote_root_id`, `local_root`, `remote_root_path`), which the
/// Admin API refuses to change once the task has records (database.md §2.4).
/// Runtime counters (`last_run_seq`, `incremental_watermark`) are never written.
pub async fn update(pool: &PgPool, task: &SyncTask) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE sync_tasks SET name = $2, delete_budget_config = $3, soft_delete_scans = $4,
                               max_component_bytes = $5, fsync_files = $6, enabled = $7, stop_token=NULL,
                               incremental_cron_expr = $8, sync_options = $9, updated_at = NOW()
         WHERE id = $1",
    )
    .bind(task.id().as_uuid())
    .bind(task.name())
    .bind(DeleteBudgetJson::from_budget(task.delete_budget()).to_value())
    .bind(
        i32::try_from(task.soft_delete_scans())
            .map_err(|_| DbError::invariant("soft_delete_scans exceeds i32"))?,
    )
    .bind(
        i32::try_from(task.max_component_bytes())
            .map_err(|_| DbError::invariant("max_component_bytes exceeds i32"))?,
    )
    .bind(task.fsync_files())
    .bind(task.enabled())
    .bind(task.incremental_cron_expr())
    .bind(serde_json::to_value(task.sync_options().params())?)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Persist **every** mutable column including the ownership fields
/// (`account_id`, `remote_root_id`, `remote_root_path`, `local_root`). Only
/// legitimate while the task has no records (Admin API enforces `has_records`
/// → 409); `last_run_seq` and `incremental_watermark` are never written here.
pub async fn update_all(pool: &PgPool, task: &SyncTask) -> Result<bool> {
    let mut conn = pool.acquire().await?;
    update_all_in_tx(&mut conn, task).await
}

/// Persist all ownership fields inside the caller's root-registry transaction.
pub async fn update_all_in_tx(conn: &mut PgConnection, task: &SyncTask) -> Result<bool> {
    update_ownership(conn, task, None).await
}

/// Update ownership fields and replace the recorded local-root identity.
pub async fn update_all_in_tx_with_identity(
    conn: &mut PgConnection,
    task: &SyncTask,
    identity: RootIdentity,
) -> Result<bool> {
    update_ownership(conn, task, Some(identity)).await
}

async fn update_ownership(
    conn: &mut PgConnection,
    task: &SyncTask,
    identity: Option<RootIdentity>,
) -> Result<bool> {
    let (root_dev, root_ino) = identity_columns(identity);
    let n = sqlx::query(
        "UPDATE sync_tasks SET name = $2, account_id = $3, remote_root_id = $4, remote_root_path = $5,
                                local_root = $6, local_root_dev = COALESCE($7, local_root_dev), local_root_ino = COALESCE($8, local_root_ino),
                                delete_budget_config = $9, soft_delete_scans = $10,
                                max_component_bytes = $11, fsync_files = $12, enabled = $13, stop_token=NULL,
                                incremental_cron_expr = $14, sync_options = $15, updated_at = NOW()
         WHERE id = $1 AND ($7 IS NOT NULL OR local_root = $6)",
    )
    .bind(task.id().as_uuid())
    .bind(task.name())
    .bind(task.account_id().as_uuid())
    .bind(task.remote_root_id().as_str())
    .bind(task.remote_root_path().as_str())
    .bind(task.local_root().as_str())
    .bind(root_dev)
    .bind(root_ino)
    .bind(DeleteBudgetJson::from_budget(task.delete_budget()).to_value())
    .bind(i32::try_from(task.soft_delete_scans()).map_err(|_| DbError::invariant("soft_delete_scans exceeds i32"))?)
    .bind(i32::try_from(task.max_component_bytes()).map_err(|_| DbError::invariant("max_component_bytes exceeds i32"))?)
    .bind(task.fsync_files())
    .bind(task.enabled())
    .bind(task.incremental_cron_expr())
    .bind(serde_json::to_value(task.sync_options().params())?)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Only return admission evidence for the exact path being opened.
pub async fn root_identity(pool: &PgPool, id: TaskId, path: &str) -> Result<Option<RootIdentity>> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT local_root_dev, local_root_ino FROM sync_tasks WHERE id = $1 AND local_root = $2",
    )
    .bind(id.as_uuid())
    .bind(path)
    .fetch_optional(pool)
    .await?;
    match row {
        None => Ok(None),
        Some((dev, ino)) => decode_identity(dev.as_deref(), ino.as_deref()),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct RegisteredRoot {
    pub id: uuid::Uuid,
    pub path: String,
    pub identity: Option<RootIdentity>,
}

/// Compare the entire snapshot under the registry lock
/// before committing observations made outside the transaction.
pub async fn roots_with_identities(conn: &mut PgConnection) -> Result<Vec<RegisteredRoot>> {
    type RootRow = (uuid::Uuid, String, Option<String>, Option<String>);
    let rows: Vec<RootRow> = sqlx::query_as(
        "SELECT id, local_root, local_root_dev, local_root_ino FROM sync_tasks ORDER BY id",
    )
    .fetch_all(&mut *conn)
    .await?;
    rows.into_iter()
        .map(|(id, path, dev, ino)| {
            Ok(RegisteredRoot {
                id,
                path,
                identity: decode_identity(dev.as_deref(), ino.as_deref())?,
            })
        })
        .collect()
}

/// Advance the incremental-sync watermark to `until`, **never backwards**:
/// the row is touched only when `until` is strictly newer than the stored
/// value (or nothing is stored yet). Returns whether the watermark moved —
/// `false` means an equal or newer watermark was already persisted (a
/// concurrent or later run won), which is a no-op, not an error. The
/// `user_utime` clock is the netdisk's and only ever moves forward; a stale
/// candidate must not drag the cursor back and re-list already-ingested
/// uploads (database.md §2.4).
pub async fn update_incremental_watermark(
    pool: &PgPool,
    id: TaskId,
    until: OffsetDateTime,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE sync_tasks SET incremental_watermark = $2, updated_at = NOW()
         WHERE id = $1
           AND (incremental_watermark IS NULL OR incremental_watermark < $2)",
    )
    .bind(id.as_uuid())
    .bind(until)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Fetch one task as a domain object.
pub async fn get(pool: &PgPool, id: TaskId) -> Result<Option<SyncTask>> {
    let row: Option<SyncTaskRow> =
        sqlx::query_as(&format!("SELECT {COLUMNS} FROM sync_tasks WHERE id = $1"))
            .bind(id.as_uuid())
            .fetch_optional(pool)
            .await?;
    row.map(SyncTask::try_from).transpose()
}

/// Fetch one task as a raw row (keeps `last_run_seq`).
pub async fn get_row(pool: &PgPool, id: TaskId) -> Result<Option<SyncTaskRow>> {
    sqlx::query_as(&format!("SELECT {COLUMNS} FROM sync_tasks WHERE id = $1"))
        .bind(id.as_uuid())
        .fetch_optional(pool)
        .await
        .map_err(Into::into)
}

/// All tasks, ordered by name.
pub async fn list(pool: &PgPool) -> Result<Vec<SyncTask>> {
    let rows: Vec<SyncTaskRow> =
        sqlx::query_as(&format!("SELECT {COLUMNS} FROM sync_tasks ORDER BY name"))
            .fetch_all(pool)
            .await?;
    rows.into_iter().map(SyncTask::try_from).collect()
}

/// All tasks read from the caller's repeatable-read routing snapshot.
pub async fn list_in_tx(conn: &mut PgConnection) -> Result<Vec<SyncTask>> {
    let rows: Vec<SyncTaskRow> =
        sqlx::query_as(&format!("SELECT {COLUMNS} FROM sync_tasks ORDER BY name"))
            .fetch_all(&mut *conn)
            .await?;
    rows.into_iter().map(SyncTask::try_from).collect()
}

/// All local roots currently in use — the input for the disjointness check when
/// creating or (hypothetically) relocating a task.
pub async fn local_roots(pool: &PgPool) -> Result<Vec<String>> {
    sqlx::query_scalar("SELECT local_root FROM sync_tasks ORDER BY local_root")
        .fetch_all(pool)
        .await
        .map_err(Into::into)
}

/// Validate current lifecycle facts without changing the restored database.
pub async fn verify_lifecycle(pool: &PgPool) -> Result<()> {
    let mut after: Option<uuid::Uuid> = None;
    loop {
        let rows: Vec<SyncTaskRow> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM sync_tasks WHERE ($1::uuid IS NULL OR id>$1) ORDER BY id LIMIT 128"))
            .bind(after).fetch_all(pool).await?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            after = Some(row.id);
            SyncTask::try_from(row)?;
        }
    }
    Ok(())
}

/// Whether the task already owns `media_files`, `sync_runs` or `pending_deletes`
/// rows — the gate that freezes ownership fields (database.md §2.4).
pub async fn has_records(pool: &PgPool, id: TaskId) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM media_files WHERE task_id = $1)
             OR EXISTS (SELECT 1 FROM sync_runs WHERE task_id = $1)
             OR EXISTS (SELECT 1 FROM pending_deletes WHERE task_id = $1)",
    )
    .bind(id.as_uuid())
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

/// Stop new work and signal existing executors. The token is invalidated by
/// any configuration edit. This operation never marks a live run finished.
pub async fn request_stop(pool: &PgPool, task: TaskId, token: uuid::Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(crate::lock::lock_key(
            crate::LockDomain::LibraryAdmission,
            uuid::Uuid::nil(),
        ))
        .execute(&mut *tx)
        .await?;
    let id = task.as_uuid();
    if sqlx::query("UPDATE sync_tasks SET enabled=false,stop_token=$2,updated_at=now() WHERE id=$1")
        .bind(id)
        .bind(token)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 0
    {
        return Ok(false);
    }
    sqlx::query("UPDATE library_requests SET cancel_requested=true,retry_after=now(),updated_at=now() WHERE task_id=$1 AND status IN ('waiting','running')").bind(id).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE sync_runs SET cancel_requested=true WHERE task_id=$1 AND finished_at IS NULL",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Result of a guarded removal. A conflict never releases a root.
pub enum Removal {
    Missing,
    Waiting,
    Blocked(&'static str),
    Deleted,
}

/// Caller holds the SyncTask session lock through commit. Serialize with admission
/// and root registration, then pin the exact task generation and its children.
pub async fn remove(pool: &PgPool, task: TaskId, stop: Option<uuid::Uuid>) -> Result<Removal> {
    let id = task.as_uuid();
    // The caller holds the task lock. Validate any disposition through the
    // organizer domain before releasing completed claims.
    if super::organizer_executions::blocks_task(pool, id).await? {
        return Ok(Removal::Blocked("请先完成整理或核对未决操作"));
    }
    let mut tx = pool.begin().await?;
    for domain in [
        crate::LockDomain::LibraryAdmission,
        crate::LockDomain::SyncRoots,
    ] {
        let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
            .bind(crate::lock::lock_key(domain, uuid::Uuid::nil()))
            .fetch_one(&mut *tx)
            .await?;
        if !locked {
            return Ok(Removal::Blocked("入库或目录登记正在进行，请稍后重试"));
        }
    }
    let Some((generation, token)) = sqlx::query_as::<_, (i64, Option<uuid::Uuid>)>(
        "SELECT library_generation,stop_token FROM sync_tasks WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Removal::Missing);
    };
    if stop.is_some() && stop != token {
        return Ok(Removal::Blocked("停止期间任务已变更，请核对后重试"));
    }
    if token.is_some() {
        // Only standalone runs can settle here. Durable requests own their
        // cancellation protocol and must finish it before their rows disappear.
        sqlx::query("UPDATE sync_runs r SET status='CANCELLED',finished_at=now(),bfs_checkpoint=NULL WHERE task_id=$1 AND cancel_requested AND status IN ('RUNNING','PAUSED_COOLDOWN') AND NOT EXISTS(SELECT FROM library_requests q WHERE q.id=r.id) AND NOT EXISTS(SELECT FROM organizer_sync_requests o WHERE o.id=r.id)").bind(id).execute(&mut *tx).await?;
    }
    let blocker:Option<String>=sqlx::query_scalar("SELECT CASE
        WHEN EXISTS(SELECT 1 FROM sync_tasks WHERE source_task_id=$1) THEN 'outputs'
        WHEN EXISTS(SELECT 1 FROM library_requests WHERE task_id=$1 AND status NOT IN ('succeeded','failed','cancelled'))
          OR EXISTS(SELECT 1 FROM sync_runs WHERE task_id=$1 AND (finished_at IS NULL OR status IN ('RUNNING','PAUSED_COOLDOWN'))) THEN 'work'
        WHEN EXISTS(SELECT 1 FROM media_files WHERE task_id=$1 AND status IN ('WRITING','MOVING')) THEN 'intent'
        WHEN EXISTS(SELECT 1 FROM pending_deletes WHERE task_id=$1 AND resolution='PENDING')
          OR EXISTS(SELECT 1 FROM media_files WHERE task_id=$1 AND status='DELETE_FROZEN') THEN 'pending'
        WHEN EXISTS(SELECT 1 FROM organizer_task_claims c JOIN organizer_executions e ON e.id=c.execution_id
                   WHERE c.task_id=$1 AND e.status<>'COMPLETED' AND NOT EXISTS(SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=e.id))
          OR EXISTS(SELECT 1 FROM organizer_sync_requests WHERE task_id=$1 AND status IN ('PENDING','NEEDS_REVIEW')) THEN 'organizer'
        WHEN EXISTS(SELECT 1 FROM media_refresh_intents WHERE task_id=$1 AND sending_generation IS NOT NULL) THEN 'refresh'
        END").bind(id).fetch_one(&mut *tx).await?;
    if let Some(reason) = blocker {
        if reason == "work" && stop.is_some() {
            return Ok(Removal::Waiting);
        }
        return Ok(Removal::Blocked(match reason.as_str() {
            "outputs" => "请先删除依赖该目录的独立输出",
            "work" => "请取消或处理未完成的入库请求，并等待运行结算",
            "intent" => "请先恢复并核对未完成的写入或移动",
            "pending" => "请先处理待确认的删除提案",
            "organizer" => "请先完成整理交接或处理待复核项",
            _ => "请等待媒体库刷新结束",
        }));
    }
    // Preserve immutable organizer bindings and their terminal result. Only the
    // live references are released, so the handoff cannot be scheduled again.
    for statement in [
        "UPDATE organizer_sync_requests q SET archived_result=r.status FROM sync_runs r WHERE q.task_id=$1 AND q.sync_run_id=r.id AND r.task_id=$1 AND q.status='ACCEPTED' AND r.finished_at IS NOT NULL",
        "DELETE FROM organizer_task_claims WHERE task_id=$1",
        "DELETE FROM task_event_jobs WHERE task_id=$1",
        "DELETE FROM library_request_retries WHERE task_id=$1",
        "DELETE FROM library_cron_cursors WHERE task_id=$1",
        "DELETE FROM library_coverage WHERE task_id=$1",
        "DELETE FROM library_missing WHERE media_file_id IN (SELECT id FROM media_files WHERE task_id=$1)",
        "DELETE FROM library_subtree_members WHERE review_id IN (SELECT s.id FROM library_subtree_reviews s JOIN library_requests r ON r.id=s.request_id WHERE r.task_id=$1)",
        "DELETE FROM library_subtree_reviews WHERE request_id IN (SELECT id FROM library_requests WHERE task_id=$1)",
        "DELETE FROM library_observation_objects WHERE request_id IN (SELECT id FROM library_requests WHERE task_id=$1)",
        "DELETE FROM library_observations WHERE request_id IN (SELECT id FROM library_requests WHERE task_id=$1)",
        "DELETE FROM library_requests WHERE task_id=$1",
        "DELETE FROM library_clients WHERE task_id=$1",
        "DELETE FROM pending_deletes WHERE task_id=$1",
    ] {
        sqlx::query(statement).bind(id).execute(&mut *tx).await?;
    }
    let deleted = sqlx::query("DELETE FROM sync_tasks WHERE id=$1 AND library_generation=$2")
        .bind(id)
        .bind(generation)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() != 1 {
        return Err(DbError::invariant("task changed during removal"));
    }
    tx.commit().await?;
    Ok(Removal::Deleted)
}

/// Tasks belonging to an account.
pub async fn list_for_account(pool: &PgPool, account_id: AccountId) -> Result<Vec<SyncTask>> {
    let rows: Vec<SyncTaskRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM sync_tasks WHERE account_id = $1 ORDER BY name"
    ))
    .bind(account_id.as_uuid())
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(SyncTask::try_from).collect()
}

/// Rebuild a domain task from a row while keeping `last_run_seq` out of the
/// entity — exposed for callers that need both.
pub fn to_domain(row: SyncTaskRow) -> Result<(SyncTask, u64)> {
    let seq = u64::try_from(row.last_run_seq)
        .map_err(|_| DbError::invariant("last_run_seq is negative"))?;
    Ok((SyncTask::try_from(row)?, seq))
}

pub async fn outputs(pool: &PgPool, source: TaskId) -> Result<Vec<uuid::Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM sync_tasks WHERE source_task_id=$1 AND enabled ORDER BY id",
    )
    .bind(source.as_uuid())
    .fetch_all(pool)
    .await?)
}

/// Only failed fan-out needs scope storage. Keep at most 64 distinct video parents;
/// missing or ambiguous directory identities require a manual review.
pub async fn record_output_gap(
    pool: &PgPool,
    id: TaskId,
    run: vane_core::ids::SyncRunId,
) -> Result<()> {
    sqlx::query("WITH parents AS (
        SELECT DISTINCT regexp_replace(i.remote_rel_path,'(^|/)[^/]+$','') AS path
        FROM sync_run_items i WHERE i.sync_run_id=$2 AND i.file_category='VIDEO' LIMIT 65
    ), dirs AS (
        SELECT p.path, CASE WHEN p.path='' THEN s.remote_root_id
            WHEN p.path=r.scope_path AND r.requested_target_id IS NOT NULL THEN r.requested_target_id
            ELSE (SELECT CASE WHEN count(*)=1 THEN min(d.dir_id) END FROM cloud_dirs d
                 WHERE d.task_id=s.id AND d.remote_rel_path=p.path) END AS dir
        FROM parents p CROSS JOIN sync_runs r JOIN sync_tasks s ON s.id=r.task_id WHERE r.id=$2
    ), scope AS (
        SELECT CASE WHEN count(*)<=64 AND bool_and(dir IS NOT NULL) THEN jsonb_object_agg(path,dir::text) END AS paths FROM dirs
    )
    UPDATE sync_tasks t SET needs_output_catchup=true,catchup_at=clock_timestamp(),updated_at=now(),
        catchup_dirs=CASE WHEN NOT needs_output_catchup THEN scope.paths
            WHEN (SELECT count(*) FROM jsonb_object_keys(t.catchup_dirs || scope.paths))<=64
            THEN t.catchup_dirs || scope.paths END
        FROM scope WHERE t.id=$1 AND t.source_task_id=(SELECT task_id FROM sync_runs WHERE id=$2)
        AND EXISTS(SELECT FROM parents)")
        .bind(id.as_uuid()).bind(run.as_uuid()).execute(pool).await?;
    Ok(())
}

/// Whether this enabled, active independent output currently awaits catchup.
pub async fn needs_output_catchup(pool: &PgPool, id: TaskId) -> Result<bool> {
    let due: Option<bool> = sqlx::query_scalar(
        "SELECT needs_output_catchup FROM sync_tasks \
         WHERE id=$1 AND source_task_id IS NOT NULL AND enabled",
    )
    .bind(id.as_uuid())
    .fetch_optional(pool)
    .await?;
    Ok(due.unwrap_or(false))
}

/// One proven directory per output per pass. Unknown scopes never enter the queue.
pub async fn outputs_needing_catchup(
    pool: &PgPool,
    limit: i64,
) -> Result<Vec<(uuid::Uuid, String, String)>> {
    Ok(sqlx::query_as(
        "SELECT t.id,d.key,d.value FROM sync_tasks t
        JOIN accounts a ON a.id=t.account_id AND a.status='ACTIVE'
        CROSS JOIN LATERAL (SELECT key,value FROM jsonb_each_text(t.catchup_dirs) LIMIT 1) d
        WHERE t.source_task_id IS NOT NULL AND t.enabled AND t.needs_output_catchup
        AND NOT EXISTS(SELECT FROM library_requests r WHERE r.task_id=t.id AND r.status IN ('waiting','running','needs_review'))
        ORDER BY t.updated_at,t.id LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?)
}
