use super::*;
#[async_trait::async_trait]
impl vane_library::retry::RetryStore for PgStore {
    async fn find_retry(&self, task: Uuid, key: &str) -> Result<Option<(Uuid, Request)>, Error> {
        let relation: Option<(Uuid, Uuid)> = sqlx::query_as("SELECT original_request_id,request_id FROM library_request_retries WHERE task_id=$1 AND idempotency_key=$2")
            .bind(task).bind(key).fetch_optional(&self.0).await.map_err(unavailable)?;
        match relation {
            Some((original, id)) => {
                let old = self.get(original).await?.ok_or(Error::Invalid)?;
                let next = self.get(id).await?.ok_or(Error::Invalid)?;
                vane_library::retry::validate_relation(&old, &next)?;
                if next.target().binding.task_id != task || next.key() != key {
                    return Err(Error::Invalid);
                }
                Ok(Some((original, next)))
            }
            None => Ok(None),
        }
    }
    async fn accept_retry(&self, original: &Request, next: &Request) -> Result<Request, Error> {
        vane_library::retry::validate_relation(original, next)?;
        if next.state() != State::Waiting || next.cancelled() || next.issue().is_some() {
            return Err(Error::Invalid);
        }
        let task = original.target().binding.task_id;
        let mut tx = self.0.begin().await.map_err(unavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock_key(LockDomain::LibraryAdmission, Uuid::nil()))
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        let replay: Option<(Uuid,Uuid)>=sqlx::query_as("SELECT original_request_id,request_id FROM library_request_retries WHERE task_id=$1 AND idempotency_key=$2")
            .bind(task).bind(next.key()).fetch_optional(&mut *tx).await.map_err(unavailable)?;
        if let Some((parent, id)) = replay {
            if parent != original.id() {
                return Err(Error::Conflict);
            }
            let row = sqlx::query_as::<_, Row>("SELECT * FROM library_requests WHERE id=$1")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(unavailable)?;
            let replay = decode(row)?;
            vane_library::retry::validate_relation(original, &replay)?;
            if replay.key() != next.key() {
                return Err(Error::Invalid);
            }
            tx.commit().await.map_err(unavailable)?;
            return Ok(replay);
        }
        let allowed: bool=sqlx::query_scalar("SELECT COALESCE((SELECT NOT held FROM recovery_admission WHERE singleton),NOT EXISTS(SELECT 1 FROM recovery_admission_audit))").fetch_one(&mut *tx).await.map_err(unavailable)?;
        if !allowed {
            return Err(Error::Changed);
        }
        let old = sqlx::query_as::<_, Row>("SELECT * FROM library_requests WHERE id=$1 FOR SHARE")
            .bind(original.id())
            .fetch_one(&mut *tx)
            .await
            .map_err(unavailable)?;
        let old = decode(old)?;
        let _ = vane_library::retry::plan(&old, next.key(), &next.target().binding)?;
        if old.target() != original.target()
            || old.origin() != original.origin()
            || old.manual() != original.manual()
            || old.scope() != original.scope()
            || old.actions() != original.actions()
        {
            return Err(Error::Changed);
        }
        if let Some(run) = sqlx::query_as::<_, crate::rows::SyncRunRow>(
            "SELECT * FROM sync_runs WHERE id=$1 FOR SHARE",
        )
        .bind(original.id())
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?
        {
            let evidence = run.library_evidence().map_err(|_| Error::Invalid)?;
            if vane_library::execution::recovery(&old, &evidence)?
                != vane_library::execution::Recovery::Settled
            {
                return Err(Error::Changed);
            }
        }
        let generation: Option<(i64, bool)> = sqlx::query_as(
            "SELECT library_generation,retired_at IS NULL FROM sync_tasks WHERE id=$1 FOR SHARE",
        )
        .bind(task)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        if generation != Some((original.target().binding.generation, true)) {
            return Err(Error::Changed);
        }
        if let Origin::Webhook(caller) = original.origin() {
            let enabled: Option<bool> = sqlx::query_scalar(
                "SELECT enabled FROM library_clients WHERE id=$1 AND task_id=$2 FOR SHARE",
            )
            .bind(caller)
            .bind(task)
            .fetch_optional(&mut *tx)
            .await
            .map_err(unavailable)?;
            if enabled != Some(true) {
                return Err(Error::Changed);
            }
        }
        let (total,own):(i64,i64)=sqlx::query_as("SELECT count(*),count(*) FILTER(WHERE task_id=$1) FROM library_requests WHERE status NOT IN ('succeeded','failed','cancelled')")
            .bind(task).fetch_one(&mut *tx).await.map_err(unavailable)?;
        if total >= 10_000 || own >= 1_000 {
            return Err(Error::Capacity);
        }
        // A key already used by another request in the task cannot be silently retargeted.
        let used: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM library_requests WHERE task_id=$1 AND idempotency_key=$2)",
        )
        .bind(task)
        .bind(next.key())
        .fetch_one(&mut *tx)
        .await
        .map_err(unavailable)?;
        if used {
            return Err(Error::Conflict);
        }
        let source = match next.origin() {
            Origin::Manual => "manual",
            Origin::Webhook(_) => "webhook",
            Origin::Scheduled => "scheduled",
            Origin::Event => "event",
            _ => return Err(Error::Invalid),
        };
        sqlx::query("INSERT INTO library_requests(id,caller_id,task_id,idempotency_key,target,source,scope_kind,actions,manual_options) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(next.id()).bind(next.caller_id()).bind(task).bind(next.key()).bind(serde_json::to_value(next.target()).map_err(unavailable)?)
            .bind(source).bind(wire(next.scope())?).bind(wire(next.actions())?).bind(next.manual().map(serde_json::to_value).transpose().map_err(unavailable)?)
            .execute(&mut *tx).await.map_err(unavailable)?;
        sqlx::query("INSERT INTO library_request_retries(request_id,original_request_id,task_id,idempotency_key) VALUES($1,$2,$3,$4)")
            .bind(next.id()).bind(original.id()).bind(task).bind(next.key()).execute(&mut *tx).await.map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Ok(next.clone())
    }
}

pub async fn retry_parent(pool: &PgPool, id: Uuid) -> Result<Option<Uuid>, Error> {
    sqlx::query_scalar(
        "SELECT original_request_id FROM library_request_retries WHERE request_id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(unavailable)
}

pub(super) async fn verify_restore(pool: &PgPool) -> Result<(), DbError> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.library_request_retries') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if !exists {
        return Ok(());
    }
    let mut cursor: Option<Uuid> = None;
    loop {
        let rows:Vec<(Uuid,Uuid,Uuid,String)>=sqlx::query_as("SELECT request_id,original_request_id,task_id,idempotency_key FROM library_request_retries WHERE ($1::uuid IS NULL OR request_id>$1) ORDER BY request_id LIMIT 100")
            .bind(cursor).fetch_all(pool).await?;
        if rows.is_empty() {
            return Ok(());
        }
        for (id, original, task, key) in rows {
            cursor = Some(id);
            let store = PgStore(pool.clone());
            let old = store
                .get(original)
                .await
                .map_err(|_| DbError::invariant("invalid retry original"))?
                .ok_or_else(|| DbError::invariant("missing retry original"))?;
            let next = store
                .get(id)
                .await
                .map_err(|_| DbError::invariant("invalid retry request"))?
                .ok_or_else(|| DbError::invariant("missing retry request"))?;
            vane_library::retry::validate_relation(&old, &next)
                .map_err(|_| DbError::invariant("retry changed original target or options"))?;
            if next.key() != key || next.target().binding.task_id != task {
                return Err(DbError::invariant("retry provenance mismatch"));
            }
        }
    }
}
