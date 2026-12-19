//! `cloud_dirs` repository (remote directory snapshot).

use sqlx::PgPool;
use time::OffsetDateTime;
use vane_core::ids::TaskId;

use crate::{error::Result, rows::CloudDirRecord, rows::CloudDirRow};

/// Batch-upsert directory records with one `UNNEST` statement (docs/database.md).
/// `ON CONFLICT (task_id, dir_id)` refreshes parent, path, mtime and `last_seen_run_seq`.
pub async fn upsert_many<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    task_id: TaskId,
    run_seq: u64,
    dirs: &[CloudDirRecord],
) -> Result<u64> {
    if dirs.is_empty() {
        return Ok(0);
    }
    let dir_ids: Vec<String> = dirs.iter().map(|d| d.dir_id.clone()).collect();
    let parents: Vec<Option<String>> = dirs.iter().map(|d| d.parent_dir_id.clone()).collect();
    let paths: Vec<String> = dirs.iter().map(|d| d.remote_rel_path.clone()).collect();
    let mtimes: Vec<Option<OffsetDateTime>> = dirs.iter().map(|d| d.remote_mtime).collect();
    let n = sqlx::query(
        "INSERT INTO cloud_dirs (task_id, dir_id, parent_dir_id, remote_rel_path, remote_mtime, last_seen_run_seq)
         SELECT $1, d.dir_id, d.parent_dir_id, d.remote_rel_path, d.remote_mtime, $3
         FROM UNNEST($2::varchar[], $4::varchar[], $5::text[], $6::timestamptz[])
              AS d(dir_id, parent_dir_id, remote_rel_path, remote_mtime)
         ON CONFLICT (task_id, dir_id) DO UPDATE SET
            parent_dir_id     = EXCLUDED.parent_dir_id,
            remote_rel_path   = EXCLUDED.remote_rel_path,
            remote_mtime      = EXCLUDED.remote_mtime,
            last_seen_run_seq = EXCLUDED.last_seen_run_seq,
            updated_at        = NOW()",
    )
    .bind(task_id.as_uuid())
    .bind(&dir_ids)
    .bind(i64::try_from(run_seq).map_err(|_| crate::error::DbError::invariant("run_seq exceeds i64"))?)
    .bind(&parents)
    .bind(&paths)
    .bind(&mtimes)
    .execute(executor)
    .await?
    .rows_affected();
    Ok(n)
}

/// Directories of a task that have **not** been seen in `run_seq` (stale snapshot rows).
pub async fn stale_before(
    pool: &PgPool,
    task_id: TaskId,
    run_seq: u64,
) -> Result<Vec<CloudDirRow>> {
    sqlx::query_as::<_, CloudDirRow>("SELECT id, task_id, dir_id, parent_dir_id, remote_rel_path, remote_mtime, last_seen_run_seq FROM cloud_dirs WHERE task_id = $1 AND last_seen_run_seq < $2 ORDER BY remote_rel_path")
        .bind(task_id.as_uuid())
        .bind(i64::try_from(run_seq).map_err(|_| crate::error::DbError::invariant("run_seq exceeds i64"))?)
        .fetch_all(pool)
        .await
        .map_err(Into::into)
}

/// Delete snapshot rows not seen since `run_seq`; returns rows removed.
pub async fn prune_before(pool: &PgPool, task_id: TaskId, run_seq: u64) -> Result<u64> {
    let n = sqlx::query("DELETE FROM cloud_dirs WHERE task_id = $1 AND last_seen_run_seq < $2")
        .bind(task_id.as_uuid())
        .bind(
            i64::try_from(run_seq)
                .map_err(|_| crate::error::DbError::invariant("run_seq exceeds i64"))?,
        )
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n)
}

/// Directory id of a remote relative directory path (e.g. to list a file's
/// parent when no `sha1` is available for the remote recheck).
pub async fn by_rel_path(
    pool: &PgPool,
    task_id: TaskId,
    remote_rel_path: &str,
) -> Result<Option<CloudDirRow>> {
    sqlx::query_as::<_, CloudDirRow>("SELECT id, task_id, dir_id, parent_dir_id, remote_rel_path, remote_mtime, last_seen_run_seq FROM cloud_dirs WHERE task_id = $1 AND remote_rel_path = $2 ORDER BY last_seen_run_seq DESC, updated_at DESC, id DESC LIMIT 1")
        .bind(task_id.as_uuid())
        .bind(remote_rel_path)
        .fetch_optional(pool)
        .await
        .map_err(Into::into)
}

/// Relative path of a known directory id — the incremental sync's
/// `pid -> remote_rel_path` lookup (architecture.md §6.1).
pub async fn by_dir_id(
    pool: &PgPool,
    task_id: TaskId,
    dir_id: &str,
) -> Result<Option<CloudDirRow>> {
    sqlx::query_as::<_, CloudDirRow>("SELECT id, task_id, dir_id, parent_dir_id, remote_rel_path, remote_mtime, last_seen_run_seq FROM cloud_dirs WHERE task_id = $1 AND dir_id = $2")
        .bind(task_id.as_uuid())
        .bind(dir_id)
        .fetch_optional(pool)
        .await
        .map_err(Into::into)
}

/// Prune only the completely listed, explicitly selected directory subtree.
pub async fn prune_scope(pool: &PgPool, task: TaskId, seq: u64, scope: &str) -> Result<u64> {
    Ok(sqlx::query("DELETE FROM cloud_dirs WHERE task_id=$1 AND last_seen_run_seq<$2 AND ($3='' OR remote_rel_path=$3 OR starts_with(remote_rel_path, $3 || '/'))")
        .bind(task.as_uuid()).bind(i64::try_from(seq).map_err(|_| crate::DbError::invariant("sequence overflow"))?).bind(scope)
        .execute(pool).await?.rows_affected())
}
