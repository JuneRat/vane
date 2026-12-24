//! Event delivery and queue acknowledgments share the request transaction.
use super::library_requests::PgStore;
use crate::{DbError, LockDomain, lock::lock_key};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;
use vane_library::{enums::EventIssue, run_stats::RunStats};

use vane_library::{
    Actions, Binding, Error, Origin, Request, Scope, State, Target,
    events::{Batch, Store},
};

fn unavailable(_: impl std::fmt::Debug) -> Error {
    Error::Unavailable
}

#[async_trait::async_trait]
impl Store for PgStore {
    async fn accept_events(&self, binding: &Binding, batch: &Batch) -> Result<Request, Error> {
        let request = Request::restore_with_events(
            Uuid::now_v7(),
            Origin::EventBatch,
            batch.key(),
            Target {
                binding: binding.clone(),
                directory_id: binding.root_id.clone(),
                relative_path: String::new(),
            },
            State::Waiting,
            None,
            false,
            Scope::Selection,
            Actions::Upsert,
            None,
            None,
            Some(batch.clone()),
        )?;
        let mut tx = self.0.begin().await.map_err(unavailable)?;
        sqlx::query("LOCK TABLE recovery_admission IN SHARE MODE")
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock_key(LockDomain::LibraryAdmission, Uuid::nil()))
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        // A lost receipt replays the saved selection even if current locations changed.
        if let Some(row) = sqlx::query_as::<_, super::library_requests::Row>("SELECT * FROM library_requests WHERE task_id=$1 AND source='event_batch' AND idempotency_key=$2")
            .bind(binding.task_id).bind(request.key()).fetch_optional(&mut *tx).await.map_err(unavailable)? {
            return super::library_requests::decode(row);
        }
        let allowed: bool = sqlx::query_scalar(
            "SELECT COALESCE((SELECT NOT held FROM recovery_admission WHERE singleton), true)",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(unavailable)?;
        if !allowed {
            return Err(Error::Changed);
        }
        let source: Option<i64> = sqlx::query_scalar("SELECT generation FROM account_event_sources WHERE account_id=$1 AND enabled FOR SHARE")
            .bind(binding.account_id).fetch_optional(&mut *tx).await.map_err(unavailable)?;
        if source != Some(batch.source_generation()) {
            return Err(Error::Changed);
        }
        let task: Option<(Uuid,i64)> = sqlx::query_as("SELECT account_id,library_generation FROM sync_tasks WHERE id=$1 AND enabled FOR SHARE")
            .bind(binding.task_id).fetch_optional(&mut *tx).await.map_err(unavailable)?;
        if task != Some((binding.account_id, binding.generation)) {
            return Err(Error::Changed);
        }
        let (total,own): (i64,i64) = sqlx::query_as("SELECT count(*),count(*) FILTER(WHERE task_id=$1 AND source='event_batch') FROM library_requests WHERE status IN ('waiting','running')")
            .bind(binding.task_id).fetch_one(&mut *tx).await.map_err(unavailable)?;
        if total >= 10_000 || own > 0 {
            return Err(Error::Capacity);
        }
        sqlx::query("INSERT INTO library_requests(id,task_id,idempotency_key,target,source,scope_kind,event_batch) VALUES($1,$2,$3,$4,'event_batch','selection',$5)")
            .bind(request.id()).bind(binding.task_id).bind(request.key())
            .bind(serde_json::to_value(request.target()).map_err(unavailable)?)
            .bind(serde_json::to_value(batch).map_err(unavailable)?)
            .execute(&mut *tx).await.map_err(unavailable)?;
        for m in batch.members() {
            let changed=sqlx::query("UPDATE task_event_jobs SET library_request_id=$1,last_run_id=NULL,run_generation=$3,run_directory_id=$4,run_requires_review=$5,run_known=$6,updated_at=now() WHERE id=$2 AND generation=$3 AND task_id=$7 AND file_id=$8 AND pending AND run_generation IS NULL")
                .bind(request.id()).bind(m.job_id()).bind(m.generation()).bind(m.directory_id()).bind(m.requires_review()).bind(m.known()).bind(binding.task_id).bind(m.file_id())
                .execute(&mut *tx).await.map_err(unavailable)?.rows_affected();
            if changed != 1 {
                return Err(Error::Changed);
            }
        }
        tx.commit().await.map_err(unavailable)?;
        Ok(request)
    }
}

/// A newer hint retains pending/review fields. Repeated settlement cannot consume it.
pub(super) async fn settle_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    state: State,
) -> Result<(), DbError> {
    if !state.terminal() && state != State::NeedsReview {
        return Ok(());
    }
    // A batch can need review solely because of one member. Split results
    // only when the request owns a matching completed event run.
    let row = sqlx::query_as::<_, (Uuid, serde_json::Value, Option<serde_json::Value>)>(
        "SELECT q.task_id,q.event_batch,r.stats FROM library_requests q
         LEFT JOIN sync_runs r ON r.id=q.run_id AND r.id=q.id AND r.task_id=q.task_id
           AND r.mode='EVENT' AND r.status='COMPLETED' AND r.finished_at IS NOT NULL
           AND r.scope_kind=q.scope_kind AND r.requested_target_id=q.target->>'directory_id'
           AND r.scope_path=q.target->>'relative_path'
           AND (q.status='succeeded' OR (q.status='needs_review' AND q.issue='incomplete'))
           AND r.stats ? 'materialization_incomplete'
         WHERE q.id=$1 AND q.event_batch IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((task, value, stats)) = row else {
        return Ok(());
    };
    let batch: Batch =
        serde_json::from_value(value).map_err(|_| DbError::invariant("invalid event batch"))?;
    let stats = stats
        .map(serde_json::from_value::<RunStats>)
        .transpose()?
        .filter(|s| s.event_hints == batch.members().len() as u64);
    let mut retry_dirs = std::collections::BTreeSet::new();
    for m in batch.members() {
        let outside = stats.as_ref().is_some_and(|s| {
            s.event_outside_directories
                .iter()
                .any(|dir| dir == m.directory_id())
        });
        let issue = if matches!(state, State::Failed | State::Cancelled) {
            Some(EventIssue::Failed)
        } else if let Some(stats) = &stats {
            stats.event_issue(m.directory_id(), m.known(), m.requires_review())
        } else {
            Some(EventIssue::Review)
        };
        let current=sqlx::query_scalar::<_,bool>(
            "UPDATE task_event_jobs SET
                pending=CASE WHEN generation=$2 THEN FALSE ELSE pending END,
                needs_review=CASE WHEN generation=$2 THEN $4 ELSE needs_review END,
                issue_code=CASE WHEN generation=$2 THEN $5 ELSE issue_code END,
                run_generation=NULL,run_directory_id=NULL,run_requires_review=FALSE,run_known=FALSE,updated_at=now()
             WHERE id=$1 AND run_generation=$2 AND library_request_id=$3 RETURNING generation=$2",
        )
        .bind(m.job_id()).bind(m.generation()).bind(id)
        .bind(issue.is_some()).bind(issue.map(EventIssue::as_str))
        .fetch_optional(&mut **tx).await?;
        // A stale or replayed settlement must not schedule another scan.
        if current == Some(true) && issue.is_some() && !outside && state != State::Cancelled {
            retry_dirs.insert(m.directory_id());
        }
    }
    for directory in retry_dirs {
        super::library_observations::prioritize(tx, task, directory).await?;
    }
    Ok(())
}

/// Requests retain immutable membership even after seven-day queue cleanup.
pub(super) async fn verify_request(pool: &PgPool, request: &Request) -> Result<(), DbError> {
    let Some(batch) = request.events() else {
        return Ok(());
    };
    #[derive(sqlx::FromRow)]
    struct Claim {
        id: Uuid,
        task_id: Uuid,
        generation: i64,
        file_id: String,
        run_generation: i64,
        last_run_id: Option<Uuid>,
        run_directory_id: Option<String>,
        run_requires_review: bool,
        run_known: bool,
    }
    let claims: Vec<Claim> = sqlx::query_as("SELECT id,task_id,generation,file_id,run_generation,last_run_id,run_directory_id,run_requires_review,run_known FROM task_event_jobs WHERE library_request_id=$1 AND run_generation IS NOT NULL")
        .bind(request.id()).fetch_all(pool).await?;
    if matches!(request.state(), State::Waiting | State::Running)
        && claims.len() != batch.members().len()
    {
        return Err(DbError::invariant("event request membership missing"));
    }
    if (request.state().terminal() || request.state() == State::NeedsReview) && !claims.is_empty() {
        return Err(DbError::invariant("settled event request retains claims"));
    }
    for c in claims {
        if c.task_id != request.target().binding.task_id
            || !batch.members().iter().any(|m| {
                m.job_id() == c.id
                    && m.file_id() == c.file_id
                    && c.run_generation == m.generation()
                    && c.generation >= m.generation()
                    && c.run_directory_id.as_deref() == Some(m.directory_id())
                    && c.run_requires_review == m.requires_review()
                    && c.run_known == m.known()
            })
            || c.last_run_id.is_some_and(|r| r != request.id())
        {
            return Err(DbError::invariant("event request membership mismatch"));
        }
    }
    let run: Option<(String, Option<serde_json::Value>)> =
        sqlx::query_as("SELECT status,bfs_checkpoint FROM sync_runs WHERE id=$1")
            .bind(request.id())
            .fetch_optional(pool)
            .await?;
    if let Some((status, checkpoint)) = run
        && matches!(status.as_str(), "RUNNING" | "PAUSED_COOLDOWN")
        && checkpoint != Some(batch.checkpoint())
    {
        return Err(DbError::invariant("event request checkpoint mismatch"));
    }
    Ok(())
}
