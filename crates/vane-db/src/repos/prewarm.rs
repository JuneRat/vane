//! Policy, durable cursor and generation-fenced progress of MediaInfo probing.
use crate::error::{DbError, Result};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::{ids::TaskId, prewarm::PrewarmPolicy};

#[derive(Debug, sqlx::FromRow)]
pub struct Record {
    pub task_id: Uuid,
    pub enabled: bool,
    pub manual_requested: bool,
    pub cron_expr: String,
    pub interval_secs: i32,
    pub max_items: i32,
    pub generation: Uuid,
    pub next_run_at: Option<OffsetDateTime>,
    pub state: serde_json::Value,
}
impl Record {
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
const COLUMNS: &str = "task_id, enabled, manual_requested, cron_expr, interval_secs, max_items, generation, next_run_at, state";

pub async fn get(pool: &PgPool, task: TaskId) -> Result<Option<Record>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM task_prewarm WHERE task_id=$1"
    ))
    .bind(task.as_uuid())
    .fetch_optional(pool)
    .await?)
}

/// Standalone autocommit: disabling/reconfiguring fences an in-flight result.
pub async fn configure(
    pool: &PgPool,
    task: TaskId,
    policy: &PrewarmPolicy,
    next: Option<OffsetDateTime>,
) -> Result<()> {
    sqlx::query("INSERT INTO task_prewarm (task_id,enabled,cron_expr,interval_secs,max_items,next_run_at)
        VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (task_id) DO UPDATE SET
        enabled=EXCLUDED.enabled, cron_expr=EXCLUDED.cron_expr, interval_secs=EXCLUDED.interval_secs,
        max_items=EXCLUDED.max_items, next_run_at=EXCLUDED.next_run_at, generation=uuidv7(), manual_requested=FALSE, state='{}', updated_at=NOW()")
        .bind(task.as_uuid()).bind(policy.enabled()).bind(policy.cron_expr())
        .bind(i64::from(policy.interval_secs()) as i32).bind(i64::from(policy.max_items()) as i32)
        .bind(next).execute(pool).await?;
    Ok(())
}

pub async fn due(pool: &PgPool) -> Result<Vec<TaskId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT p.task_id FROM task_prewarm p
        JOIN sync_tasks t ON t.id=p.task_id JOIN accounts a ON a.id=t.account_id
        WHERE (p.enabled OR p.manual_requested) AND t.enabled AND a.status=$1 AND p.next_run_at <= NOW()
        ORDER BY p.next_run_at,p.task_id LIMIT 16",
    )
    .bind(vane_core::enums::AccountStatus::Active.as_str())
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().map(TaskId::from_uuid).collect())
}

pub async fn save(
    pool: &PgPool,
    record: &Record,
    next: Option<OffsetDateTime>,
    state: &serde_json::Value,
    terminal: bool,
) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE task_prewarm SET next_run_at=CASE WHEN $5 AND NOT enabled THEN NULL ELSE $3 END,
        manual_requested=CASE WHEN $5 THEN FALSE ELSE manual_requested END,state=$4,updated_at=NOW()
        WHERE task_id=$1 AND generation=$2 AND (enabled OR manual_requested)",
    )
    .bind(record.task_id)
    .bind(record.generation)
    .bind(next)
    .bind(state)
    .bind(terminal)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

/// Caller holds Prewarm lock. Conditional upsert also rejects a queued/manual
/// or paced in-progress batch, whose lock is free between probe requests.
pub async fn request_manual(
    pool: &PgPool,
    task: TaskId,
    not_before: OffsetDateTime,
) -> Result<bool> {
    Ok(sqlx::query("INSERT INTO task_prewarm (task_id,manual_requested,next_run_at)
        VALUES ($1,TRUE,GREATEST(NOW(),$2)) ON CONFLICT (task_id) DO UPDATE SET
        manual_requested=TRUE, next_run_at=GREATEST(NOW(),$2), generation=uuidv7(),
        state=jsonb_build_object('server_id',task_prewarm.state->'server_id','offset',COALESCE(task_prewarm.state->'offset','0'::jsonb)), updated_at=NOW()
        WHERE NOT task_prewarm.manual_requested AND (task_prewarm.state->>'started_at' IS NULL OR task_prewarm.state->>'finished_at' IS NOT NULL)")
        .bind(task.as_uuid()).bind(not_before).execute(pool).await?.rows_affected() == 1)
}
