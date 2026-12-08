//! Atomic cron cursor and request admission. Transactions perform no external I/O.
use sqlx::PgPool;
use uuid::Uuid;
use vane_library::{
    Actions, Binding, Error, Origin, Request, Scope, State, Target,
    schedule::{Store, Trigger, next_after, normalize},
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
        let allowed: bool = sqlx::query_scalar("SELECT COALESCE((SELECT NOT held FROM recovery_admission WHERE singleton),NOT EXISTS(SELECT 1 FROM recovery_admission_audit))")
            .fetch_one(&mut *tx).await.map_err(unavailable)?;
        if !allowed {
            return Ok(None);
        }
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock_key(LockDomain::LibraryAdmission, Uuid::nil()))
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        let Some(task) = sqlx::query_as::<_, Task>("SELECT account_id,remote_root_id,remote_root_path,library_generation,incremental_schedule_generation,incremental_cron_expr FROM sync_tasks WHERE id=$1 AND enabled AND retired_at IS NULL AND incremental_cron_expr<>'' FOR SHARE")
            .bind(task_id).fetch_optional(&mut *tx).await.map_err(unavailable)? else { return Ok(None); };
        let expression = normalize("incremental_cron_expr", &task.incremental_cron_expr)
            .map_err(|_| Error::Invalid)?;
        let cursor = sqlx::query_as::<_, Cursor>(
            "SELECT * FROM library_cron_cursors WHERE task_id=$1 FOR UPDATE",
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        let generation = task.incremental_schedule_generation;
        let next = next_after(&expression, now)?;
        let Some(cursor) =
            cursor.filter(|c| c.generation == generation && c.expression == expression)
        else {
            sqlx::query("INSERT INTO library_cron_cursors(task_id,generation,expression,advanced_at,next_due) VALUES($1,$2,$3,$4,$5) ON CONFLICT(task_id) DO UPDATE SET generation=$2,expression=$3,advanced_at=$4,next_due=$5")
                .bind(task_id).bind(generation).bind(&expression).bind(now).bind(next)
                .execute(&mut *tx).await.map_err(unavailable)?;
            tx.commit().await.map_err(unavailable)?;
            return Ok(None);
        };
        validate_cursor(&cursor)?;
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
        let trigger = Trigger::new(generation, expression, due)?;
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

fn validate_cursor(c: &Cursor) -> Result<(), Error> {
    if c.task_id.is_nil()
        || c.generation.is_nil()
        || c.advanced_at < 1
        || c.expression.is_empty()
        || normalize("cron", &c.expression).map_err(|_| Error::Invalid)? != c.expression
        || next_after(&c.expression, c.advanced_at)? != c.next_due
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// Old backups have no cursor table. Stale generations are valid audit cursors;
/// polling resets them before creating work under the current configuration.
pub async fn verify_restore(pool: &PgPool) -> Result<(), DbError> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.library_cron_cursors') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if !exists {
        return Ok(());
    }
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
            validate_cursor(&row).map_err(|_| DbError::invariant("invalid cron cursor"))?;
        }
    }
}
