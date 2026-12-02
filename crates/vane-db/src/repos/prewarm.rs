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
const COLUMNS: &str =
    "task_id, enabled, cron_expr, interval_secs, max_items, generation, next_run_at, state";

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
        max_items=EXCLUDED.max_items, next_run_at=EXCLUDED.next_run_at, generation=uuidv7(), state='{}', updated_at=NOW()")
        .bind(task.as_uuid()).bind(policy.enabled()).bind(policy.cron_expr())
        .bind(i64::from(policy.interval_secs()) as i32).bind(i64::from(policy.max_items()) as i32)
        .bind(next).execute(pool).await?;
    Ok(())
}

pub async fn due(pool: &PgPool) -> Result<Vec<TaskId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT p.task_id FROM task_prewarm p
        JOIN sync_tasks t ON t.id=p.task_id JOIN accounts a ON a.id=t.account_id
        WHERE p.enabled AND t.enabled AND a.status=$1 AND p.next_run_at <= NOW()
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
) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE task_prewarm SET next_run_at=$3,state=$4,updated_at=NOW()
        WHERE task_id=$1 AND generation=$2 AND enabled",
    )
    .bind(record.task_id)
    .bind(record.generation)
    .bind(next)
    .bind(state)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}
