//! Policy, durable cursor and generation-fenced progress of MediaInfo probing.
use crate::error::{DbError, Result};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::ids::TaskId;
use vane_media::prewarm::{PrewarmPolicy, Progress};

#[derive(Debug, sqlx::FromRow)]
pub struct Record {
    pub task_id: Uuid,
    pub enabled: bool,
    pub auto_new: bool,
    pub auto_next_at: Option<OffsetDateTime>,
    pub manual_requested: bool,
    pub cron_expr: String,
    pub interval_secs: i32,
    pub max_items: i32,
    pub generation: Uuid,
    pub next_run_at: Option<OffsetDateTime>,
    pub state: serde_json::Value,
}
impl Record {
    pub fn progress(&self) -> Result<Progress> {
        let mut state = self.state.clone();
        if let Some(map) = state.as_object_mut() {
            map.remove("automatic");
        }
        serde_json::from_value(state)
            .map_err(|_| DbError::invariant("invalid persisted prewarm progress"))
    }
    pub fn policy(&self) -> Result<PrewarmPolicy> {
        Ok(PrewarmPolicy::new(
            self.enabled,
            self.cron_expr.clone(),
            u32::try_from(self.interval_secs)
                .map_err(|_| DbError::invariant("negative prewarm interval"))?,
            u32::try_from(self.max_items)
                .map_err(|_| DbError::invariant("negative prewarm max_items"))?,
        )?)
    }
}
pub(crate) const COLUMNS: &str = "task_id, enabled, auto_new, auto_next_at, manual_requested, cron_expr, interval_secs, max_items, generation, next_run_at, state";

pub async fn get(pool: &PgPool, task: TaskId) -> Result<Option<Record>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM task_prewarm WHERE task_id=$1"
    ))
    .bind(task.as_uuid())
    .fetch_optional(pool)
    .await?)
}

/// Insert the initial policy in the transaction creating the task. Existing
/// tasks without a policy retain their original opt-in behavior.
pub async fn initialize(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    task: TaskId,
    policy: &PrewarmPolicy,
    automatic: bool,
    next: Option<OffsetDateTime>,
) -> Result<()> {
    sqlx::query("INSERT INTO task_prewarm (task_id,enabled,cron_expr,interval_secs,max_items,next_run_at,auto_new)
        VALUES ($1,$2,$3,$4,$5,$6,$7)")
        .bind(task.as_uuid()).bind(policy.enabled()).bind(policy.cron_expr())
        .bind(policy.interval_secs() as i32).bind(policy.max_items() as i32)
        .bind(next).bind(automatic).execute(&mut **tx).await?;
    Ok(())
}

/// Atomic full replacement: reconfiguration fences in-flight results and cancels old intents.
pub async fn configure(
    pool: &PgPool,
    task: TaskId,
    policy: &PrewarmPolicy,
    automatic: bool,
    next: Option<OffsetDateTime>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let generation = Uuid::now_v7();
    sqlx::query("INSERT INTO task_prewarm (task_id,enabled,cron_expr,interval_secs,max_items,next_run_at,auto_new,generation)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (task_id) DO UPDATE SET
        enabled=EXCLUDED.enabled, cron_expr=EXCLUDED.cron_expr, interval_secs=EXCLUDED.interval_secs,
        max_items=EXCLUDED.max_items, next_run_at=EXCLUDED.next_run_at, auto_new=EXCLUDED.auto_new,
        generation=EXCLUDED.generation, manual_requested=FALSE, state='{}', updated_at=NOW()")
        .bind(task.as_uuid()).bind(policy.enabled()).bind(policy.cron_expr())
        .bind(policy.interval_secs() as i32).bind(policy.max_items() as i32)
        .bind(next).bind(automatic).bind(generation).execute(&mut *tx).await?;
    // Policy, generation and cancellation commit together. Keep auto_next_at:
    // saving settings cannot bypass pacing from an already submitted probe.
    sqlx::query("DELETE FROM prewarm_targets WHERE task_id=$1")
        .bind(task.as_uuid())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn due(pool: &PgPool) -> Result<Vec<TaskId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT p.task_id FROM task_prewarm p
        JOIN sync_tasks t ON t.id=p.task_id JOIN accounts a ON a.id=t.account_id
        WHERE (p.enabled OR p.manual_requested) AND t.enabled AND a.status=$1 AND p.next_run_at <= NOW()
        AND (p.auto_next_at IS NULL OR p.auto_next_at<=NOW())
        ORDER BY p.next_run_at,p.task_id LIMIT 16",
    )
    .bind(vane_cloud::enums::AccountStatus::Active.as_str())
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().map(TaskId::from_uuid).collect())
}

pub async fn save(
    pool: &PgPool,
    record: &Record,
    next: Option<OffsetDateTime>,
    progress: &Progress,
) -> Result<bool> {
    save_fenced(pool, record.task_id, record.generation, next, progress).await
}
pub(crate) async fn save_fenced(
    pool: &PgPool,
    task: Uuid,
    generation: Uuid,
    next: Option<OffsetDateTime>,
    progress: &Progress,
) -> Result<bool> {
    let state = serde_json::to_value(progress)?;
    let terminal = progress.status().terminal();
    Ok(sqlx::query(
        "UPDATE task_prewarm SET next_run_at=CASE WHEN $5 AND NOT enabled THEN NULL ELSE $3 END,
        manual_requested=CASE WHEN $5 THEN FALSE ELSE manual_requested END,state=$4::jsonb || jsonb_strip_nulls(jsonb_build_object('automatic',state->'automatic')),updated_at=NOW()
        WHERE task_id=$1 AND generation=$2 AND (enabled OR manual_requested)",
    )
    .bind(task)
    .bind(generation)
    .bind(next)
    .bind(&state)
    .bind(terminal)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

/// Called while the sync task lock is held, before the refresh is scheduled.
pub async fn enqueue_new(pool: &PgPool, task: TaskId, file: Uuid) -> Result<()> {
    sqlx::query(
        "INSERT INTO prewarm_targets(task_id,media_file_id,media_server_id)
        SELECT $1,$2,b.media_server_id FROM task_media_servers b
        JOIN task_prewarm p ON p.task_id=b.task_id AND p.auto_new
        JOIN media_servers s ON s.id=b.media_server_id AND s.enabled
        WHERE b.task_id=$1 ON CONFLICT DO NOTHING",
    )
    .bind(task.as_uuid())
    .bind(file)
    .execute(pool)
    .await?;
    Ok(())
}

/// Only intents existing before this refresh request become eligible.
pub async fn refreshed(
    pool: &PgPool,
    task: TaskId,
    server: Uuid,
    before: OffsetDateTime,
) -> Result<()> {
    sqlx::query(
        "UPDATE prewarm_targets SET ready_at=NOW()+CASE WHEN source_version IS NOT NULL
            THEN INTERVAL '5 seconds' ELSE INTERVAL '30 seconds' END,
        next_attempt_at=CASE WHEN attempts=0 AND isfinite(next_attempt_at) THEN NOW() ELSE next_attempt_at END
        WHERE task_id=$1 AND media_server_id=$2 AND ready_at IS NULL AND created_at <= $3",
    )
    .bind(task.as_uuid())
    .bind(server)
    .bind(before)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug, sqlx::FromRow)]
pub struct Target {
    pub task_id: Uuid,
    pub media_file_id: Uuid,
    pub media_server_id: Uuid,
    pub discovery_offset: i32,
    pub attempts: i32,
    pub source_version: Option<i64>,
}
pub async fn target_tasks(pool: &PgPool) -> Result<Vec<TaskId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT q.task_id FROM prewarm_targets q
        JOIN media_servers s ON s.id=q.media_server_id AND s.enabled
        JOIN task_prewarm p ON p.task_id=q.task_id AND p.auto_new
        JOIN sync_tasks t ON t.id=q.task_id AND t.enabled JOIN accounts a ON a.id=t.account_id
        WHERE a.status=$1 AND q.next_attempt_at<=NOW()
        AND (q.ready_at IS NULL OR q.ready_at<=NOW()) AND (p.auto_next_at IS NULL OR p.auto_next_at<=NOW())
        GROUP BY q.task_id ORDER BY MIN(q.next_attempt_at),q.task_id LIMIT 16")
        .bind(vane_cloud::enums::AccountStatus::Active.as_str()).fetch_all(pool).await?;
    Ok(ids.into_iter().map(TaskId::from_uuid).collect())
}
pub async fn next_target(pool: &PgPool, task: TaskId) -> Result<Option<Target>> {
    Ok(sqlx::query_as(
        "SELECT q.task_id,q.media_file_id,q.media_server_id,q.discovery_offset,q.attempts,q.source_version
        FROM prewarm_targets q JOIN media_servers s ON s.id=q.media_server_id AND s.enabled
        WHERE q.task_id=$1 AND q.ready_at<=NOW() AND q.next_attempt_at<=NOW()
        ORDER BY q.created_at,q.media_file_id,q.media_server_id LIMIT 1",
    )
    .bind(task.as_uuid())
    .fetch_optional(pool)
    .await?)
}
pub async fn waiting_refresh(pool: &PgPool, task: TaskId) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM prewarm_targets WHERE task_id=$1 AND ready_at IS NULL AND next_attempt_at<=NOW())")
        .bind(task.as_uuid()).fetch_one(pool).await?)
}
pub async fn defer_refresh(pool: &PgPool, task: TaskId) -> Result<()> {
    sqlx::query("UPDATE prewarm_targets SET next_attempt_at=NOW()+INTERVAL '5 minutes' WHERE task_id=$1 AND ready_at IS NULL")
        .bind(task.as_uuid()).execute(pool).await?;
    Ok(())
}
pub async fn pace(
    pool: &PgPool,
    record: &Record,
    next: OffsetDateTime,
    automatic: bool,
) -> Result<bool> {
    pace_fenced(pool, record.task_id, record.generation, next, automatic).await
}
pub(crate) async fn pace_fenced(
    pool: &PgPool,
    task: Uuid,
    generation: Uuid,
    next: OffsetDateTime,
    automatic: bool,
) -> Result<bool> {
    Ok(sqlx::query("UPDATE task_prewarm SET auto_next_at=$3,
        next_run_at=CASE WHEN $4 AND (enabled OR manual_requested) THEN GREATEST(next_run_at,$3) ELSE next_run_at END
        WHERE task_id=$1 AND generation=$2 AND (CASE WHEN $4 THEN auto_new ELSE enabled OR manual_requested END)")
        .bind(task).bind(generation).bind(next).bind(automatic).execute(pool).await?.rows_affected()==1)
}
pub async fn finish_target(pool: &PgPool, record: &Record, target: &Target) -> Result<bool> {
    finish_target_fenced(pool, record.task_id, record.generation, target, false).await
}
pub(crate) async fn finish_target_fenced(
    pool: &PgPool,
    task: Uuid,
    generation: Uuid,
    target: &Target,
    warmed: bool,
) -> Result<bool> {
    // Lock the policy first, as configure does. Only count a target once.
    Ok(sqlx::query("WITH policy AS (
          SELECT task_id FROM task_prewarm WHERE task_id=$3 AND generation=$4 AND auto_new FOR UPDATE
        ), done AS (
          DELETE FROM prewarm_targets q USING policy p WHERE q.media_file_id=$1 AND q.media_server_id=$2
          AND q.task_id=p.task_id AND q.task_id=$5 AND q.source_version IS NOT DISTINCT FROM $7 AND isfinite(q.next_attempt_at) RETURNING q.task_id
        )
        UPDATE task_prewarm p SET state=jsonb_set(state,'{automatic}',
          COALESCE(state->'automatic','{}'::jsonb) || jsonb_build_object($6::text,
          COALESCE((state->'automatic'->>($6::text))::bigint,0)+1))
        FROM done WHERE p.task_id=done.task_id AND p.generation=$4")
        .bind(target.media_file_id).bind(target.media_server_id).bind(task).bind(generation)
        .bind(target.task_id).bind(if warmed {"warmed"}else{"skipped"}).bind(target.source_version)
        .execute(pool).await?.rows_affected()==1)
}

/// Keep exhausted intents out of the dispatcher while retaining their identity for retry.
pub(crate) async fn fail_target_fenced(
    pool: &PgPool,
    task: Uuid,
    generation: Uuid,
    target: &Target,
) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE prewarm_targets q SET next_attempt_at='infinity'
        WHERE media_file_id=$1 AND media_server_id=$2 AND q.task_id=$3 AND q.task_id=$5
        AND q.source_version IS NOT DISTINCT FROM $6 AND isfinite(q.next_attempt_at) AND EXISTS(SELECT 1 FROM task_prewarm p
        WHERE p.task_id=q.task_id AND p.generation=$4 AND p.auto_new)",
    )
    .bind(target.media_file_id)
    .bind(target.media_server_id)
    .bind(task)
    .bind(generation)
    .bind(target.task_id)
    .bind(target.source_version)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

pub async fn retry_failed(pool: &PgPool, task: TaskId) -> Result<u64> {
    Ok(sqlx::query(
        "UPDATE prewarm_targets q SET attempts=0, discovery_offset=0,next_attempt_at=NOW()
        FROM task_prewarm p WHERE p.task_id=$1 AND p.auto_new AND q.task_id=p.task_id
        AND q.next_attempt_at='infinity'",
    )
    .bind(task.as_uuid())
    .execute(pool)
    .await?
    .rows_affected())
}

pub async fn queue_counts(pool: &PgPool, task: TaskId) -> Result<(i64, i64)> {
    Ok(sqlx::query_as("SELECT count(*) FILTER(WHERE isfinite(next_attempt_at)),count(*) FILTER(WHERE next_attempt_at='infinity') FROM prewarm_targets WHERE task_id=$1")
        .bind(task.as_uuid()).fetch_one(pool).await?)
}
pub async fn defer_target(
    pool: &PgPool,
    record: &Record,
    target: &Target,
    offset: i32,
    failed: bool,
) -> Result<bool> {
    defer_target_fenced(
        pool,
        record.task_id,
        record.generation,
        target,
        offset,
        failed,
    )
    .await
}
/// Give an early lookup one more chance at the normal 30s mark. Anchor it
/// to refresh readiness so even a restarted worker cannot extend this window.
pub(crate) async fn await_source(
    pool: &PgPool,
    task: Uuid,
    generation: Uuid,
    target: &Target,
) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE prewarm_targets q SET discovery_offset=0,
            attempts=CASE WHEN ready_at+interval '25 seconds'>NOW() THEN 0 ELSE 1 END,
            next_attempt_at=CASE WHEN ready_at+interval '25 seconds'>NOW()
                THEN ready_at+interval '25 seconds' ELSE NOW()+interval '5 minutes' END
        WHERE media_file_id=$1 AND media_server_id=$2 AND q.task_id=$3 AND q.task_id=$4
            AND q.source_version=$5 AND attempts=0 AND ready_at<=NOW() AND next_attempt_at<=NOW()
            AND EXISTS (SELECT 1 FROM task_prewarm p
                WHERE p.task_id=q.task_id AND p.generation=$6 AND p.auto_new)",
    )
    .bind(target.media_file_id)
    .bind(target.media_server_id)
    .bind(task)
    .bind(target.task_id)
    .bind(target.source_version)
    .bind(generation)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}
pub(crate) async fn defer_target_fenced(
    pool: &PgPool,
    task: Uuid,
    generation: Uuid,
    target: &Target,
    offset: i32,
    failed: bool,
) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE prewarm_targets q SET discovery_offset=$3,attempts=CASE WHEN attempts=2147483647 THEN attempts ELSE attempts+$4 END,
        next_attempt_at=NOW()+INTERVAL '5 minutes' WHERE media_file_id=$1 AND media_server_id=$2
        AND q.task_id=$5 AND q.task_id=$7 AND q.source_version IS NOT DISTINCT FROM $8 AND EXISTS (SELECT 1 FROM task_prewarm p WHERE p.task_id=q.task_id AND p.generation=$6 AND p.auto_new)",
    )
    .bind(target.media_file_id)
    .bind(target.media_server_id)
    .bind(offset)
    .bind(i32::from(failed))
    .bind(task)
    .bind(generation)
    .bind(target.task_id)
    .bind(target.source_version)
    .execute(pool)
    .await?.rows_affected() == 1)
}
pub async fn target_count(pool: &PgPool, task: TaskId) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM prewarm_targets WHERE task_id=$1")
            .bind(task.as_uuid())
            .fetch_one(pool)
            .await?,
    )
}

#[derive(sqlx::FromRow)]
pub struct Sample {
    pub task_id: Uuid,
    pub enabled: bool,
    pub auto_new: bool,
    pub manual_requested: bool,
    pub state: serde_json::Value,
    pub automatic_pending: i64,
    pub oldest_target_at: Option<OffsetDateTime>,
}

pub async fn samples(pool: &PgPool) -> Result<Vec<Sample>> {
    Ok(sqlx::query_as(
        "SELECT p.task_id,p.enabled,p.auto_new,p.manual_requested,p.state - 'automatic' AS state,
        COUNT(q.media_file_id) AS automatic_pending,MIN(q.created_at) AS oldest_target_at
        FROM task_prewarm p LEFT JOIN prewarm_targets q ON q.task_id=p.task_id AND isfinite(q.next_attempt_at)
        GROUP BY p.task_id ORDER BY p.task_id",
    )
    .fetch_all(pool)
    .await?)
}
/// Advisory only. Recheck eligibility on wake, including after clock changes.
pub async fn next_delay(
    pool: &sqlx::PgPool,
) -> std::result::Result<std::time::Duration, crate::DbError> {
    let seconds:i64=sqlx::query_scalar("SELECT least(60,greatest(0,ceil(extract(epoch FROM (coalesce((
            SELECT min(at_time) FROM (
                SELECT greatest(p.next_run_at,p.auto_next_at) AS at_time FROM task_prewarm p
                    JOIN sync_tasks t ON t.id=p.task_id JOIN accounts a ON a.id=t.account_id
                    WHERE t.enabled AND a.status='ACTIVE' AND (p.enabled OR p.manual_requested) AND p.next_run_at IS NOT NULL
                UNION ALL SELECT greatest(q.next_attempt_at,q.ready_at,p.auto_next_at) FROM task_prewarm p
                    JOIN prewarm_targets q ON q.task_id=p.task_id JOIN media_servers s ON s.id=q.media_server_id
                    JOIN sync_tasks t ON t.id=p.task_id JOIN accounts a ON a.id=t.account_id
                    WHERE t.enabled AND a.status='ACTIVE' AND s.enabled AND p.auto_new
            ) upcoming
        ), now()+interval '60 seconds')-now())))))::bigint")
        .fetch_one(pool).await?;
    Ok(std::time::Duration::from_secs(seconds as u64))
}
