//! Explicit closure, fenced by the journal revision. Never sends upstream writes.
use crate::DbError;
use sqlx::PgPool;
use uuid::Uuid;
use vane_organizer::{DispositionSnapshot, ExecutionDisposition};

#[derive(Debug, thiserror::Error)]
pub enum CloseError {
    #[error("organizer execution missing")]
    Missing,
    #[error("organizer execution changed")]
    Changed,
    #[error("organizer execution is already complete")]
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
    let row: Option<(i64, i64, String, serde_json::Value)> = sqlx::query_as(
        "SELECT expected_revision,closed_revision,journal_hash,disposition FROM organizer_execution_dispositions WHERE execution_id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some((expected, closed, hash, value)) = row else {
        return Ok(None);
    };
    let stored = super::organizer_executions::get(pool, id)
        .await?
        .ok_or_else(|| DbError::invariant("disposition execution missing"))?;
    Ok(Some(restore(&stored, expected, closed, &hash, value)?))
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
    persist(pool, id, &disposition).await?;
    Ok(disposition)
}

async fn persist(
    pool: &PgPool,
    id: Uuid,
    disposition: &ExecutionDisposition,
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
    sqlx::query("INSERT INTO organizer_execution_dispositions(execution_id,expected_revision,closed_revision,journal_hash,disposition) VALUES($1,$2,$3,$4,$5)")
        .bind(id)
        .bind(revision)
        .bind(snapshot.closed_revision)
        .bind(hash)
        .bind(serde_json::to_value(snapshot).map_err(DbError::from)?)
        .execute(&mut *tx)
        .await?;
    // A committed revision change fences any pre-closure checkpoint waiting on this row.
    sqlx::query("UPDATE organizer_executions SET revision=$2,updated_at=now() WHERE id=$1")
        .bind(id)
        .bind(snapshot.closed_revision)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
