//! `sync_runs` + `sync_run_items` repository, including the page-level atomic
//! checkpoint contract (database.md §2.10, architecture.md §6.1).

use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::ids::{SyncRunId, TaskId};
use vane_library::enums::{SyncRunMode, SyncRunStatus};

use crate::{
    error::{DbError, Result},
    lock::{LockDomain, PgLockManager},
    rows::{CloudDirRecord, StagedItem, SyncRunItemRow, SyncRunRow},
};

const COLUMNS: &str =
    "id, task_id, run_seq, mode, status, failed_dirs, baseline_video_count, baseline_meta_count,
    bfs_checkpoint, stats, error_summary, started_at, finished_at, cancel_requested, progress, scope_path, requested_target_id, scope_kind";

/// Bounded retention. Active/paused runs and every unresolved/referring audit
/// record remain protected; event totals live independently of this history.
pub async fn prune_history(pool: &PgPool, days: u32, count: u32) -> Result<u64> {
    if days > 36500 || count > 10_000_000 {
        return Err(DbError::invariant("invalid history retention bounds"));
    }
    if days == 0 && count == 0 {
        return Ok(0);
    }
    let statuses = vec![
        SyncRunStatus::Completed.as_str(),
        SyncRunStatus::AbortedError.as_str(),
        SyncRunStatus::DeleteFrozen.as_str(),
        SyncRunStatus::Cancelled.as_str(),
    ];
    Ok(sqlx::query("WITH ranked AS (
        SELECT id,row_number() OVER(PARTITION BY task_id ORDER BY finished_at DESC,id DESC) AS rank
        FROM sync_runs WHERE status=ANY($3::varchar[]) AND finished_at IS NOT NULL
    ), candidates AS (
        SELECT r.id FROM sync_runs r JOIN ranked k ON k.id=r.id
        WHERE (($1>0 AND r.finished_at<NOW()-make_interval(days=>$1)) OR ($2>0 AND k.rank>$2))
        AND NOT EXISTS(SELECT 1 FROM pending_deletes p WHERE p.sync_run_id=r.id)
        AND NOT EXISTS(SELECT 1 FROM library_missing m WHERE m.last_observation_id=r.id)
        AND NOT EXISTS(SELECT 1 FROM task_event_jobs j WHERE j.last_run_id=r.id AND (j.pending OR j.needs_review OR j.run_generation IS NOT NULL))
        AND NOT EXISTS(SELECT 1 FROM organizer_sync_requests q WHERE q.id=r.id)
        AND NOT EXISTS(SELECT 1 FROM library_requests q WHERE q.id=r.id)
        ORDER BY r.finished_at,r.id LIMIT 1000 FOR UPDATE OF r SKIP LOCKED
    ) DELETE FROM sync_runs WHERE id IN(SELECT id FROM candidates)")
        .bind(days as i32).bind(i64::from(count)).bind(statuses).execute(pool).await?.rows_affected())
}

/// A freshly allocated run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRun {
    /// Primary key.
    pub id: SyncRunId,
    /// Task-monotonic sequence number.
    pub run_seq: u64,
}

/// Allocate the next `run_seq` (`sync_tasks.last_run_seq + 1`) and insert the
/// `RUNNING` audit row in **one** transaction, so sequence numbers are strictly
/// monotonic and gap-free even across processes.
pub async fn start(
    pool: &PgPool,
    task_id: TaskId,
    mode: SyncRunMode,
    baseline_video: u32,
    baseline_meta: u32,
) -> Result<NewRun> {
    start_with_checkpoint(pool, task_id, mode, baseline_video, baseline_meta, None).await
}

/// Allocate a run and its initial exact selection atomically before admission.
pub async fn start_with_checkpoint(
    pool: &PgPool,
    task_id: TaskId,
    mode: SyncRunMode,
    baseline_video: u32,
    baseline_meta: u32,
    checkpoint: Option<&Value>,
) -> Result<NewRun> {
    allocate_run(
        pool,
        task_id,
        mode,
        baseline_video,
        baseline_meta,
        checkpoint,
        Allocation {
            id: Uuid::now_v7(),
            scope_path: if mode == SyncRunMode::Full {
                checkpoint
                    .and_then(|v| v.get("target"))
                    .and_then(Value::as_str)
            } else {
                None
            },
            requested_target_id: None,
        },
    )
    .await
}

/// Durable identity for a caller-owned path request. The caller holds the task
/// lock and checks for an existing row before allocating this fixed ID.
pub async fn start_path_request(
    pool: &PgPool,
    task_id: TaskId,
    id: SyncRunId,
    relative_path: &str,
    target_id: &str,
    checkpoint: &Value,
) -> Result<NewRun> {
    vane_core::path::validate_relative_path(relative_path)?;
    vane_core::ids::FileId::new(target_id)?;
    if target_id == "0" || checkpoint.get("target").and_then(Value::as_str) != Some(relative_path) {
        return Err(DbError::invariant("invalid fixed path request"));
    }
    allocate_run(
        pool,
        task_id,
        SyncRunMode::PathTrigger,
        0,
        0,
        Some(checkpoint),
        Allocation {
            id: id.as_uuid(),
            scope_path: Some(relative_path),
            requested_target_id: Some(target_id),
        },
    )
    .await
}

pub async fn start_directory_request(
    pool: &PgPool,
    request: &vane_library::Request,
) -> Result<NewRun> {
    request
        .target()
        .validate_scope(vane_library::Scope::Directory)
        .map_err(|_| DbError::invariant("invalid directory request"))?;
    if request.scope() != vane_library::Scope::Directory {
        return Err(DbError::invariant("directory scope required"));
    }
    allocate_run(pool, TaskId::from_uuid(request.target().binding.task_id), SyncRunMode::PathTrigger, 0, 0,
        Some(&serde_json::json!({"target":request.target().relative_path,"directory_observation":true})),
        Allocation { id: request.id(), scope_path: Some(&request.target().relative_path), requested_target_id: Some(&request.target().directory_id) }).await
}

pub async fn start_scan_request(
    pool: &PgPool,
    request: &vane_library::Request,
    checkpoint: &Value,
) -> Result<NewRun> {
    let mode = request
        .scan_mode()
        .ok_or_else(|| DbError::invariant("scan strategy required"))?;
    if mode == vane_library::ManualMode::Full
        && checkpoint.get("target").and_then(Value::as_str)
            != Some(request.target().relative_path.as_str())
    {
        return Err(DbError::invariant("scan checkpoint target mismatch"));
    }
    allocate_run(
        pool,
        TaskId::from_uuid(request.target().binding.task_id),
        super::library_requests::run_mode(request),
        0,
        0,
        Some(checkpoint),
        Allocation {
            id: request.id(),
            scope_path: Some(&request.target().relative_path),
            requested_target_id: Some(&request.target().directory_id),
        },
    )
    .await
}

/// Allocate the request's exact selection; ownership is independent of queue members.
pub async fn start_event_request(pool: &PgPool, request: &vane_library::Request) -> Result<NewRun> {
    let batch = request
        .events()
        .ok_or_else(|| DbError::invariant("event selection required"))?;
    allocate_run(
        pool,
        TaskId::from_uuid(request.target().binding.task_id),
        SyncRunMode::Event,
        0,
        0,
        Some(&batch.checkpoint()),
        Allocation {
            id: request.id(),
            scope_path: Some(""),
            requested_target_id: Some(&request.target().directory_id),
        },
    )
    .await
}

struct Allocation<'a> {
    id: Uuid,
    scope_path: Option<&'a str>,
    requested_target_id: Option<&'a str>,
}

async fn allocate_run(
    pool: &PgPool,
    task_id: TaskId,
    mode: SyncRunMode,
    baseline_video: u32,
    baseline_meta: u32,
    checkpoint: Option<&Value>,
    allocation: Allocation<'_>,
) -> Result<NewRun> {
    let mut tx = pool.begin().await?;
    let id = allocation.id;
    let run_seq: i64 = sqlx::query_scalar(
        "UPDATE sync_tasks SET last_run_seq = last_run_seq + 1, updated_at = NOW() WHERE id = $1 AND retired_at IS NULL RETURNING last_run_seq",
    )
    .bind(task_id.as_uuid())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| DbError::invariant("sync task vanished while allocating run_seq"))?;
    sqlx::query(
        "INSERT INTO sync_runs (id, task_id, run_seq, mode, status, baseline_video_count, baseline_meta_count, bfs_checkpoint, scope_path, requested_target_id, scope_kind)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(id)
    .bind(task_id.as_uuid())
    .bind(run_seq)
    .bind(mode.as_str())
    .bind(SyncRunStatus::Running.as_str())
    .bind(i32::try_from(baseline_video).map_err(|_| DbError::invariant("baseline exceeds i32"))?)
    .bind(i32::try_from(baseline_meta).map_err(|_| DbError::invariant("baseline exceeds i32"))?)
    .bind(checkpoint)
    .bind(allocation.scope_path)
    .bind(allocation.requested_target_id)
    .bind(if checkpoint.and_then(|v|v.get("directory_observation")).and_then(Value::as_bool)==Some(true) {"directory"} else if mode==SyncRunMode::Event && allocation.requested_target_id.is_some() {"selection"} else {"subtree"})
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(NewRun {
        id: SyncRunId::from_uuid(id),
        run_seq: u64::try_from(run_seq).map_err(|_| DbError::invariant("run_seq is negative"))?,
    })
}

/// Used under the task lock by fixed requests: no other paused or orphaned
/// running request may be implicitly consumed or superseded.
pub async fn has_other_unsettled(
    pool: &PgPool,
    task_id: TaskId,
    owner: Option<SyncRunId>,
) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sync_runs WHERE task_id=$1 AND ($2::uuid IS NULL OR id<>$2) AND status=ANY($3::text[]))")
        .bind(task_id.as_uuid()).bind(owner.map(|id| id.as_uuid())).bind(vec![SyncRunStatus::Running.as_str(),SyncRunStatus::PausedCooldown.as_str()])
        .fetch_one(pool).await?)
}

/// Fetch one run.
pub async fn get(pool: &PgPool, id: SyncRunId) -> Result<Option<SyncRunRow>> {
    sqlx::query_as(&format!("SELECT {COLUMNS} FROM sync_runs WHERE id = $1"))
        .bind(id.as_uuid())
        .fetch_optional(pool)
        .await
        .map_err(Into::into)
}

/// The resumable (`PAUSED_COOLDOWN`) run of a task, if any.
pub async fn paused_run(pool: &PgPool, task_id: TaskId) -> Result<Option<SyncRunRow>> {
    sqlx::query_as(&format!("SELECT {COLUMNS} FROM sync_runs WHERE task_id = $1 AND status = $2 ORDER BY run_seq DESC LIMIT 1"))
        .bind(task_id.as_uuid())
        .bind(SyncRunStatus::PausedCooldown.as_str())
        .fetch_optional(pool)
        .await
        .map_err(Into::into)
}

/// Staging rows of runs that already reached a terminal state are orphans;
/// delete them (startup reconciliation). Returns rows removed.
pub async fn purge_orphan_staging(pool: &PgPool) -> Result<u64> {
    let n = sqlx::query(
        "DELETE FROM sync_run_items WHERE sync_run_id IN (
            SELECT id FROM sync_runs WHERE status = ANY($1::varchar[])
        )",
    )
    .bind(vec![
        SyncRunStatus::Completed.as_str(),
        SyncRunStatus::AbortedError.as_str(),
        SyncRunStatus::Cancelled.as_str(),
        SyncRunStatus::DeleteFrozen.as_str(),
    ])
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n)
}

/// Recent runs of a task, newest first.
pub async fn list_for_task(pool: &PgPool, task_id: TaskId, limit: i64) -> Result<Vec<SyncRunRow>> {
    sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM sync_runs WHERE task_id = $1 ORDER BY run_seq DESC LIMIT $2"
    ))
    .bind(task_id.as_uuid())
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Filtered audit history, in a stable newest-first order. The cursor's stored
/// start time (not an offset) keeps older pages stable when new runs arrive.
pub async fn list_page(
    pool: &PgPool,
    task_id: Option<TaskId>,
    status: Option<SyncRunStatus>,
    mode: Option<SyncRunMode>,
    before: Option<SyncRunId>,
    limit: i64,
) -> Result<Vec<SyncRunRow>> {
    sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM sync_runs
         WHERE ($1::uuid IS NULL OR task_id = $1)
           AND ($2::text IS NULL OR status = $2)
           AND ($3::text IS NULL OR mode = $3)
           AND ($4::uuid IS NULL OR (started_at, id) <
                (SELECT started_at, id FROM sync_runs WHERE id = $4))
         ORDER BY started_at DESC, id DESC LIMIT $5"
    ))
    .bind(task_id.map(|id| id.as_uuid()))
    .bind(status.map(SyncRunStatus::as_str))
    .bind(mode.map(SyncRunMode::as_str))
    .bind(before.map(|id| id.as_uuid()))
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Checkpoint-only or file-only pages have no directory observations.
pub async fn commit_page(
    pool: &PgPool,
    run_id: SyncRunId,
    items: &[StagedItem],
    checkpoint: &Value,
) -> Result<()> {
    commit_listing_page(pool, run_id, items, &[], checkpoint).await
}

/// Publish staging, directory facts and the cursor in a single short
/// transaction. Derive the directory owner and sequence from the run itself.
pub async fn commit_listing_page(
    pool: &PgPool,
    run_id: SyncRunId,
    items: &[StagedItem],
    dirs: &[CloudDirRecord],
    checkpoint: &Value,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    stage_items(&mut tx, run_id, items).await?;
    let (task, seq): (Uuid, i64) = sqlx::query_as(
        "UPDATE sync_runs SET bfs_checkpoint = $2 WHERE id = $1 RETURNING task_id, run_seq",
    )
    .bind(run_id.as_uuid())
    .bind(checkpoint)
    .fetch_one(&mut *tx)
    .await?;
    let seq = u64::try_from(seq).map_err(|_| DbError::invariant("invalid run sequence"))?;
    super::cloud_dirs::upsert_many(&mut *tx, TaskId::from_uuid(task), seq, dirs).await?;
    tx.commit().await?;
    Ok(())
}

/// Restart a subtree or selected-file listing that requires fresh remote facts.
/// Reset the cursor and its staged files together so a restart can be retried.
pub async fn restart_listing(pool: &PgPool, run_id: SyncRunId, checkpoint: &Value) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM sync_run_items WHERE sync_run_id = $1")
        .bind(run_id.as_uuid())
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE sync_runs SET bfs_checkpoint = $2, failed_dirs = 0 WHERE id = $1 AND mode IN ($3, $4, $5, $6) RETURNING id")
        .bind(run_id.as_uuid())
        .bind(checkpoint)
        .bind(SyncRunMode::PathTrigger.as_str())
        .bind(SyncRunMode::FileRepair.as_str())
        .bind(SyncRunMode::Full.as_str())
        .bind(SyncRunMode::Event.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| DbError::invariant("only a targeted run can restart its listing"))?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn stage_items(
    tx: &mut Transaction<'_, Postgres>,
    run_id: SyncRunId,
    items: &[StagedItem],
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let file_ids: Vec<String> = items.iter().map(|i| i.file_id.clone()).collect();
    let play_keys: Vec<Option<String>> = items.iter().map(|i| i.play_key.clone()).collect();
    let categories: Vec<String> = items
        .iter()
        .map(|i| i.file_category.as_str().to_owned())
        .collect();
    let paths: Vec<String> = items.iter().map(|i| i.remote_rel_path.clone()).collect();
    let sizes: Vec<i64> = items
        .iter()
        .map(|i| {
            i64::try_from(i.size_bytes).map_err(|_| DbError::invariant("size_bytes exceeds i64"))
        })
        .collect::<Result<_>>()?;
    let sha1s: Vec<Option<String>> = items.iter().map(|i| i.sha1.clone()).collect();
    let mtimes: Vec<Option<OffsetDateTime>> = items.iter().map(|i| i.remote_mtime).collect();
    sqlx::query(
        "INSERT INTO sync_run_items (sync_run_id, file_id, play_key, file_category, remote_rel_path, size_bytes, sha1, remote_mtime)
         SELECT $1, s.file_id, s.play_key, s.file_category, s.remote_rel_path, s.size_bytes, s.sha1, s.remote_mtime
         FROM UNNEST($2::varchar[], $3::varchar[], $4::varchar[], $5::text[], $6::bigint[], $7::varchar[], $8::timestamptz[])
              AS s(file_id, play_key, file_category, remote_rel_path, size_bytes, sha1, remote_mtime)
         ON CONFLICT (sync_run_id, file_id) DO UPDATE SET
            play_key        = EXCLUDED.play_key,
            file_category   = EXCLUDED.file_category,
            remote_rel_path = EXCLUDED.remote_rel_path,
            size_bytes      = EXCLUDED.size_bytes,
            sha1            = EXCLUDED.sha1,
            remote_mtime    = EXCLUDED.remote_mtime",
    )
    .bind(run_id.as_uuid())
    .bind(&file_ids)
    .bind(&play_keys)
    .bind(&categories)
    .bind(&paths)
    .bind(&sizes)
    .bind(&sha1s)
    .bind(&mtimes)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// All staged items of a run (the diff input once the BFS queue is exhausted).
pub async fn staged_items(pool: &PgPool, run_id: SyncRunId) -> Result<Vec<SyncRunItemRow>> {
    sqlx::query_as::<_, SyncRunItemRow>("SELECT file_id, play_key, file_category, remote_rel_path, size_bytes, sha1, remote_mtime FROM sync_run_items WHERE sync_run_id = $1 ORDER BY remote_rel_path, file_id")
        .bind(run_id.as_uuid())
        .fetch_all(pool)
        .await
        .map_err(Into::into)
}

/// Drop the staging rows of a run (terminal state or reconciliation).
pub async fn clear_staged(pool: &PgPool, run_id: SyncRunId) -> Result<u64> {
    let n = sqlx::query("DELETE FROM sync_run_items WHERE sync_run_id = $1")
        .bind(run_id.as_uuid())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n)
}

/// Newest `remote_mtime` (`user_utime`) among a run's staged files — the
/// candidate `incremental_watermark` of a finished run. `None` when nothing
/// was staged or no row carried a timestamp; the caller then leaves the
/// watermark alone.
pub async fn max_staged_mtime(pool: &PgPool, run_id: SyncRunId) -> Result<Option<OffsetDateTime>> {
    sqlx::query_scalar("SELECT MAX(remote_mtime) FROM sync_run_items WHERE sync_run_id = $1")
        .bind(run_id.as_uuid())
        .fetch_one(pool)
        .await
        .map_err(Into::into)
}

/// Update status (and optionally `error_summary` / `finished_at`).
pub async fn set_status(
    pool: &PgPool,
    run_id: SyncRunId,
    status: SyncRunStatus,
    error_summary: Option<&str>,
) -> Result<bool> {
    let finished = matches!(
        status,
        SyncRunStatus::Completed
            | SyncRunStatus::AbortedError
            | SyncRunStatus::DeleteFrozen
            | SyncRunStatus::Cancelled
    );
    let n = sqlx::query(
        "UPDATE sync_runs
         SET status = $2,
             error_summary = COALESCE($3, error_summary),
             finished_at = CASE WHEN $4 THEN NOW() ELSE finished_at END
         WHERE id = $1",
    )
    .bind(run_id.as_uuid())
    .bind(status.as_str())
    .bind(error_summary)
    .bind(finished)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Merge `stats` keys into the run's `stats` JSONB.
pub async fn merge_stats(pool: &PgPool, run_id: SyncRunId, stats: &Value) -> Result<bool> {
    let n = sqlx::query("UPDATE sync_runs SET stats = stats || $2::jsonb WHERE id = $1")
        .bind(run_id.as_uuid())
        .bind(stats)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Increment `failed_dirs`.
pub async fn add_failed_dirs(pool: &PgPool, run_id: SyncRunId, n: u32) -> Result<bool> {
    let n = sqlx::query("UPDATE sync_runs SET failed_dirs = failed_dirs + $2 WHERE id = $1")
        .bind(run_id.as_uuid())
        .bind(i32::try_from(n).map_err(|_| DbError::invariant("failed_dirs exceeds i32"))?)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Clear the checkpoint once the BFS queue is exhausted.
pub async fn clear_checkpoint(pool: &PgPool, run_id: SyncRunId) -> Result<bool> {
    let n = sqlx::query("UPDATE sync_runs SET bfs_checkpoint = NULL WHERE id = $1")
        .bind(run_id.as_uuid())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Startup reconciliation (database.md §2.8): stale `RUNNING` rows become
/// `PAUSED_COOLDOWN` when a checkpoint exists (resumable) or `ABORTED_ERROR`
/// otherwise, with their staging rows deleted. Returns `(paused, aborted)`.
///
/// "**无活跃锁**的残留" is enforced, not assumed: the engine holds the task's
/// `SyncTask` advisory lock for the whole run, so a `RUNNING` row is a crash
/// leftover **iff that lock is free**. Each candidate task is probed with
/// `pg_try_advisory_lock` first — a busy lock means a live process is running
/// that task right now (another instance, or a sibling test fixture sharing
/// the database) and its rows are left untouched. A free lock is kept for the
/// duration of that task's reconciliation so no run can start in between,
/// then released. Bulk-archiving every `RUNNING` row unconditionally would
/// abort live runs.
pub async fn reconcile_stale_running(
    pool: &PgPool,
    locks: &PgLockManager,
    reason: &str,
) -> Result<(u64, u64)> {
    let candidates: Vec<Uuid> =
        sqlx::query_scalar("SELECT DISTINCT task_id FROM sync_runs WHERE status = $1 OR (status=$2 AND cancel_requested)")
            .bind(SyncRunStatus::Running.as_str())
            .bind(SyncRunStatus::PausedCooldown.as_str())
            .fetch_all(pool)
            .await?;
    let (mut paused, mut aborted) = (0u64, 0u64);
    for task_id in candidates {
        // `None` = the lock is held → a live run owns these rows; skip.
        let Some(guard) = locks.try_acquire(LockDomain::SyncTask, task_id).await? else {
            continue;
        };
        let outcome = reconcile_task(pool, task_id, reason).await;
        // Release the probe lock however the reconciliation went; a failed
        // unlock detaches the session and the server drops the lock with it.
        guard.unlock().await?;
        let (p, a) = outcome?;
        paused += p;
        aborted += a;
    }
    Ok((paused, aborted))
}

/// Reconcile one unlocked task's stale `RUNNING` rows (same transaction as
/// before, scoped to `task_id`). The caller holds the task lock.
async fn reconcile_task(pool: &PgPool, task_id: Uuid, reason: &str) -> Result<(u64, u64)> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE sync_runs SET status=$2, finished_at=NOW(), error_summary='stopped by operator', bfs_checkpoint=NULL
        WHERE task_id=$1 AND cancel_requested AND status=ANY($3::varchar[])")
        .bind(task_id).bind(SyncRunStatus::Cancelled.as_str())
        .bind(vec![SyncRunStatus::Running.as_str(), SyncRunStatus::PausedCooldown.as_str()])
        .execute(&mut *tx).await?;
    sqlx::query("DELETE FROM sync_run_items WHERE sync_run_id IN (SELECT id FROM sync_runs WHERE task_id=$1 AND status=$2)")
        .bind(task_id).bind(SyncRunStatus::Cancelled.as_str()).execute(&mut *tx).await?;
    let paused = sqlx::query(
        "UPDATE sync_runs SET status = $2, error_summary = $3
         WHERE status = $1 AND task_id = $4 AND bfs_checkpoint IS NOT NULL",
    )
    .bind(SyncRunStatus::Running.as_str())
    .bind(SyncRunStatus::PausedCooldown.as_str())
    .bind(reason)
    .bind(task_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        "DELETE FROM sync_run_items
         WHERE sync_run_id IN (
             SELECT id FROM sync_runs
             WHERE status = $1 AND task_id = $2 AND bfs_checkpoint IS NULL)",
    )
    .bind(SyncRunStatus::Running.as_str())
    .bind(task_id)
    .execute(&mut *tx)
    .await?;
    let aborted = sqlx::query(
        "UPDATE sync_runs SET status = $2, error_summary = $3, finished_at = NOW()
         WHERE status = $1 AND task_id = $4 AND bfs_checkpoint IS NULL",
    )
    .bind(SyncRunStatus::Running.as_str())
    .bind(SyncRunStatus::AbortedError.as_str())
    .bind(reason)
    .bind(task_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok((paused, aborted))
}

/// Request only this audit run, never a later replacement run.
pub async fn request_cancel(pool: &PgPool, run: SyncRunId) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE sync_runs SET cancel_requested=TRUE WHERE id=$1 AND status=ANY($2::varchar[])",
    )
    .bind(run.as_uuid())
    .bind(vec![
        SyncRunStatus::Running.as_str(),
        SyncRunStatus::PausedCooldown.as_str(),
    ])
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

pub async fn cancel_requested(pool: &PgPool, run: SyncRunId) -> Result<bool> {
    Ok(
        sqlx::query_scalar::<_, bool>("SELECT cancel_requested FROM sync_runs WHERE id=$1")
            .bind(run.as_uuid())
            .fetch_optional(pool)
            .await?
            .unwrap_or(false),
    )
}

/// Caller holds the task lock: no executor can still mutate this run.
pub async fn finish_cancelled(pool: &PgPool, run: SyncRunId) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE sync_runs SET status=$2, finished_at=NOW(), error_summary='stopped by operator', bfs_checkpoint=NULL
        WHERE id=$1 AND cancel_requested AND status=ANY($3::varchar[])")
        .bind(run.as_uuid()).bind(SyncRunStatus::Cancelled.as_str())
        .bind(vec![SyncRunStatus::Running.as_str(), SyncRunStatus::PausedCooldown.as_str()])
        .execute(&mut *tx).await?;
    sqlx::query("DELETE FROM sync_run_items WHERE sync_run_id=$1 AND EXISTS (SELECT 1 FROM sync_runs WHERE id=$1 AND status=$2)")
        .bind(run.as_uuid()).bind(SyncRunStatus::Cancelled.as_str()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Final status, staging cleanup and watermark commit together. Row locking
/// orders completion against an operator stop: accepted stops always win.
pub async fn finish(
    pool: &PgPool,
    run: SyncRunId,
    status: SyncRunStatus,
    error: Option<&str>,
    stats: &Value,
    watermark: Option<OffsetDateTime>,
) -> Result<SyncRunStatus> {
    if matches!(
        status,
        SyncRunStatus::Running | SyncRunStatus::PausedCooldown
    ) {
        return Err(DbError::invariant("finish requires a terminal status"));
    }
    let mut tx = pool.begin().await?;
    let (cancel, task): (bool, Uuid) =
        sqlx::query_as("SELECT cancel_requested,task_id FROM sync_runs WHERE id=$1 FOR UPDATE")
            .bind(run.as_uuid())
            .fetch_one(&mut *tx)
            .await?;
    let status = if cancel {
        SyncRunStatus::Cancelled
    } else {
        status
    };
    let error = if cancel {
        Some("stopped by operator")
    } else {
        error
    };
    sqlx::query("UPDATE sync_runs SET status=$2,finished_at=NOW(),error_summary=$3,stats=stats || $4::jsonb,bfs_checkpoint=NULL WHERE id=$1")
        .bind(run.as_uuid()).bind(status.as_str()).bind(error).bind(stats).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM sync_run_items WHERE sync_run_id=$1")
        .bind(run.as_uuid())
        .execute(&mut *tx)
        .await?;
    if matches!(
        status,
        SyncRunStatus::Completed | SyncRunStatus::DeleteFrozen
    ) && let Some(until) = watermark
    {
        sqlx::query("UPDATE sync_tasks SET incremental_watermark=$2,updated_at=NOW() WHERE id=$1 AND (incremental_watermark IS NULL OR incremental_watermark<$2)")
            .bind(task).bind(until).execute(&mut *tx).await?;
    }
    if matches!(
        status,
        SyncRunStatus::Completed | SyncRunStatus::DeleteFrozen
    ) {
        super::media_refresh::enqueue_on(&mut tx, TaskId::from_uuid(task), run.as_uuid()).await?;
    }
    tx.commit().await?;
    Ok(status)
}

/// Save observations while the caller owns the task lock. Never changes run
/// status, cancellation, checkpoints or watermarks. Skip a busy audit row so
/// observation cannot stall the run while it commits its own page/terminal transaction.
pub async fn save_progress(
    pool: &PgPool,
    run: SyncRunId,
    stats: &Value,
    progress: &Value,
) -> Result<()> {
    sqlx::query(
        "UPDATE sync_runs SET stats=stats || $2::jsonb,progress=$3
         WHERE id IN (SELECT id FROM sync_runs WHERE id=$1 FOR UPDATE SKIP LOCKED)",
    )
    .bind(run.as_uuid())
    .bind(stats)
    .bind(progress)
    .execute(pool)
    .await?;
    Ok(())
}

/// Copy only positive video facts from a live source run. No checkpoints,
/// coverage, missing observations or deletion permissions cross task boundaries.
pub async fn stage_output(
    pool: &PgPool,
    source: SyncRunId,
    target: TaskId,
) -> Result<Option<NewRun>> {
    let mut tx = pool.begin().await?;
    let row: Option<(Uuid, i64)> = sqlx::query_as(
        "WITH allocated AS (
      UPDATE sync_tasks t SET last_run_seq=last_run_seq+1,updated_at=now()
      FROM sync_runs s WHERE t.id=$1 AND t.source_task_id=s.task_id AND s.id=$2
        AND t.enabled AND t.retired_at IS NULL AND s.status='RUNNING' AND NOT s.cancel_requested
        AND NOT EXISTS (SELECT 1 FROM sync_runs WHERE task_id=t.id AND source_run_id=s.id)
      RETURNING t.id,t.last_run_seq)
      INSERT INTO sync_runs(task_id,run_seq,source_run_id,mode,status)
      SELECT id,last_run_seq,$2,'INCREMENTAL','RUNNING' FROM allocated RETURNING id,run_seq",
    )
    .bind(target.as_uuid())
    .bind(source.as_uuid())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, seq)) = row else {
        return Ok(None);
    };
    sqlx::query("INSERT INTO sync_run_items(sync_run_id,file_id,play_key,file_category,remote_rel_path,size_bytes,sha1,remote_mtime)
      SELECT $1,file_id,play_key,file_category,remote_rel_path,size_bytes,sha1,remote_mtime FROM sync_run_items WHERE sync_run_id=$2 AND file_category='VIDEO'")
      .bind(id).bind(source.as_uuid()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Some(NewRun {
        id: SyncRunId::from_uuid(id),
        run_seq: u64::try_from(seq).map_err(|_| DbError::invariant("invalid output sequence"))?,
    }))
}

/// Staging retains provider facts for fan-out. Materialization receives a
/// distinct opaque reference per task, remote identity and key revision.
pub async fn materialization_items(
    pool: &PgPool,
    run: SyncRunId,
    task: TaskId,
) -> Result<Vec<SyncRunItemRow>> {
    let mut tx = pool.begin().await?;
    let grouped:bool=sqlx::query_scalar("SELECT t.source_task_id IS NOT NULL OR EXISTS(SELECT 1 FROM sync_tasks c WHERE c.source_task_id=t.id)
        FROM sync_tasks t JOIN sync_runs r ON r.task_id=t.id WHERE r.id=$1 AND t.id=$2")
        .bind(run.as_uuid()).bind(task.as_uuid()).fetch_one(&mut *tx).await?;
    if !grouped {
        tx.rollback().await?;
        return staged_items(pool, run).await;
    }
    sqlx::query("INSERT INTO output_play_keys(task_id,file_id,provider_key)
        SELECT $1,file_id,play_key FROM sync_run_items WHERE sync_run_id=$2 AND file_category='VIDEO' AND play_key IS NOT NULL
        ON CONFLICT(task_id,file_id,provider_key) DO NOTHING")
        .bind(task.as_uuid()).bind(run.as_uuid()).execute(&mut *tx).await?;
    let rows=sqlx::query_as("SELECT i.file_id,CASE WHEN i.file_category='VIDEO' THEN k.alias ELSE i.play_key END AS play_key,
        i.file_category,i.remote_rel_path,i.size_bytes,i.sha1,i.remote_mtime
        FROM sync_run_items i LEFT JOIN output_play_keys k ON k.task_id=$1 AND k.file_id=i.file_id AND k.provider_key=i.play_key
        WHERE i.sync_run_id=$2 ORDER BY i.remote_rel_path,i.file_id")
        .bind(task.as_uuid()).bind(run.as_uuid()).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(rows)
}
