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

const COLUMNS: &str = "source_task_id, id, name, account_id, remote_root_id, remote_root_path, local_root, local_root_dev, local_root_ino, last_run_seq, delete_budget_config, soft_delete_scans, max_component_bytes, fsync_files, sync_options, enabled, incremental_watermark, incremental_cron_expr, retired_at";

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
    if task.retired_at().is_some() {
        return Err(DbError::invariant(
            "retired task cannot be inserted as active",
        ));
    }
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
                               max_component_bytes = $5, fsync_files = $6, enabled = $7,
                               incremental_cron_expr = $8, sync_options = $9, updated_at = NOW()
         WHERE id = $1 AND retired_at IS NULL",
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
                                max_component_bytes = $11, fsync_files = $12, enabled = $13,
                                incremental_cron_expr = $14, sync_options = $15, updated_at = NOW()
         WHERE id = $1 AND retired_at IS NULL AND ($7 IS NOT NULL OR local_root = $6)",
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
    pub retired: bool,
}

/// Include retired owners. Compare the entire snapshot under the registry lock
/// before committing observations made outside the transaction.
pub async fn roots_with_identities(conn: &mut PgConnection) -> Result<Vec<RegisteredRoot>> {
    type RootRow = (uuid::Uuid, String, Option<String>, Option<String>, bool);
    let rows: Vec<RootRow> = sqlx::query_as(
        "SELECT id, local_root, local_root_dev, local_root_ino, retired_at IS NOT NULL FROM sync_tasks ORDER BY id",
    )
    .fetch_all(&mut *conn)
    .await?;
    rows.into_iter()
        .map(|(id, path, dev, ino, retired)| {
            Ok(RegisteredRoot {
                id,
                path,
                identity: decode_identity(dev.as_deref(), ino.as_deref())?,
                retired,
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
    let rows: Vec<SyncTaskRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM sync_tasks WHERE retired_at IS NULL ORDER BY name"
    ))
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

/// Daily listings exclude retirement; history is explicitly bounded by identity.
pub async fn retired_page(pool: &PgPool, after: Option<uuid::Uuid>) -> Result<Vec<SyncTaskRow>> {
    Ok(sqlx::query_as(&format!("SELECT {COLUMNS} FROM sync_tasks WHERE retired_at IS NOT NULL AND ($1::uuid IS NULL OR id>$1) ORDER BY id LIMIT 101"))
        .bind(after).fetch_all(pool).await?)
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
    let invalid: bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sync_tasks t WHERE t.retired_at IS NOT NULL AND (
        EXISTS(SELECT 1 FROM library_clients c WHERE c.task_id=t.id AND c.enabled) OR
        EXISTS(SELECT 1 FROM library_requests q WHERE q.task_id=t.id AND q.status NOT IN ('succeeded','failed','cancelled') AND NOT q.cancel_requested) OR
        EXISTS(SELECT 1 FROM sync_runs r WHERE r.task_id=t.id AND r.finished_at IS NULL AND NOT r.cancel_requested)))")
        .fetch_one(pool).await?;
    if invalid {
        return Err(DbError::invariant("invalid retired task admission state"));
    }
    Ok(())
}

/// Caller holds SyncTask's session lock. Admission, cancellation and retirement
/// commit together; unresolved local and organizer effects are never discarded.
pub async fn retire(pool: &PgPool, id: TaskId) -> Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(crate::lock::lock_key(
            crate::LockDomain::LibraryAdmission,
            uuid::Uuid::nil(),
        ))
        .execute(&mut *tx)
        .await?;
    let row: Option<SyncTaskRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM sync_tasks WHERE id=$1 FOR UPDATE"
    ))
    .bind(id.as_uuid())
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let task = SyncTask::try_from(row)?;
    if task.retired_at().is_none() {
        sqlx::query(
            "UPDATE sync_tasks SET enabled=false,needs_output_catchup=false,retired_at=now(),updated_at=now() WHERE id=$1",
        )
        .bind(id.as_uuid())
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE library_clients SET enabled=false WHERE task_id=$1")
            .bind(id.as_uuid())
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE library_requests SET cancel_requested=true,retry_after=now(),updated_at=now() WHERE task_id=$1 AND status NOT IN ('succeeded','failed','cancelled')")
            .bind(id.as_uuid()).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE sync_runs SET cancel_requested=true WHERE task_id=$1 AND finished_at IS NULL",
        )
        .bind(id.as_uuid())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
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

/// Delete a task. `media_files`, `cloud_dirs`, `sync_runs`, `pending_deletes`
/// and bindings cascade in the same statement — including `pending_deletes`
/// that still reference a run (`ON DELETE RESTRICT` is evaluated at statement
/// end, after the task's own cascade has removed them). Local files on disk are
/// **not** touched by the database; the caller decides. Unresolved (`PENDING`)
/// delete proposals are discarded with the task.
pub async fn delete(pool: &PgPool, id: TaskId) -> Result<bool> {
    let n = sqlx::query("DELETE FROM sync_tasks WHERE id = $1")
        .bind(id.as_uuid())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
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
    Ok(sqlx::query_scalar("SELECT id FROM sync_tasks WHERE source_task_id=$1 AND enabled AND retired_at IS NULL ORDER BY id").bind(source.as_uuid()).fetch_all(pool).await?)
}

/// Record that an independent STRM output was skipped while busy and needs an
/// automatic incremental catchup run once its task lock is free.
pub async fn mark_output_catchup(pool: &PgPool, id: TaskId) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE sync_tasks SET needs_output_catchup=true,updated_at=now() \
         WHERE id=$1 AND source_task_id IS NOT NULL AND retired_at IS NULL",
    )
    .bind(id.as_uuid())
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Clear the pending catchup flag for an independent STRM output.
pub async fn clear_output_catchup(pool: &PgPool, id: TaskId) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE sync_tasks SET needs_output_catchup=false,updated_at=now() \
         WHERE id=$1 AND needs_output_catchup",
    )
    .bind(id.as_uuid())
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Whether this enabled, active independent output currently awaits catchup.
pub async fn needs_output_catchup(pool: &PgPool, id: TaskId) -> Result<bool> {
    let due: Option<bool> = sqlx::query_scalar(
        "SELECT needs_output_catchup FROM sync_tasks \
         WHERE id=$1 AND source_task_id IS NOT NULL AND enabled AND retired_at IS NULL",
    )
    .bind(id.as_uuid())
    .fetch_optional(pool)
    .await?;
    Ok(due.unwrap_or(false))
}

/// Independent outputs awaiting automatic incremental catchup, bounded per tick.
pub async fn outputs_needing_catchup(pool: &PgPool, limit: i64) -> Result<Vec<uuid::Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM sync_tasks \
         WHERE source_task_id IS NOT NULL AND enabled AND retired_at IS NULL AND needs_output_catchup \
         ORDER BY id LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?)
}
