//! `pending_deletes` repository — the delete-budget approval queue.

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::{
    enums::{FileCategory, PendingDeleteResolution},
    ids::{PendingDeleteId, TaskId},
};

use crate::{error::Result, rows::PendingDeleteRow};

const COLUMNS: &str =
    "id, task_id, sync_run_id, sync_run_seq, media_file_id, expected_row_version, file_id,
    file_category, local_root_snapshot, local_rel_path, resolution, resolved_at";

/// One file to freeze (snapshot fields per database.md §2.9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreezeRequest {
    pub sync_run_id: Uuid,
    pub sync_run_seq: u64,
    pub media_file_id: Uuid,
    pub expected_row_version: u64,
    pub file_id: String,
    pub file_category: FileCategory,
    pub local_root_snapshot: String,
    pub local_rel_path: String,
}

/// Batch-insert `PENDING` rows with one `UNNEST` statement. A file already in
/// the queue is skipped via the partial unique index
/// `uq_pending_deletes_active_file` (the predicate literal must match it).
/// Returns rows inserted.
/// Conflict target for `freeze_many`; the `'PENDING'` literal must match
/// `uq_pending_deletes_active_file`'s partial predicate exactly (checked by
/// `tests/literals.rs` against [`FREEZE_SQL`]).
pub const PENDING_CONFLICT_CLAUSE: &str =
    "ON CONFLICT (media_file_id) WHERE resolution = 'PENDING' DO NOTHING";

/// Batch freeze statement. `'PENDING'` is the only status literal in repository
/// SQL besides the hot path — it must stay a literal to target the partial index.
pub const FREEZE_SQL: &str = "INSERT INTO pending_deletes (task_id, sync_run_id, sync_run_seq, media_file_id, expected_row_version,
                                      file_id, file_category, local_root_snapshot, local_rel_path, resolution)
         SELECT $1, f.sync_run_id, f.sync_run_seq, f.media_file_id, f.expected_row_version,
                f.file_id, f.file_category, f.local_root_snapshot, f.local_rel_path, $10
         FROM UNNEST($2::uuid[], $3::bigint[], $4::uuid[], $5::bigint[], $6::varchar[], $7::varchar[], $8::text[], $9::text[])
              AS f(sync_run_id, sync_run_seq, media_file_id, expected_row_version, file_id, file_category, local_root_snapshot, local_rel_path)
         ON CONFLICT (media_file_id) WHERE resolution = 'PENDING' DO NOTHING";

pub async fn freeze_many(pool: &PgPool, task_id: TaskId, reqs: &[FreezeRequest]) -> Result<u64> {
    if reqs.is_empty() {
        return Ok(0);
    }
    let run_ids: Vec<Uuid> = reqs.iter().map(|r| r.sync_run_id).collect();
    let run_seqs: Vec<i64> = reqs
        .iter()
        .map(|r| {
            i64::try_from(r.sync_run_seq)
                .map_err(|_| crate::error::DbError::invariant("sync_run_seq exceeds i64"))
        })
        .collect::<Result<_>>()?;
    let file_row_ids: Vec<Uuid> = reqs.iter().map(|r| r.media_file_id).collect();
    let versions: Vec<i64> = reqs
        .iter()
        .map(|r| {
            i64::try_from(r.expected_row_version)
                .map_err(|_| crate::error::DbError::invariant("row_version exceeds i64"))
        })
        .collect::<Result<_>>()?;
    let file_ids: Vec<String> = reqs.iter().map(|r| r.file_id.clone()).collect();
    let categories: Vec<String> = reqs
        .iter()
        .map(|r| r.file_category.as_str().to_owned())
        .collect();
    let roots: Vec<String> = reqs.iter().map(|r| r.local_root_snapshot.clone()).collect();
    let paths: Vec<String> = reqs.iter().map(|r| r.local_rel_path.clone()).collect();
    let n = sqlx::query(FREEZE_SQL)
        .bind(task_id.as_uuid())
        .bind(&run_ids)
        .bind(&run_seqs)
        .bind(&file_row_ids)
        .bind(&versions)
        .bind(&file_ids)
        .bind(&categories)
        .bind(&roots)
        .bind(&paths)
        .bind(PendingDeleteResolution::Pending.as_str())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n)
}

/// Every entry (any resolution) ever created for a media file, oldest first.
pub async fn list_for_file(pool: &PgPool, media_file_id: Uuid) -> Result<Vec<PendingDeleteRow>> {
    sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM pending_deletes WHERE media_file_id = $1 ORDER BY created_at, id"
    ))
    .bind(media_file_id)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Fetch one entry by id.
pub async fn get(pool: &PgPool, id: PendingDeleteId) -> Result<Option<PendingDeleteRow>> {
    sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM pending_deletes WHERE id = $1"
    ))
    .bind(id.as_uuid())
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

/// Pending approvals of a task, oldest first.
pub async fn list_pending(pool: &PgPool, task_id: TaskId) -> Result<Vec<PendingDeleteRow>> {
    sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM pending_deletes WHERE task_id = $1 AND resolution = $2 ORDER BY created_at, id"
    ))
    .bind(task_id.as_uuid())
    .bind(PendingDeleteResolution::Pending.as_str())
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Resolve one entry; returns `false` when it was no longer `PENDING`.
pub async fn resolve(
    pool: &PgPool,
    id: PendingDeleteId,
    resolution: PendingDeleteResolution,
    now: OffsetDateTime,
) -> Result<bool> {
    let n = sqlx::query("UPDATE pending_deletes SET resolution = $2, resolved_at = $3 WHERE id = $1 AND resolution = $4")
        .bind(id.as_uuid())
        .bind(resolution.as_str())
        .bind(now)
        .bind(PendingDeleteResolution::Pending.as_str())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Resolve every pending entry of a run (e.g. bulk reject); returns rows updated.
pub async fn resolve_run(
    pool: &PgPool,
    sync_run_id: Uuid,
    resolution: PendingDeleteResolution,
    now: OffsetDateTime,
) -> Result<u64> {
    let n = sqlx::query("UPDATE pending_deletes SET resolution = $2, resolved_at = $3 WHERE sync_run_id = $1 AND resolution = $4")
        .bind(sync_run_id)
        .bind(resolution.as_str())
        .bind(now)
        .bind(PendingDeleteResolution::Pending.as_str())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n)
}

/// Auto-cancel a file's pending entry when it reappeared remotely (§4.3).
pub async fn cancel_for_file(
    pool: &PgPool,
    media_file_id: Uuid,
    now: OffsetDateTime,
) -> Result<bool> {
    let n = sqlx::query("UPDATE pending_deletes SET resolution = $2, resolved_at = $3 WHERE media_file_id = $1 AND resolution = $4")
        .bind(media_file_id)
        .bind(PendingDeleteResolution::AutoCancelledReappeared.as_str())
        .bind(now)
        .bind(PendingDeleteResolution::Pending.as_str())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}
