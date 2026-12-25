//! PostgreSQL adapter for durable library requests. No network work in transactions.
use crate::{DbError, LockDomain, lock::lock_key};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;
use vane_library::{
    Binding, Error, Issue, ManualOptions, ManualStore, Origin, Request, State, Store, Target,
};

mod retry;
pub use retry::retry_parent;

#[derive(Clone)]
pub struct PgStore(pub PgPool);
#[derive(FromRow)]
pub(super) struct Row {
    id: Uuid,
    caller_id: Option<Uuid>,
    organizer_request_id: Option<Uuid>,
    task_id: Uuid,
    idempotency_key: String,
    target: serde_json::Value,
    status: String,
    issue: Option<String>,
    cancel_requested: bool,
    format_version: i32,
    run_id: Option<Uuid>,
    source: String,
    scope_kind: String,
    actions: String,
    manual_options: Option<serde_json::Value>,
    cron_trigger: Option<serde_json::Value>,
    event_batch: Option<serde_json::Value>,
}
pub(super) fn decode(row: Row) -> Result<Request, Error> {
    let target: Target = serde_json::from_value(row.target).map_err(|_| Error::Invalid)?;
    if row.format_version != 1
        || row.run_id.is_some_and(|id| id != row.id)
        || target.binding.task_id != row.task_id
    {
        return Err(Error::Invalid);
    }
    let origin = match (row.source.as_str(), row.caller_id, row.organizer_request_id) {
        ("webhook", Some(caller), None) => Origin::Webhook(caller),
        ("organizer", None, Some(id)) if id == row.id => Origin::Organizer,
        ("scheduled", None, None) => Origin::Scheduled,
        ("event", None, None) => Origin::Event,
        ("manual", None, None) => Origin::Manual,
        ("cron", None, None) => Origin::Cron,
        ("event_batch", None, None) => Origin::EventBatch,
        _ => return Err(Error::Invalid),
    };
    Request::restore_with_events(
        row.id,
        origin,
        row.idempotency_key,
        target,
        serde_json::from_value(serde_json::Value::String(row.status))
            .map_err(|_| Error::Invalid)?,
        row.issue
            .map(|v| serde_json::from_value(serde_json::Value::String(v)))
            .transpose()
            .map_err(|_| Error::Invalid)?,
        row.cancel_requested,
        serde_json::from_value(serde_json::Value::String(row.scope_kind))
            .map_err(|_| Error::Invalid)?,
        serde_json::from_value(serde_json::Value::String(row.actions))
            .map_err(|_| Error::Invalid)?,
        row.manual_options
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| Error::Invalid)?,
        row.cron_trigger
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| Error::Invalid)?,
        row.event_batch
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| Error::Invalid)?,
    )
}
fn wire<T: serde::Serialize>(value: T) -> Result<String, Error> {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or(Error::Invalid)
}
fn unavailable(_: impl std::fmt::Debug) -> Error {
    Error::Unavailable
}

/// Read identity and its generation in one statement.
pub async fn binding(
    pool: &PgPool,
    task: Uuid,
    revision: String,
) -> Result<(Binding, bool), Error> {
    let (account_id, root_id, root_path, generation, enabled): (Uuid, String, String, i64, bool) =
        sqlx::query_as("SELECT account_id,remote_root_id,remote_root_path,library_generation,enabled FROM sync_tasks WHERE id=$1")
        .bind(task).fetch_optional(pool).await.map_err(unavailable)?.ok_or(Error::Changed)?;
    let binding = Binding {
        task_id: task,
        account_id,
        root_id,
        root_path,
        generation,
        revision,
    };
    binding.validate()?;
    Ok((binding, enabled))
}

#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct Client {
    pub id: Uuid,
    pub task_id: Uuid,
    pub name: String,
    pub enabled: bool,
}
pub async fn client(pool: &PgPool, id: Uuid) -> Result<Option<Client>, Error> {
    sqlx::query_as("SELECT id,task_id,name,enabled FROM library_clients WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(unavailable)
}
pub async fn authenticate(pool: &PgPool, hash: &str) -> Result<Option<Client>, Error> {
    sqlx::query_as(
        "SELECT id,task_id,name,enabled FROM library_clients WHERE token_hash=$1 AND enabled",
    )
    .bind(hash)
    .fetch_optional(pool)
    .await
    .map_err(unavailable)
}
pub async fn clients(pool: &PgPool, task: Uuid) -> Result<Vec<Client>, Error> {
    sqlx::query_as("SELECT id,task_id,name,enabled FROM library_clients WHERE task_id=$1 ORDER BY id LIMIT 100")
        .bind(task).fetch_all(pool).await.map_err(unavailable)
}
pub async fn create_client(
    pool: &PgPool,
    id: Uuid,
    task: Uuid,
    name: &str,
    hash: &str,
) -> Result<(), Error> {
    if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(Error::Invalid);
    }
    let mut tx = pool.begin().await.map_err(unavailable)?;
    let active: Option<bool> =
        sqlx::query_scalar("SELECT stop_token IS NULL FROM sync_tasks WHERE id=$1 FOR SHARE")
            .bind(task)
            .fetch_optional(&mut *tx)
            .await
            .map_err(unavailable)?;
    if active != Some(true) {
        return Err(Error::Changed);
    }
    sqlx::query("INSERT INTO library_clients(id,task_id,name,token_hash) VALUES($1,$2,$3,$4)")
        .bind(id)
        .bind(task)
        .bind(name.trim())
        .bind(hash)
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
    tx.commit().await.map_err(unavailable)?;
    Ok(())
}
pub async fn revoke(pool: &PgPool, id: Uuid) -> Result<bool, Error> {
    let mut tx = pool.begin().await.map_err(unavailable)?;
    let changed = sqlx::query("UPDATE library_clients SET enabled=false WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?
        .rows_affected();
    // Running materializers observe the same persisted cancellation flag.
    sqlx::query("UPDATE library_requests SET cancel_requested=true,retry_after=now() WHERE caller_id=$1 AND status NOT IN ('succeeded','failed','cancelled')")
        .bind(id).execute(&mut *tx).await.map_err(unavailable)?;
    sqlx::query("UPDATE sync_runs SET cancel_requested=true WHERE id IN (SELECT run_id FROM library_requests WHERE caller_id=$1 AND cancel_requested) AND finished_at IS NULL")
        .bind(id).execute(&mut *tx).await.map_err(unavailable)?;
    tx.commit().await.map_err(unavailable)?;
    Ok(changed > 0)
}

#[async_trait::async_trait]
impl Store for PgStore {
    async fn authorized(&self, request: &Request) -> Result<bool, Error> {
        match request.origin() {
            Origin::Webhook(id) => Ok(client(&self.0, id)
                .await?
                .is_some_and(|c| c.enabled && c.task_id == request.target().binding.task_id)),
            Origin::Scheduled
            | Origin::Event
            | Origin::Manual
            | Origin::Cron
            | Origin::EventBatch => Ok(true),
            Origin::Organizer => {
                let saved = super::organizer_sync::get(&self.0, request.id())
                    .await
                    .map_err(unavailable)?
                    .ok_or(Error::Invalid)?;
                let target = request.target();
                Ok((request.scope() == vane_library::Scope::Directory)
                    == saved.completion.single_level(saved.handoff.directory())
                    && saved.handoff.snapshot().task.as_ref().is_some_and(|t| {
                        t.task_id == target.binding.task_id.to_string()
                            && t.root_id == target.binding.root_id
                            && t.root_path == target.binding.root_path
                            && t.relative_path == target.relative_path
                    })
                    && saved.handoff.directory().directory_id == target.directory_id
                    && saved.completion.snapshot().rule.account_id
                        == target.binding.account_id.to_string())
            }
        }
    }
    async fn update(&self, id: Uuid, state: State, issue: Option<Issue>) -> Result<(), Error> {
        update(&self.0, id, state, issue).await
    }
    async fn get(&self, id: Uuid) -> Result<Option<Request>, Error> {
        sqlx::query_as::<_, Row>("SELECT * FROM library_requests WHERE id=$1")
            .bind(id)
            .fetch_optional(&self.0)
            .await
            .map_err(unavailable)?
            .map(decode)
            .transpose()
    }
    async fn find(&self, caller: Uuid, key: &str) -> Result<Option<Request>, Error> {
        sqlx::query_as::<_, Row>(
            "SELECT * FROM library_requests WHERE caller_id=$1 AND idempotency_key=$2",
        )
        .bind(caller)
        .bind(key)
        .fetch_optional(&self.0)
        .await
        .map_err(unavailable)?
        .map(decode)
        .transpose()
    }
    async fn accept(&self, caller: Uuid, key: &str, target: &Target) -> Result<Request, Error> {
        target.validate()?;
        vane_library::validate_key(key)?;
        let mut tx = self.0.begin().await.map_err(unavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock_key(LockDomain::LibraryAdmission, Uuid::nil()))
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        let active: Option<bool> =
            sqlx::query_scalar("SELECT stop_token IS NULL FROM sync_tasks WHERE id=$1 FOR SHARE")
                .bind(target.binding.task_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(unavailable)?;
        if active != Some(true) {
            return Err(Error::Changed);
        }
        let owner: Option<(Uuid, bool)> =
            sqlx::query_as("SELECT task_id,enabled FROM library_clients WHERE id=$1 FOR SHARE")
                .bind(caller)
                .fetch_optional(&mut *tx)
                .await
                .map_err(unavailable)?;
        if owner != Some((target.binding.task_id, true)) {
            return Err(Error::Changed);
        }
        if let Some(row) = sqlx::query_as::<_, Row>(
            "SELECT * FROM library_requests WHERE caller_id=$1 AND idempotency_key=$2",
        )
        .bind(caller)
        .bind(key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?
        {
            let original = decode(row)?;
            if original.target().relative_path != target.relative_path {
                return Err(Error::Conflict);
            }
            tx.commit().await.map_err(unavailable)?;
            return Ok(original);
        }
        let generation: Option<(i64, bool)> = sqlx::query_as(
            "SELECT library_generation,enabled FROM sync_tasks WHERE id=$1 FOR SHARE",
        )
        .bind(target.binding.task_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        if generation != Some((target.binding.generation, true)) {
            return Err(Error::Changed);
        }
        let (total, own): (i64,i64) = sqlx::query_as("SELECT count(*),count(*) FILTER(WHERE caller_id=$1) FROM library_requests WHERE status NOT IN ('succeeded','failed','cancelled')")
            .bind(caller).fetch_one(&mut *tx).await.map_err(unavailable)?;
        if total >= 10_000 || own >= 1_000 {
            return Err(Error::Capacity);
        }
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO library_requests(id,caller_id,task_id,idempotency_key,target) VALUES($1,$2,$3,$4,$5)")
            .bind(id).bind(caller).bind(target.binding.task_id).bind(key).bind(serde_json::to_value(target).map_err(unavailable)?)
            .execute(&mut *tx).await.map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Request::new(
            id,
            caller,
            key.to_owned(),
            target.clone(),
            State::Waiting,
            None,
            false,
        )
    }
}

#[async_trait::async_trait]
impl ManualStore for PgStore {
    async fn find_manual(&self, task: Uuid, key: &str) -> Result<Option<Request>, Error> {
        sqlx::query_as::<_, Row>("SELECT * FROM library_requests WHERE task_id=$1 AND source='manual' AND idempotency_key=$2")
            .bind(task).bind(key).fetch_optional(&self.0).await.map_err(unavailable)?.map(decode).transpose()
    }
    async fn accept_manual(
        &self,
        key: &str,
        target: &Target,
        options: ManualOptions,
    ) -> Result<Request, Error> {
        let request = Request::restore_with_manual(
            Uuid::now_v7(),
            Origin::Manual,
            key.to_owned(),
            target.clone(),
            State::Waiting,
            None,
            false,
            vane_library::Scope::Subtree,
            vane_library::Actions::Upsert,
            Some(options),
        )?;
        let mut tx = self.0.begin().await.map_err(unavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock_key(LockDomain::LibraryAdmission, Uuid::nil()))
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        // Replay wins over changed configuration, retirement and exhausted capacity.
        if let Some(row) = sqlx::query_as::<_, Row>("SELECT * FROM library_requests WHERE task_id=$1 AND source='manual' AND idempotency_key=$2")
            .bind(target.binding.task_id).bind(key).fetch_optional(&mut *tx).await.map_err(unavailable)? {
            let original = decode(row)?;
            original.replay_manual(options, &target.relative_path)?;
            tx.commit().await.map_err(unavailable)?;
            return Ok(original);
        }
        let binding: Option<(i64, bool)> = sqlx::query_as(
            "SELECT library_generation,stop_token IS NULL FROM sync_tasks WHERE id=$1 FOR SHARE",
        )
        .bind(target.binding.task_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        if binding != Some((target.binding.generation, true)) {
            return Err(Error::Changed);
        }
        let (total, own): (i64,i64) = sqlx::query_as("SELECT count(*),count(*) FILTER(WHERE task_id=$1 AND source='manual') FROM library_requests WHERE status NOT IN ('succeeded','failed','cancelled')")
            .bind(target.binding.task_id).fetch_one(&mut *tx).await.map_err(unavailable)?;
        if total >= 10_000 || own >= 1_000 {
            return Err(Error::Capacity);
        }
        sqlx::query("INSERT INTO library_requests(id,task_id,idempotency_key,target,source,manual_options) VALUES($1,$2,$3,$4,'manual',$5)")
            .bind(request.id()).bind(target.binding.task_id).bind(key).bind(serde_json::to_value(target).map_err(unavailable)?).bind(serde_json::to_value(options).map_err(unavailable)?)
            .execute(&mut *tx).await.map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Ok(request)
    }
}

pub use vane_library::execution::run_mode;

/// Whether this task already has any non-terminal library request
/// (`waiting`, `running`, or `needs_review`).
pub async fn has_unsettled_for_task(pool: &PgPool, task: Uuid) -> Result<bool, Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM library_requests \
         WHERE task_id=$1 AND status NOT IN ('succeeded','failed','cancelled'))",
    )
    .bind(task)
    .fetch_one(pool)
    .await
    .map_err(unavailable)
}

/// Find an unstarted, non-cancelled webhook request still waiting for the same
/// caller, task, and normalized relative directory path.
pub async fn find_waiting_webhook(
    pool: &PgPool,
    caller: Uuid,
    task: Uuid,
    relative_path: &str,
) -> Result<Option<Request>, Error> {
    sqlx::query_as::<_, Row>(
        "SELECT * FROM library_requests \
         WHERE caller_id=$1 AND task_id=$2 AND source='webhook' \
           AND status='waiting' AND run_id IS NULL AND NOT cancel_requested \
           AND target->>'relative_path'=$3 \
         ORDER BY id DESC LIMIT 1",
    )
    .bind(caller)
    .bind(task)
    .bind(relative_path)
    .fetch_optional(pool)
    .await
    .map_err(unavailable)?
    .map(decode)
    .transpose()
}

/// Highest generation sequence already used for an auto-derived window key
/// (`base_key` = 1, `base_key:2` = 2, ...). Returns `0` when unused.
pub async fn max_auto_window_seq(
    pool: &PgPool,
    caller: Uuid,
    base_key: &str,
) -> Result<u64, Error> {
    if base_key.is_empty()
        || base_key.len() > 96
        || !base_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-'))
    {
        return Err(Error::Invalid);
    }
    let prefix = format!("{base_key}:%");
    let part_index = i32::try_from(base_key.split(':').count() + 1).map_err(|_| Error::Invalid)?;
    let max_seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(CASE \
            WHEN idempotency_key=$2 THEN 1::bigint \
            WHEN split_part(idempotency_key, ':', $4) ~ '^[1-9][0-9]{0,17}$' \
                THEN split_part(idempotency_key, ':', $4)::bigint \
            ELSE 1::bigint \
         END), 0::bigint) \
         FROM library_requests \
         WHERE caller_id=$1 AND (idempotency_key=$2 OR idempotency_key LIKE $3)",
    )
    .bind(caller)
    .bind(base_key)
    .bind(prefix)
    .bind(part_index)
    .fetch_one(pool)
    .await
    .map_err(unavailable)?;
    u64::try_from(max_seq).map_err(|_| Error::Invalid)
}

pub async fn page(pool: &PgPool, task: Uuid, after: Option<Uuid>) -> Result<Vec<Request>, Error> {
    sqlx::query_as::<_, Row>("SELECT * FROM library_requests WHERE task_id=$1 AND ($2::uuid IS NULL OR id>$2) ORDER BY id LIMIT 100")
        .bind(task).bind(after).fetch_all(pool).await.map_err(unavailable)?
        .into_iter().map(decode).collect()
}

pub async fn recent_page(
    pool: &PgPool,
    task: Uuid,
    before: Option<Uuid>,
) -> Result<Vec<Request>, Error> {
    sqlx::query_as::<_, Row>("SELECT * FROM library_requests WHERE task_id=$1 AND ($2::uuid IS NULL OR id<$2) ORDER BY id DESC LIMIT 100")
        .bind(task).bind(before).fetch_all(pool).await.map_err(unavailable)?.into_iter().map(decode).collect()
}

/// Re-enable only the requests waiting for this task to be enabled.
pub async fn release_disabled(pool: &PgPool, task: Uuid) -> crate::error::Result<()> {
    sqlx::query(
        "UPDATE library_requests SET retry_after=now() WHERE task_id=$1
        AND status='waiting' AND issue='disabled'",
    )
    .bind(task)
    .execute(pool)
    .await?;
    Ok(())
}

/// A completed owner need not make its queued siblings wait for a busy retry.
pub async fn release_busy_organizer(pool: &PgPool, task: Uuid) -> Result<bool, Error> {
    sqlx::query(
        "UPDATE library_requests SET retry_after=NOW() WHERE task_id=$1
        AND source='organizer' AND status='waiting' AND issue='busy'",
    )
    .bind(task)
    .execute(pool)
    .await
    .map(|r| r.rows_affected() > 0)
    .map_err(unavailable)
}

pub async fn due(pool: &PgPool, limit: usize) -> Result<Vec<Uuid>, Error> {
    if !(1..=32).contains(&limit) {
        return Err(Error::Invalid);
    }
    sqlx::query_scalar("SELECT id FROM library_requests WHERE retry_after<=now() AND (status IN ('waiting','running') OR (status='needs_review' AND cancel_requested)) ORDER BY retry_after,id LIMIT $1")
        .bind(limit as i64).fetch_all(pool).await.map_err(unavailable)
}
/// Dispatch holds the per-request lock; cancellation is independently persistent.
pub async fn update(
    pool: &PgPool,
    id: Uuid,
    state: State,
    issue: Option<Issue>,
) -> Result<(), Error> {
    let mut tx = pool.begin().await.map_err(unavailable)?;
    sqlx::query("UPDATE library_requests q SET status=$2,issue=$3,retry_after=CASE
        WHEN cancel_requested THEN now()
        WHEN $3='rate_limited' THEN coalesce((SELECT greatest(now()+interval '2 seconds',s.sync_cooldown_until)
            FROM sync_tasks t JOIN account_quota_states s ON s.account_id=t.account_id
            WHERE t.id=q.task_id AND s.sync_cooldown_until>now()),now()+interval '30 seconds')
        WHEN $3='disabled' THEN now()+interval '60 seconds'
        WHEN $3='cloud_unavailable' THEN now()+interval '15 seconds'
        WHEN $2='running' THEN now()+interval '10 seconds'
        ELSE now()+interval '2 seconds' END,updated_at=now()
        WHERE id=$1 AND status NOT IN ('succeeded','failed','cancelled')")
        .bind(id).bind(wire(state)?).bind(issue.map(wire).transpose()?).execute(&mut *tx).await.map_err(unavailable)?;
    super::library_events::settle_in_tx(&mut tx, id, state)
        .await
        .map_err(unavailable)?;
    super::library_observations::settle_in_tx(&mut tx, id, state, issue.map(wire).transpose()?)
        .await
        .map_err(unavailable)?;
    tx.commit().await.map_err(unavailable)?;
    if let Some(issue) = issue
        && let Some(saved) = super::organizer_sync::get(pool, id)
            .await
            .map_err(unavailable)?
        && matches!(
            saved.status,
            vane_organizer::enums::OrganizerSyncStatus::Pending
                | vane_organizer::enums::OrganizerSyncStatus::Accepted
        )
    {
        let code = match issue {
            Issue::Capacity => "background_capacity",
            Issue::Busy | Issue::OrganizerBlocked => "task_busy",
            Issue::Disabled => "task_disabled",
            Issue::RateLimited => "rate_limited",
            Issue::BindingChanged => "task_binding_changed",
            Issue::ArchiveFactsChanged => "archive_facts_changed",
            Issue::ArchiveRootChanged | Issue::TargetChanged => "archive_root_changed",
            Issue::Stopping => "server_stopping",
            _ => "upstream_unavailable",
        };
        super::organizer_sync::defer_status(
            pool,
            &saved.handoff,
            saved.status,
            state == State::NeedsReview,
            code,
        )
        .await
        .map_err(unavailable)?;
    }

    Ok(())
}
pub async fn bind_run(pool: &PgPool, request: &Request) -> Result<(), Error> {
    let target = request.target();
    let n = sqlx::query("UPDATE library_requests q SET run_id=id WHERE id=$1 AND EXISTS(SELECT 1 FROM sync_runs r WHERE r.id=q.id AND r.task_id=q.task_id AND r.scope_path=$2 AND r.requested_target_id=$3 AND r.mode=$4 AND r.scope_kind=$5)")
        .bind(request.id()).bind(&target.relative_path).bind(&target.directory_id)
        .bind(run_mode(request).as_str()).bind(wire(request.scope())?)
        .execute(pool).await.map_err(unavailable)?.rows_affected();
    if n != 1 {
        return Err(Error::Changed);
    }
    if request.events().is_some() {
        sqlx::query("UPDATE task_event_jobs SET last_run_id=$1 WHERE library_request_id=$1 AND run_generation IS NOT NULL")
            .bind(request.id()).execute(pool).await.map_err(unavailable)?;
    }
    if request.origin() == Origin::Organizer {
        let saved = super::organizer_sync::get(pool, request.id())
            .await
            .map_err(unavailable)?
            .ok_or(Error::Invalid)?;
        if saved.status == vane_organizer::enums::OrganizerSyncStatus::Pending {
            super::organizer_sync::accept(pool, &saved.handoff)
                .await
                .map_err(unavailable)?;
        }
    }
    Ok(())
}
pub async fn cancel(pool: &PgPool, id: Uuid) -> Result<(), Error> {
    let mut tx = pool.begin().await.map_err(unavailable)?;
    sqlx::query("UPDATE library_requests SET cancel_requested=true,retry_after=now(),updated_at=now() WHERE id=$1 AND status NOT IN ('succeeded','failed','cancelled')")
        .bind(id).execute(&mut *tx).await.map_err(unavailable)?;
    sqlx::query("UPDATE sync_runs SET cancel_requested=true WHERE id=$1 AND finished_at IS NULL")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
    tx.commit().await.map_err(unavailable)
}
pub async fn verify_restore(pool: &PgPool) -> Result<usize, DbError> {
    crate::pool::verify_schema(pool).await?;
    super::library_cron::verify_restore(pool).await?;
    retry::verify_restore(pool).await?;
    let mode = "CASE WHEN q.source='event_batch' THEN 'EVENT' WHEN q.source='cron' THEN 'INCREMENTAL' WHEN q.source='manual' THEN q.manual_options->>'mode' ELSE 'PATH_TRIGGER' END";
    let mismatched: bool = sqlx::query_scalar(&format!(
        "SELECT EXISTS(
        SELECT 1 FROM library_requests q
        LEFT JOIN library_clients c ON c.id=q.caller_id
        LEFT JOIN sync_runs r ON r.id=q.id
        WHERE c.task_id<>q.task_id OR (r.id IS NOT NULL AND (
            r.task_id<>q.task_id OR r.mode IS DISTINCT FROM {mode}
            OR r.scope_path IS DISTINCT FROM q.target->>'relative_path'
            OR r.requested_target_id IS DISTINCT FROM q.target->>'directory_id')))"
    ))
    .fetch_one(pool)
    .await?;
    if mismatched {
        return Err(DbError::invariant(
            "library request recovery binding mismatch",
        ));
    }
    let invalid: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library_requests q JOIN sync_runs r ON r.id=q.id WHERE q.scope_kind<>r.scope_kind)").fetch_one(pool).await?;
    if invalid {
        return Err(DbError::invariant(
            "library request recovery scope mismatch",
        ));
    }
    let projection = "*";
    let mut after: Option<Uuid> = None;
    let mut count = 0;
    loop {
        let rows = sqlx::query_as::<_, Row>(&format!(
            "SELECT {projection} FROM library_requests WHERE ($1::uuid IS NULL OR id>$1) ORDER BY id LIMIT 100",
        ))
        .bind(after)
        .fetch_all(pool)
        .await?;
        if rows.is_empty() {
            return Ok(count);
        }
        for row in rows {
            after = Some(row.id);
            let request = decode(row).map_err(|_| DbError::invariant("invalid library request"))?;
            if request.origin() == Origin::Organizer
                && !PgStore(pool.clone())
                    .authorized(&request)
                    .await
                    .map_err(|_| DbError::invariant("invalid organizer library binding"))?
            {
                return Err(DbError::invariant("invalid organizer library binding"));
            }
            super::library_events::verify_request(pool, &request).await?;
            if let Some(run) =
                super::sync_runs::get(pool, vane_core::ids::SyncRunId::from_uuid(request.id()))
                    .await?
            {
                vane_library::execution::recovery(&request, &run.library_evidence()?).map_err(
                    |_| DbError::invariant("library fixed run recovery evidence mismatch"),
                )?;
            }
            count += 1;
        }
    }
}

/// Fixed organizer handoff provenance for management navigation.
pub async fn organizer_execution(pool: &PgPool, request: Uuid) -> Result<Option<Uuid>, Error> {
    sqlx::query_scalar("SELECT execution_id FROM organizer_sync_requests WHERE id=$1")
        .bind(request)
        .fetch_optional(pool)
        .await
        .map_err(unavailable)
}
/// Advisory only. Recheck eligibility on wake, including after clock changes.
pub async fn next_delay(
    pool: &sqlx::PgPool,
) -> std::result::Result<std::time::Duration, crate::DbError> {
    let seconds: i64 = sqlx::query_scalar(
        "SELECT least(60,greatest(0,ceil(extract(epoch FROM (coalesce((
            SELECT min(retry_after) FROM library_requests
            WHERE status IN ('waiting','running') OR (status='needs_review' AND cancel_requested)
        ), now()+interval '60 seconds')-now())))))::bigint",
    )
    .fetch_one(pool)
    .await?;
    Ok(std::time::Duration::from_secs(seconds as u64))
}
