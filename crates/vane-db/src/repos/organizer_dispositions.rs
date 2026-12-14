//! Explicit closure, fenced by the journal revision. Never sends upstream writes.
use crate::DbError;
use sqlx::PgPool;
use uuid::Uuid;
use vane_organizer::{
    DispositionSnapshot, ExecutionDisposition, ExecutionReview, ReviewExecution, ReviewStore,
    ReviewStoreError,
};

#[derive(Debug, thiserror::Error)]
pub enum CloseError {
    #[error("organizer execution missing")]
    Missing,
    #[error("organizer execution changed")]
    Changed,
    #[error("organizer execution has unresolved writes or is complete")]
    Ineligible,
    #[error(transparent)]
    Database(#[from] DbError),
}
impl From<sqlx::Error> for CloseError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.into())
    }
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<ExecutionDisposition>, DbError> {
    let row: Option<(i64,i64,String,serde_json::Value)> = sqlx::query_as(
        "SELECT expected_revision,closed_revision,journal_hash,disposition FROM organizer_execution_dispositions WHERE execution_id=$1"
    ).bind(id).fetch_optional(pool).await?;
    let Some((expected, closed, hash, value)) = row else {
        return Ok(None);
    };
    let stored = super::organizer_executions::get(pool, id)
        .await?
        .ok_or_else(|| DbError::invariant("disposition execution missing"))?;
    let disposition = restore(&stored, expected, closed, &hash, value)?;
    let audited: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM organizer_execution_checkpoints WHERE execution_id=$1 AND revision=$2 AND state_hash=$4 AND status=$5) AND EXISTS(SELECT 1 FROM organizer_execution_checkpoints WHERE execution_id=$1 AND revision=$3 AND state_hash=$4 AND status=$5 AND detail_json=$6)")
        .bind(id).bind(expected).bind(closed).bind(&hash)
        .bind(stored.journal.snapshot().status.as_str())
        .bind(serde_json::json!({"disposition":disposition.snapshot()}))
        .fetch_one(pool).await?;
    if !audited {
        return Err(DbError::invariant("disposition audit mismatch"));
    }
    Ok(Some(disposition))
}

pub(super) fn restore(
    stored: &super::organizer_executions::StoredExecution,
    expected: i64,
    closed: i64,
    hash: &str,
    value: serde_json::Value,
) -> Result<ExecutionDisposition, DbError> {
    let snapshot: DispositionSnapshot = serde_json::from_value(value)?;
    if snapshot.expected_revision != expected
        || snapshot.closed_revision != closed
        || snapshot.journal_hash != hash
    {
        return Err(DbError::invariant("disposition row mismatch"));
    }
    Ok(ExecutionDisposition::restore(
        &stored.journal,
        stored.environment,
        stored.revision,
        snapshot,
    )?)
}

/// The caller holds the organizer, root registry and claimed task session locks.
pub async fn close(
    pool: &PgPool,
    id: Uuid,
    revision: i64,
    hash: &str,
) -> Result<ExecutionDisposition, CloseError> {
    let stored = super::organizer_executions::get(pool, id)
        .await?
        .ok_or(CloseError::Missing)?;
    if let Some(existing) = get(pool, id).await? {
        return if existing.snapshot().expected_revision == revision
            && existing.snapshot().journal_hash == hash
            && existing.review().is_none()
        {
            Ok(existing)
        } else {
            Err(CloseError::Changed)
        };
    }
    if stored.revision != revision || stored.journal.hash().map_err(DbError::from)? != hash {
        return Err(CloseError::Changed);
    }
    let disposition = ExecutionDisposition::abandon_remaining(
        &stored.journal,
        stored.environment,
        revision,
        hash,
    )
    .map_err(|_| CloseError::Ineligible)?;
    persist(pool, id, &disposition, None).await?;
    Ok(disposition)
}

async fn persist(
    pool: &PgPool,
    id: Uuid,
    disposition: &ExecutionDisposition,
    reviewed: Option<&ReviewExecution>,
) -> Result<(), CloseError> {
    let snapshot = disposition.snapshot();
    let revision = snapshot.expected_revision;
    let hash = &snapshot.journal_hash;
    let mut tx = pool.begin().await?;
    let current: (i64, String) = sqlx::query_as(
        "SELECT revision,state_hash FROM organizer_executions WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if current != (revision, hash.to_owned()) {
        return Err(CloseError::Changed);
    }
    if let Some(execution) = reviewed {
        let binding = execution
            .plan()
            .snapshot()
            .binding
            .as_ref()
            .ok_or(CloseError::Changed)?;
        let rule_id = Uuid::parse_str(&binding.rule_id).map_err(|_| CloseError::Changed)?;
        let account_id = Uuid::parse_str(&binding.account_id).map_err(|_| CloseError::Changed)?;
        let rule = super::organizer::get_for_share(&mut tx, rule_id)
            .await?
            .ok_or(CloseError::Changed)?
            .rule()?;
        if rule.binding().map_err(DbError::from)? != *binding {
            return Err(CloseError::Changed);
        }
        let account: Option<(String, String)> =
            sqlx::query_as("SELECT status,driver_kind FROM accounts WHERE id=$1 FOR SHARE")
                .bind(account_id)
                .fetch_optional(&mut *tx)
                .await?;
        if account
            != Some((
                vane_cloud::enums::AccountStatus::Active.as_str().into(),
                vane_core::enums::DriverKind::Open115.as_str().into(),
            ))
        {
            return Err(CloseError::Changed);
        }
    }
    sqlx::query("INSERT INTO organizer_execution_dispositions(execution_id,expected_revision,closed_revision,journal_hash,disposition) VALUES($1,$2,$3,$4,$5)")
        .bind(id).bind(revision).bind(snapshot.closed_revision).bind(hash)
        .bind(serde_json::to_value(snapshot).map_err(DbError::from)?).execute(&mut *tx).await?;
    // A committed revision change fences any pre-closure checkpoint waiting on this row.
    sqlx::query("UPDATE organizer_executions SET revision=$2,updated_at=now() WHERE id=$1")
        .bind(id)
        .bind(snapshot.closed_revision)
        .execute(&mut *tx)
        .await?;
    super::organizer_executions::append_checkpoint(
        &mut tx,
        id,
        serde_json::json!({"disposition":snapshot}),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Organizer owns review decisions; this adapter only restores and commits them.
pub struct PgReviewStore(pub PgPool);

#[async_trait::async_trait]
impl ReviewStore for PgReviewStore {
    async fn load(&self, id: Uuid) -> Result<Option<ReviewExecution>, ReviewStoreError> {
        super::organizer_executions::get(&self.0, id)
            .await
            .map_err(|_| ReviewStoreError::Storage)?
            .map(|stored| {
                ReviewExecution::new(
                    stored.plan,
                    stored.journal,
                    stored.environment,
                    stored.revision,
                )
                .map_err(|_| ReviewStoreError::Storage)
            })
            .transpose()
    }
    async fn closed(&self, id: Uuid) -> Result<Option<ExecutionDisposition>, ReviewStoreError> {
        get(&self.0, id)
            .await
            .map_err(|_| ReviewStoreError::Storage)
    }
    async fn close(
        &self,
        id: Uuid,
        execution: &ReviewExecution,
        review: &ExecutionReview,
    ) -> Result<ExecutionDisposition, ReviewStoreError> {
        if execution.journal().snapshot().execution_id != id.to_string() {
            return Err(ReviewStoreError::Changed);
        }
        let disposition = ExecutionDisposition::abandon_reviewed(
            execution.journal(),
            execution.environment(),
            execution.revision(),
            &review.snapshot().journal_hash,
            review,
        )
        .map_err(|_| ReviewStoreError::Changed)?;
        persist(&self.0, id, &disposition, Some(execution))
            .await
            .map_err(|error| match error {
                CloseError::Missing => ReviewStoreError::Missing,
                CloseError::Changed | CloseError::Ineligible => ReviewStoreError::Changed,
                CloseError::Database(_) => ReviewStoreError::Storage,
            })?;
        Ok(disposition)
    }
}
