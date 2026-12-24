//! Atomic cron cursor and request admission. Transactions perform no external I/O.
use sqlx::PgPool;
use uuid::Uuid;
use vane_library::{
    Actions, Binding, Error, Origin, Request, Scope, State, Target,
    schedule::{CronSchedule, Store},
};

use super::library_requests::PgStore;
use crate::{DbError, LockDomain, lock::lock_key};

fn unavailable(_: impl std::fmt::Debug) -> Error {
    Error::Unavailable
}

#[derive(sqlx::FromRow)]
struct Task {
    account_id: Uuid,
    remote_root_id: String,
    remote_root_path: String,
    library_generation: i64,
    incremental_schedule_generation: Uuid,
    incremental_cron_expr: String,
}
#[derive(sqlx::FromRow)]
struct Cursor {
    task_id: Uuid,
    generation: Uuid,
    expression: String,
    advanced_at: i64,
    next_due: Option<i64>,
}

/// Avoid taking admission and cursor locks for idle schedules. Poll still
/// rechecks the live task, generation and cursor inside its transaction.
/// The task trigger rotates generation on expression changes. Text equality
/// would treat a five-field expression and its normalized cursor as different.
pub async fn due_tasks(pool: &PgPool, now: i64) -> Result<Vec<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT t.id FROM sync_tasks t LEFT JOIN library_cron_cursors c ON c.task_id=t.id
        WHERE t.enabled AND t.incremental_cron_expr<>'' AND (
            c.generation IS DISTINCT FROM t.incremental_schedule_generation
            OR c.next_due <= $1)
        ORDER BY c.next_due NULLS FIRST,t.id",
    )
    .bind(now)
    .fetch_all(pool)
    .await?)
}

#[async_trait::async_trait]
impl Store for PgStore {
    async fn poll(
        &self,
        task_id: Uuid,
        revision: &str,
        now: i64,
    ) -> Result<Option<Request>, Error> {
        if now < 1 {
            return Err(Error::Invalid);
        }
        let mut tx = self.0.begin().await.map_err(unavailable)?;
        // Also fences offline recovery preparation, including an absent latch row.
        sqlx::query("LOCK TABLE recovery_admission IN SHARE MODE")
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        let allowed: bool = sqlx::query_scalar(
            "SELECT COALESCE((SELECT NOT held FROM recovery_admission WHERE singleton), true)",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(unavailable)?;
        if !allowed {
            return Ok(None);
        }
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock_key(LockDomain::LibraryAdmission, Uuid::nil()))
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        let Some(task) = sqlx::query_as::<_, Task>("SELECT account_id,remote_root_id,remote_root_path,library_generation,incremental_schedule_generation,incremental_cron_expr FROM sync_tasks WHERE id=$1 AND enabled AND incremental_cron_expr<>'' FOR SHARE")
            .bind(task_id).fetch_optional(&mut *tx).await.map_err(unavailable)? else { return Ok(None); };
        let schedule = CronSchedule::parse(&task.incremental_cron_expr)?;
        let cursor = sqlx::query_as::<_, Cursor>(
            "SELECT * FROM library_cron_cursors WHERE task_id=$1 FOR UPDATE",
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        let generation = task.incremental_schedule_generation;
        let Some(cursor) =
            cursor.filter(|c| c.generation == generation && c.expression == schedule.expression())
        else {
            let next = schedule.next_after(now)?;
            sqlx::query("INSERT INTO library_cron_cursors(task_id,generation,expression,advanced_at,next_due) VALUES($1,$2,$3,$4,$5) ON CONFLICT(task_id) DO UPDATE SET generation=$2,expression=$3,advanced_at=$4,next_due=$5")
                .bind(task_id).bind(generation).bind(schedule.expression()).bind(now).bind(next)
                .execute(&mut *tx).await.map_err(unavailable)?;
            tx.commit().await.map_err(unavailable)?;
            return Ok(None);
        };
        validate_cursor(&cursor, &schedule)?;
        let Some(due) = cursor.next_due.filter(|due| *due <= now) else {
            return Ok(None);
        };
        let (total, own): (i64, i64) = sqlx::query_as("SELECT count(*),count(*) FILTER(WHERE task_id=$1 AND source='cron') FROM library_requests WHERE status NOT IN ('succeeded','failed','cancelled')")
            .bind(task_id).fetch_one(&mut *tx).await.map_err(unavailable)?;
        if own > 0 {
            return Ok(None);
        }
        if total >= 10_000 {
            return Err(Error::Capacity);
        }
        let next = schedule.next_after(now)?;
        let trigger = schedule.trigger(generation, due)?;
        let target = Target {
            directory_id: task.remote_root_id.clone(),
            relative_path: String::new(),
            binding: Binding {
                task_id,
                account_id: task.account_id,
                root_id: task.remote_root_id,
                root_path: task.remote_root_path,
                generation: task.library_generation,
                revision: revision.to_owned(),
            },
        };
        let request = Request::restore_with_metadata(
            Uuid::now_v7(),
            Origin::Cron,
            trigger.key(),
            target,
            State::Waiting,
            None,
            false,
            Scope::Subtree,
            Actions::Upsert,
            None,
            Some(trigger),
        )?;
        sqlx::query("INSERT INTO library_requests(id,task_id,idempotency_key,target,source,cron_trigger) VALUES($1,$2,$3,$4,'cron',$5)")
            .bind(request.id()).bind(task_id).bind(request.key())
            .bind(serde_json::to_value(request.target()).map_err(unavailable)?)
            .bind(serde_json::to_value(request.cron()).map_err(unavailable)?)
            .execute(&mut *tx).await.map_err(unavailable)?;
        sqlx::query("UPDATE library_cron_cursors SET advanced_at=$2,next_due=$3 WHERE task_id=$1")
            .bind(task_id)
            .bind(now)
            .bind(next)
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Ok(Some(request))
    }
}

fn validate_cursor(c: &Cursor, schedule: &CronSchedule) -> Result<(), Error> {
    if c.task_id.is_nil()
        || c.generation.is_nil()
        || c.advanced_at < 1
        || schedule.expression() != c.expression
        || schedule.next_after(c.advanced_at)? != c.next_due
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// Stale generations retain their own schedule until the next poll resets them.
pub async fn verify_restore(pool: &PgPool) -> Result<(), DbError> {
    crate::pool::verify_schema(pool).await?;
    let mut after: Option<Uuid> = None;
    loop {
        let rows = sqlx::query_as::<_, Cursor>(
            "SELECT * FROM library_cron_cursors WHERE ($1::uuid IS NULL OR task_id>$1) ORDER BY task_id LIMIT 100",
        )
        .bind(after)
        .fetch_all(pool)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            after = Some(row.task_id);
            CronSchedule::parse(&row.expression)
                .and_then(|schedule| validate_cursor(&row, &schedule))
                .map_err(|_| DbError::invariant("invalid cron cursor"))?;
        }
    }
}
