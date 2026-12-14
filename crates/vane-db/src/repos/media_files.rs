//! `media_files` repository — the managed-file main table and the playback hot path.

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::{
    enums::DriverKind,
    ids::{MediaFileId, MediaServerId, PlayKey, Sha1Hex, SyncRunId, TaskId},
};
use vane_library::enums::PendingDeleteResolution;
use vane_library::{
    entity::MediaFile,
    enums::{FileCategory, FileStatus},
};

use crate::{
    error::{DbError, Result},
    rows::{MediaFileRow, ResolveHit},
};

const COLUMNS: &str =
    "id, task_id, account_id, driver_kind, file_id, play_key, file_category, remote_rel_path,
    local_rel_path, pending_target_path, size_bytes, sha1, remote_mtime, status, row_version,
    delete_protected, last_seen_run_seq, last_seen_at";

/// Literal, case-insensitive path / remote-ID search with UUID keyset pagination.
/// No filesystem or provider calls are made by the catalog.
#[derive(Default)]
pub struct CatalogFilter<'a> {
    pub task: Option<TaskId>,
    pub status: Option<FileStatus>,
    pub statuses: Vec<FileStatus>,
    pub category: Option<FileCategory>,
    pub query: &'a str,
    pub after: Option<Uuid>,
}

pub async fn catalog_page(
    pool: &PgPool,
    filter: &CatalogFilter<'_>,
    limit: i64,
) -> Result<Vec<MediaFile>> {
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files
         WHERE ($1::uuid IS NULL OR task_id = $1)
           AND (cardinality($2::varchar[]) = 0 OR status = ANY($2))
           AND ($3::varchar IS NULL OR file_category = $3)
           AND ($4 = '' OR strpos(lower(remote_rel_path), lower($4)) > 0
             OR strpos(lower(coalesce(local_rel_path, '')), lower($4)) > 0
             OR strpos(lower(coalesce(pending_target_path, '')), lower($4)) > 0
             OR strpos(file_id, $4) > 0)
           AND ($5::uuid IS NULL OR id > $5)
         ORDER BY id LIMIT $6"
    ))
    .bind(filter.task.map(|id| id.as_uuid()))
    .bind(
        filter
            .status
            .into_iter()
            .chain(filter.statuses.iter().copied())
            .map(FileStatus::as_str)
            .collect::<Vec<_>>(),
    )
    .bind(filter.category.map(FileCategory::as_str))
    .bind(filter.query)
    .bind(filter.after)
    .bind(limit.clamp(1, 201))
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(MediaFile::try_from).collect()
}

fn i64_from_u64(field: &str, v: u64) -> Result<i64> {
    i64::try_from(v).map_err(|_| DbError::invariant(format!("{field} exceeds i64")))
}

/// Insert a row (typically a `WRITING` write-ahead intent).
pub async fn insert(pool: &PgPool, file: &MediaFile) -> Result<MediaFileRow> {
    sqlx::query_as::<_, MediaFileRow>(&format!(
        "INSERT INTO media_files (id, task_id, account_id, driver_kind, file_id, play_key, file_category,
                                   remote_rel_path, local_rel_path, pending_target_path, size_bytes, sha1,
                                   remote_mtime, status, row_version, delete_protected,
                                   last_seen_run_seq, last_seen_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)
         RETURNING {COLUMNS}"
    ))
    .bind(file.id().as_uuid())
    .bind(file.task_id().as_uuid())
    .bind(file.account_id().as_uuid())
    .bind(file.driver_kind().as_str())
    .bind(file.file_id().as_str())
    .bind(file.play_key().map(|k| k.as_str()))
    .bind(file.category().as_str())
    .bind(file.remote_rel_path())
    .bind(file.local_rel_path())
    .bind(file.pending_target_path())
    .bind(i64_from_u64("size_bytes", file.size_bytes())?)
    .bind(file.sha1().map(|s| s.as_str()))
    .bind(file.remote_mtime())
    .bind(file.status().as_str())
    .bind(i64_from_u64("row_version", file.row_version())?)
    .bind(file.delete_protected())
    .bind(i64_from_u64("last_seen_run_seq", file.last_seen_run_seq())?)
    .bind(file.last_seen_at())
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

/// Fetch one file as a domain object.
pub async fn get(pool: &PgPool, id: MediaFileId) -> Result<Option<MediaFile>> {
    let row: Option<MediaFileRow> =
        sqlx::query_as(&format!("SELECT {COLUMNS} FROM media_files WHERE id = $1"))
            .bind(id.as_uuid())
            .fetch_optional(pool)
            .await?;
    row.map(MediaFile::try_from).transpose()
}

/// Fetch one file by `(task_id, file_id)` — the sync engine's identity lookup.
pub async fn get_by_file_id(
    pool: &PgPool,
    task_id: TaskId,
    file_id: &str,
) -> Result<Option<MediaFile>> {
    let row: Option<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files WHERE task_id = $1 AND file_id = $2"
    ))
    .bind(task_id.as_uuid())
    .bind(file_id)
    .fetch_optional(pool)
    .await?;
    row.map(MediaFile::try_from).transpose()
}

/// Live (non-`DELETED`) rows of a task with the given play key — move matching.
pub async fn find_by_play_key(
    pool: &PgPool,
    task_id: TaskId,
    play_key: &PlayKey,
) -> Result<Vec<MediaFile>> {
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files WHERE task_id = $1 AND play_key = $2 AND status <> $3 ORDER BY id"
    ))
    .bind(task_id.as_uuid())
    .bind(play_key.as_str())
    .bind(FileStatus::Deleted.as_str())
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(MediaFile::try_from).collect()
}

/// Live rows matching a content fingerprint — move matching by `(sha1, size)`.
pub async fn find_by_sha1(
    pool: &PgPool,
    task_id: TaskId,
    sha1: &Sha1Hex,
    size_bytes: u64,
) -> Result<Vec<MediaFile>> {
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files WHERE task_id = $1 AND sha1 = $2 AND size_bytes = $3 AND status <> $4 ORDER BY id"
    ))
    .bind(task_id.as_uuid())
    .bind(sha1.as_str())
    .bind(i64_from_u64("size_bytes", size_bytes)?)
    .bind(FileStatus::Deleted.as_str())
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(MediaFile::try_from).collect()
}

/// Rows of a task in a given status.
pub async fn list_by_status(
    pool: &PgPool,
    task_id: TaskId,
    status: FileStatus,
) -> Result<Vec<MediaFile>> {
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files WHERE task_id = $1 AND status = $2 ORDER BY id"
    ))
    .bind(task_id.as_uuid())
    .bind(status.as_str())
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(MediaFile::try_from).collect()
}

/// A bounded keyset page of rows requiring operator attention.
pub async fn conflict_page(
    pool: &PgPool,
    task: TaskId,
    after: Option<uuid::Uuid>,
    limit: i64,
) -> Result<Vec<MediaFile>> {
    let statuses = [
        FileStatus::ConflictCreate,
        FileStatus::ConflictMove,
        FileStatus::DeleteFrozen,
    ]
    .map(FileStatus::as_str);
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files
         WHERE task_id = $1 AND status = ANY($2::varchar[])
           AND ($3::uuid IS NULL OR id > $3) ORDER BY id LIMIT $4"
    ))
    .bind(task.as_uuid())
    .bind(statuses.as_slice())
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(MediaFile::try_from).collect()
}

/// Current operator backlog across all tasks, from one statement snapshot.
#[derive(sqlx::FromRow)]
pub struct Backlog {
    pub conflict_create: i64,
    pub conflict_move: i64,
    pub pending: i64,
}

pub async fn backlog(pool: &PgPool) -> Result<Backlog> {
    Ok(sqlx::query_as(
        "SELECT count(*) FILTER (WHERE status = $1) AS conflict_create,
                count(*) FILTER (WHERE status = $2) AS conflict_move,
                (SELECT count(*) FROM pending_deletes WHERE resolution = $3) AS pending
         FROM media_files WHERE status IN ($1, $2)",
    )
    .bind(FileStatus::ConflictCreate.as_str())
    .bind(FileStatus::ConflictMove.as_str())
    .bind(PendingDeleteResolution::Pending.as_str())
    .fetch_one(pool)
    .await?)
}

pub use vane_library::materialize::FileTransition as Transition;

/// Apply a state-table transition guarded by `row_version` (database.md §4.1).
/// Returns the new `row_version`, or `None` when the row changed underneath
/// (stale `expected_row_version`) — the caller must re-read and re-decide.
/// Unique-index violations on `uq_media_files_owned_local_path` surface as
/// [`DbError::UniqueViolation`].
pub async fn transition(
    pool: &PgPool,
    id: MediaFileId,
    expected_row_version: u64,
    t: &Transition,
) -> Result<Option<u64>> {
    transition_on(pool, id, expected_row_version, t).await
}

/// [`transition`] on any executor — the pool or an open transaction, so the
/// `pending_deletes` repository can flip a row and resolve its entry together.
pub(crate) async fn transition_on<'e, E>(
    ex: E,
    id: MediaFileId,
    expected_row_version: u64,
    t: &Transition,
) -> Result<Option<u64>>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let new_version: Option<i64> = sqlx::query_scalar(
        "UPDATE media_files
         SET status = $2, local_rel_path = $3, pending_target_path = $4,
             row_version = row_version + 1, updated_at = NOW()
         WHERE id = $1 AND row_version = $5
         RETURNING row_version",
    )
    .bind(id.as_uuid())
    .bind(t.status.as_str())
    .bind(&t.local_rel_path)
    .bind(&t.pending_target_path)
    .bind(i64_from_u64("row_version", expected_row_version)?)
    .fetch_optional(ex)
    .await?;
    new_version
        .map(|v| u64::try_from(v).map_err(|_| DbError::invariant("row_version is negative")))
        .transpose()
}

/// Refresh every file of `task_id` seen in this run: `last_seen_run_seq`,
/// `last_seen_at`, `delete_protected = FALSE`. One
/// statement regardless of batch size. `row_version` is bumped because the
/// reset invalidates any approval snapshot taken before the file reappeared.
/// Returns rows updated.
pub async fn touch_seen(
    pool: &PgPool,
    task_id: TaskId,
    run_seq: u64,
    file_ids: &[String],
    now: OffsetDateTime,
) -> Result<u64> {
    if file_ids.is_empty() {
        return Ok(0);
    }
    let n = sqlx::query(
        "UPDATE media_files
         SET last_seen_run_seq = $2, last_seen_at = $3, delete_protected = FALSE,
             row_version = row_version + 1, updated_at = NOW()
         WHERE task_id = $1 AND file_id = ANY($4::varchar[])",
    )
    .bind(task_id.as_uuid())
    .bind(i64_from_u64("run_seq", run_seq)?)
    .bind(now)
    .bind(file_ids)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n)
}

/// Flip the delete-protection flag with a version guard.
pub async fn set_delete_protected(
    pool: &PgPool,
    id: MediaFileId,
    expected_row_version: u64,
    protected: bool,
) -> Result<Option<u64>> {
    let new_version: Option<i64> = sqlx::query_scalar(
        "UPDATE media_files SET delete_protected = $2, row_version = row_version + 1, updated_at = NOW()
         WHERE id = $1 AND row_version = $3 RETURNING row_version",
    )
    .bind(id.as_uuid())
    .bind(protected)
    .bind(i64_from_u64("row_version", expected_row_version)?)
    .fetch_optional(pool)
    .await?;
    new_version
        .map(|v| u64::try_from(v).map_err(|_| DbError::invariant("row_version is negative")))
        .transpose()
}

/// Administrator rejected a frozen delete (database.md §4.1):
/// `DELETE_FROZEN → ACTIVE`, `delete_protected = TRUE`,
/// `row_version += 1` — guarded by `row_version` **and** the frozen status.
pub async fn reject_delete(
    pool: &PgPool,
    id: MediaFileId,
    expected_row_version: u64,
) -> Result<Option<u64>> {
    reject_delete_on(pool, id, expected_row_version).await
}

/// [`reject_delete`] on any executor (pool or open transaction).
pub(crate) async fn reject_delete_on<'e, E>(
    ex: E,
    id: MediaFileId,
    expected_row_version: u64,
) -> Result<Option<u64>>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let new_version: Option<i64> = sqlx::query_scalar(
        "UPDATE media_files
         SET status = $2, delete_protected = TRUE,
             row_version = row_version + 1, updated_at = NOW()
         WHERE id = $1 AND row_version = $3 AND status = $4
         RETURNING row_version",
    )
    .bind(id.as_uuid())
    .bind(FileStatus::Active.as_str())
    .bind(i64_from_u64("row_version", expected_row_version)?)
    .bind(FileStatus::DeleteFrozen.as_str())
    .fetch_optional(ex)
    .await?;
    new_version
        .map(|v| u64::try_from(v).map_err(|_| DbError::invariant("row_version is negative")))
        .transpose()
}

/// Hot-path SQL for `:8097` (task-scoped). `'ACTIVE'` stays a literal on purpose:
/// it must match `idx_media_resolve_active`'s partial predicate so the planner
/// can use the covering index (database.md §1, §3.1). Verified by `tests/literals.rs`.
pub const RESOLVE_SCOPED_SQL: &str = "SELECT id, account_id, task_id, file_category, size_bytes
         FROM media_files
         WHERE driver_kind = $1 AND play_key = $2 AND status = 'ACTIVE' AND task_id = ANY($3::uuid[])
         LIMIT 16";

/// Hot-path SQL for `:19798` (shared mode, no task filter). Same literal rule.
pub const RESOLVE_SHARED_SQL: &str = "SELECT id, account_id, task_id, file_category, size_bytes
         FROM media_files
         WHERE driver_kind = $1 AND play_key = $2 AND status = 'ACTIVE'
         LIMIT 16";

/// Authorize against committed bindings in the same statement as the file
/// lookup. A stale proxy may narrow the scope, but can never widen it.
pub const RESOLVE_AUTHORIZED_SQL: &str =
    "SELECT f.id, f.account_id, f.task_id, f.file_category, f.size_bytes
         FROM media_files f
         WHERE f.driver_kind = $1 AND f.play_key = $2 AND f.status = 'ACTIVE'
           AND f.task_id = ANY($3::uuid[])
           AND EXISTS (SELECT 1 FROM task_media_servers b
                       JOIN media_servers s ON s.id = b.media_server_id
                       WHERE b.task_id = f.task_id AND s.id = $4 AND s.enabled)
         LIMIT 16";

pub async fn resolve_authorized<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    driver: DriverKind,
    play_key: &PlayKey,
    allowed_tasks: &[TaskId],
    server: MediaServerId,
) -> Result<Vec<ResolveHit>> {
    let ids: Vec<Uuid> = allowed_tasks.iter().map(TaskId::as_uuid).collect();
    sqlx::query_as(RESOLVE_AUTHORIZED_SQL)
        .bind(driver.as_str())
        .bind(play_key.as_str())
        .bind(ids)
        .bind(server.as_uuid())
        .fetch_all(pool)
        .await
        .map_err(Into::into)
}

/// Playback hot path (database.md §3.2). Returns every active row for
/// `(driver_kind, play_key)` inside `allowed_tasks` (`None` = `:19798` shared
/// mode, no task filter). The `'ACTIVE'` literal is mandatory so the planner
/// can use the partial covering index; apply [`crate::rows::fail_closed_select`]
/// to the result. `LIMIT 16` is far above the structural maximum of distinct
/// owners while still bounding the read.
pub async fn resolve_candidates(
    pool: &PgPool,
    driver: DriverKind,
    play_key: &PlayKey,
    allowed_tasks: Option<&[TaskId]>,
) -> Result<Vec<ResolveHit>> {
    match allowed_tasks {
        Some(tasks) => {
            let ids: Vec<Uuid> = tasks.iter().map(|t| t.as_uuid()).collect();
            sqlx::query_as::<_, ResolveHit>(RESOLVE_SCOPED_SQL)
                .bind(driver.as_str())
                .bind(play_key.as_str())
                .bind(&ids)
                .fetch_all(pool)
                .await
                .map_err(Into::into)
        }
        None if is_output_alias(play_key) => Ok(Vec::new()),
        None => sqlx::query_as::<_, ResolveHit>(RESOLVE_SHARED_SQL)
            .bind(driver.as_str())
            .bind(play_key.as_str())
            .fetch_all(pool)
            .await
            .map_err(Into::into),
    }
}

/// Baseline counts `N_video` / `N_meta` of rows that hold a path on disk
/// (`ACTIVE` or `CONFLICT_MOVE`), computed at scan start (database.md §4.2).
pub async fn baseline_counts(pool: &PgPool, task_id: TaskId) -> Result<(u64, u64)> {
    baseline_counts_in_scope(pool, task_id, None).await
}

/// Counts only rows below an explicit directory (literal path boundary).
pub async fn baseline_counts_in_scope(
    pool: &PgPool,
    task_id: TaskId,
    scope: Option<&str>,
) -> Result<(u64, u64)> {
    let row: (i64, i64) = sqlx::query_as(
        "SELECT
           COUNT(*) FILTER (WHERE file_category = $2)::bigint,
           COUNT(*) FILTER (WHERE file_category <> $2)::bigint
         FROM media_files
         WHERE task_id = $1 AND local_rel_path IS NOT NULL AND status = ANY($3::varchar[])
         AND ($4::text IS NULL OR $4 = '' OR starts_with(remote_rel_path, $4 || '/'))",
    )
    .bind(task_id.as_uuid())
    .bind(vane_library::enums::FileCategory::Video.as_str())
    .bind(vec![
        FileStatus::Active.as_str(),
        FileStatus::ConflictMove.as_str(),
    ])
    .bind(scope)
    .fetch_one(pool)
    .await?;
    let video = u64::try_from(row.0).map_err(|_| DbError::invariant("negative count"))?;
    let meta = u64::try_from(row.1).map_err(|_| DbError::invariant("negative count"))?;
    Ok((video, meta))
}

/// Lightweight projection for the startup reconciliation of write-ahead intents
/// (`WRITING` / `MOVING` leftovers) — full rows for the task.
pub async fn list_pending_intents(pool: &PgPool, task_id: TaskId) -> Result<Vec<MediaFile>> {
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM media_files WHERE task_id = $1 AND status = ANY($2::varchar[]) ORDER BY id"))
        .bind(task_id.as_uuid())
        .bind(vec![FileStatus::Writing.as_str(), FileStatus::Moving.as_str()])
        .fetch_all(pool)
        .await?;
    rows.into_iter().map(MediaFile::try_from).collect()
}

/// Count rows by status for a task (dashboard / budget diagnostics).
pub async fn count_by_status(pool: &PgPool, task_id: TaskId) -> Result<Vec<(String, i64)>> {
    sqlx::query_as("SELECT status, COUNT(*)::bigint FROM media_files WHERE task_id = $1 GROUP BY status ORDER BY status")
        .bind(task_id.as_uuid())
        .fetch_all(pool)
        .await
        .map_err(Into::into)
}

/// Every live (non-`DELETED`) row of a task — the diff input of a sync run.
/// Exact remote parent, bounded by the directory observation's entry budget.
pub async fn list_live_directory(
    pool: &PgPool,
    task: TaskId,
    parent: &str,
) -> Result<Vec<MediaFile>> {
    sqlx::query_as::<_, MediaFileRow>(&format!("SELECT {COLUMNS} FROM media_files WHERE task_id=$1 AND status<>'DELETED' AND regexp_replace(remote_rel_path,'(^|/)[^/]+$','')=$2 ORDER BY id LIMIT 50001"))
        .bind(task.as_uuid()).bind(parent).fetch_all(pool).await?
        .into_iter().map(TryInto::try_into).collect()
}

pub async fn list_live(pool: &PgPool, task_id: TaskId) -> Result<Vec<MediaFile>> {
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files WHERE task_id = $1 AND status <> $2 ORDER BY remote_rel_path, file_id"
    ))
    .bind(task_id.as_uuid())
    .bind(FileStatus::Deleted.as_str())
    .fetch_all(pool)
    .await?;
    restore_live_rows(rows).await
}

/// Only existing identities observed by a partial run. Partial materialization
/// never re-identifies vanished objects or converges unrelated orphan intents.
pub async fn list_staged_live(
    pool: &PgPool,
    task_id: TaskId,
    run_id: SyncRunId,
) -> Result<Vec<MediaFile>> {
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files m WHERE task_id = $1 AND status <> $2
         AND EXISTS (SELECT 1 FROM sync_run_items s WHERE s.sync_run_id=$3 AND s.file_id=m.file_id)
         ORDER BY remote_rel_path, file_id"
    ))
    .bind(task_id.as_uuid())
    .bind(FileStatus::Deleted.as_str())
    .bind(run_id.as_uuid())
    .fetch_all(pool)
    .await?;
    restore_live_rows(rows).await
}

async fn restore_live_rows(rows: Vec<MediaFileRow>) -> Result<Vec<MediaFile>> {
    let started = std::time::Instant::now();
    let mut restored = Vec::with_capacity(rows.len());
    for (processed, row) in rows.into_iter().enumerate() {
        if processed != 0 && processed.is_multiple_of(512) {
            tokio::task::yield_now().await;
        }
        restored.push(MediaFile::try_from(row)?);
    }
    tracing::debug!(
        phase = "live_decode",
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        items = restored.len(),
        "materialization preparation"
    );
    Ok(restored)
}

/// Preserve collision protection across the entire task without loading full
/// entities for files outside a partial scan.
pub async fn live_local_paths(pool: &PgPool, task_id: TaskId) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT local_rel_path FROM media_files WHERE task_id=$1 AND status<>$2 AND local_rel_path IS NOT NULL"
    ).bind(task_id.as_uuid()).bind(FileStatus::Deleted.as_str()).fetch_all(pool).await?)
}

/// Live rows that currently hold `rel_path` on disk (the partial unique index
/// allows at most one for the owning statuses).
pub async fn find_by_local_path(
    pool: &PgPool,
    task_id: TaskId,
    rel_path: &str,
) -> Result<Vec<MediaFile>> {
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files WHERE task_id = $1 AND local_rel_path = $2 AND status <> $3 ORDER BY id"
    ))
    .bind(task_id.as_uuid())
    .bind(rel_path)
    .bind(FileStatus::Deleted.as_str())
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(MediaFile::try_from).collect()
}

/// Remote facts that may change without a move (content replaced in place).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMeta {
    /// Play key (required for `VIDEO`).
    pub play_key: Option<String>,
    /// Path relative to the remote root.
    pub remote_rel_path: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Remote content hash, when known.
    pub sha1: Option<String>,
    /// Remote modification time, when known.
    pub remote_mtime: Option<OffsetDateTime>,
}

/// Refresh the remote metadata of an existing row under a `row_version` guard
/// (the content changed, so any approval snapshot must go stale). Returns the
/// new `row_version`, or `None` when the row changed underneath.
pub async fn update_remote_meta(
    pool: &PgPool,
    id: MediaFileId,
    expected_row_version: u64,
    meta: &RemoteMeta,
) -> Result<Option<u64>> {
    let new_version: Option<i64> = sqlx::query_scalar(
        "UPDATE media_files
         SET play_key = $2, remote_rel_path = $3, size_bytes = $4, sha1 = $5, remote_mtime = $6,
             row_version = row_version + 1, updated_at = NOW()
         WHERE id = $1 AND row_version = $7
         RETURNING row_version",
    )
    .bind(id.as_uuid())
    .bind(&meta.play_key)
    .bind(&meta.remote_rel_path)
    .bind(i64_from_u64("size_bytes", meta.size_bytes)?)
    .bind(&meta.sha1)
    .bind(meta.remote_mtime)
    .bind(i64_from_u64("row_version", expected_row_version)?)
    .fetch_optional(pool)
    .await?;
    new_version
        .map(|v| u64::try_from(v).map_err(|_| DbError::invariant("row_version is negative")))
        .transpose()
}

/// Move matching beyond `file_id` (architecture.md §6.4): the remote object
/// lives on under a new id (copied, then the original deleted), so the row of
/// the vanished copy is re-identified instead of being deleted and re-created.
/// Rewrites `file_id` together with the remote facts under a `row_version`
/// guard; `None` when the row changed underneath. `UNIQUE (task_id, file_id)`
/// still guards the identity: callers only adopt when no row carries `file_id`.
pub async fn adopt_remote_identity(
    pool: &PgPool,
    id: MediaFileId,
    expected_row_version: u64,
    file_id: &str,
    meta: &RemoteMeta,
) -> Result<Option<u64>> {
    let new_version: Option<i64> = sqlx::query_scalar(
        "UPDATE media_files
         SET file_id = $2, play_key = $3, remote_rel_path = $4, size_bytes = $5, sha1 = $6, remote_mtime = $7,
             row_version = row_version + 1, updated_at = NOW()
         WHERE id = $1 AND row_version = $8
         RETURNING row_version",
    )
    .bind(id.as_uuid())
    .bind(file_id)
    .bind(&meta.play_key)
    .bind(&meta.remote_rel_path)
    .bind(i64_from_u64("size_bytes", meta.size_bytes)?)
    .bind(&meta.sha1)
    .bind(meta.remote_mtime)
    .bind(i64_from_u64("row_version", expected_row_version)?)
    .fetch_optional(pool)
    .await?;
    new_version
        .map(|v| u64::try_from(v).map_err(|_| DbError::invariant("row_version is negative")))
        .transpose()
}

/// Small, stable sample set for deployment diagnostics (never load a whole library).
pub async fn diagnostic_samples(pool: &PgPool, task: TaskId) -> Result<Vec<MediaFile>> {
    let rows: Vec<MediaFileRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM media_files WHERE task_id=$1 AND status='ACTIVE' AND file_category='VIDEO' AND local_rel_path IS NOT NULL ORDER BY id DESC LIMIT 30"
    )).bind(task.as_uuid()).fetch_all(pool).await?;
    rows.into_iter().map(MediaFile::try_from).collect()
}

fn is_output_alias(key: &PlayKey) -> bool {
    key.as_str()
        .strip_prefix("vane_")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Resolve an opaque output reference only against its exact managed row.
pub async fn provider_key(pool: &PgPool, id: Uuid, key: &PlayKey) -> Result<PlayKey> {
    if !is_output_alias(key) {
        return Ok(key.clone());
    }
    let raw:String=sqlx::query_scalar("SELECT k.provider_key FROM output_play_keys k JOIN media_files f
      ON k.task_id=f.task_id AND k.file_id=f.file_id AND k.alias=f.play_key WHERE f.id=$1 AND k.alias=$2")
      .bind(id).bind(key.as_str()).fetch_one(pool).await?;
    PlayKey::new(&raw).map_err(|_| DbError::invariant("invalid provider key"))
}

#[cfg(test)]
mod restoration_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    fn rows() -> Vec<MediaFileRow> {
        let task = uuid::Uuid::now_v7();
        let account = uuid::Uuid::now_v7();
        (1..=1024)
            .map(|id| MediaFileRow {
                id: uuid::Uuid::now_v7(),
                task_id: task,
                account_id: account,
                driver_kind: "115".into(),
                file_id: id.to_string(),
                play_key: Some("fixture".into()),
                file_category: "VIDEO".into(),
                remote_rel_path: format!("{id}.mkv"),
                local_rel_path: Some(format!("{id}.strm")),
                pending_target_path: None,
                size_bytes: 1,
                sha1: None,
                remote_mtime: None,
                status: "ACTIVE".into(),
                row_version: 1,
                delete_protected: false,
                last_seen_run_seq: 1,
                last_seen_at: OffsetDateTime::UNIX_EPOCH,
            })
            .collect()
    }

    #[tokio::test]
    async fn large_restoration_allows_other_work_and_preserves_order_and_identity() {
        let input = rows();
        let ids: Vec<_> = input.iter().map(|row| row.id).collect();
        let advanced = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&advanced);
        let other = tokio::spawn(async move {
            flag.store(true, Ordering::SeqCst);
        });
        let restored = restore_live_rows(input).await.unwrap();
        assert!(advanced.load(Ordering::SeqCst));
        assert_eq!(
            restored
                .iter()
                .map(|row| row.id().as_uuid())
                .collect::<Vec<_>>(),
            ids
        );
        other.await.unwrap();
    }

    #[tokio::test]
    async fn large_restoration_rejects_late_invalid_domain_state() {
        let mut input = rows();
        input[900].size_bytes = -1;
        assert!(matches!(
            restore_live_rows(input).await,
            Err(DbError::Core(_))
        ));
    }
}
