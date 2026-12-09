//! Immutable copy receipts; every external observation happens before this port.
//! Catalogue restoration checks fixed columns, complete protocol and exact proofs.
use crate::{DbError, error::Result};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vane_cloud::recovery_journal::{
    Error,
    disposition::{Attempt, Completion, Preparation, Protocol},
};
use vane_core::{crypto::MasterKey, ids::AccountId};

mod read;
pub(super) use read::verify_on;
pub use read::{catalogue, require_no_file_references, verify_restore};

const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;
const MAX_PREPARATIONS: i64 = 4096;

fn decode<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| Error::Invalid.into())
}
fn encode(value: &impl Serialize) -> Result<Value> {
    let value = serde_json::to_value(value).map_err(|_| Error::Invalid)?;
    // PostgreSQL JSONB rendering can add spaces; the schema also enforces
    // the final byte budget before committing a receipt.
    if serde_json::to_vec(&value)
        .map_err(|_| Error::Invalid)?
        .len()
        > MAX_SNAPSHOT_BYTES
    {
        return Err(Error::Invalid.into());
    }
    Ok(value)
}

async fn append_budget(conn: &mut PgConnection, value: &Value, preparation: bool) -> Result<()> {
    let (count, bytes): (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM credential_recovery_preparations),COALESCE((SELECT sum(octet_length(snapshot::text)) FROM credential_recovery_preparations),0)::BIGINT+COALESCE((SELECT sum(octet_length(snapshot::text)) FROM credential_recovery_archive_attempts),0)::BIGINT+COALESCE((SELECT sum(octet_length(snapshot::text)) FROM credential_recovery_completions),0)::BIGINT+octet_length($1::JSONB::text)")
        .bind(value).fetch_one(conn).await?;
    if (preparation && count >= MAX_PREPARATIONS) || bytes > 64 * 1024 * 1024 {
        return Err(Error::Invalid.into());
    }
    Ok(())
}

/// Current held epoch first, then account. No network/filesystem work in the tx.
async fn fence<'a>(
    pool: &'a PgPool,
    key: &MasterKey,
    account: Uuid,
    epoch: Uuid,
    proof: &vane_cloud::recovery_authorization::AuthorizationSnapshot,
    binding: &str,
) -> Result<sqlx::Transaction<'a, sqlx::Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='3s'")
        .execute(&mut *tx)
        .await?;
    let current: Option<Uuid> = sqlx::query_scalar(
        "SELECT epoch FROM recovery_admission WHERE singleton AND held FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?;
    if current != Some(epoch) {
        return Err(Error::NotHeld.into());
    }
    super::recovery::checked_prepared_on(&mut tx, epoch).await?;
    let found: Option<Uuid> = sqlx::query_scalar("SELECT id FROM accounts WHERE id=$1 FOR UPDATE")
        .bind(account)
        .fetch_optional(&mut *tx)
        .await?;
    if found != Some(account) {
        return Err(Error::Missing.into());
    }
    let input =
        super::credential_recovery_journal::load_on(&mut tx, key, AccountId::from_uuid(account))
            .await?
            .input;
    if input.authorization().snapshot() != proof || input.binding_digest() != binding {
        return Err(Error::Changed.into());
    }
    Ok(tx)
}

/// Persist the original confirmation. Exact receipt retries do not create rows.
pub async fn prepare(
    pool: &PgPool,
    key: &MasterKey,
    preparation: &Preparation,
) -> Result<Preparation> {
    let s = preparation.snapshot();
    let r = &s.review;
    let mut tx = fence(
        pool,
        key,
        r.account_id,
        r.epoch,
        &r.authorization,
        &r.binding_digest,
    )
    .await?;
    let protocols = read::load_account_on(&mut tx, r.account_id).await?;
    if let Some(saved) = protocols
        .iter()
        .find(|p| p.preparation().snapshot().id == s.id)
    {
        if saved.preparation() != preparation {
            return Err(Error::Changed.into());
        }
        let saved = saved.preparation().clone();
        tx.commit().await?;
        return Ok(saved);
    }
    if protocols.iter().any(|p| p.completion().is_none()) {
        return Err(Error::Busy.into());
    }
    // A retained source can never be assigned to another preparation, including
    // a new epoch. A later ordinary refresh must use a fresh source identity.
    if protocols.iter().any(|p| {
        p.preparation()
            .snapshot()
            .review
            .observation
            .sources
            .iter()
            .any(|old| r.observation.sources.iter().any(|new| old.name == new.name))
    }) {
        return Err(Error::Changed.into());
    }
    let value = encode(s)?;
    append_budget(&mut tx, &value, true).await?;
    sqlx::query("INSERT INTO credential_recovery_preparations(id,epoch,account_id,auth_session_id,review_hash,snapshot_hash,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(s.id).bind(r.epoch).bind(r.account_id).bind(r.authorization.auth_session_id)
        .bind(&s.review_hash).bind(preparation.hash()?).bind(value)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(preparation.clone())
}

/// Caller retains the returned Attempt before any EXCL target creation.
pub async fn attempt(pool: &PgPool, key: &MasterKey, attempt: &Attempt) -> Result<Attempt> {
    let s = attempt.snapshot();
    let r = &s.review;
    let mut tx = fence(
        pool,
        key,
        r.account_id,
        r.epoch,
        &r.authorization,
        &r.binding_digest,
    )
    .await?;
    let protocols = read::load_account_on(&mut tx, r.account_id).await?;
    let protocol = protocols
        .iter()
        .find(|p| p.preparation().snapshot().id == s.preparation_id)
        .ok_or(Error::Missing)?;
    if let Some(saved) = protocol.attempts().iter().find(|a| a.snapshot().id == s.id) {
        if saved != attempt {
            return Err(Error::Changed.into());
        }
        let saved = saved.clone();
        tx.commit().await?;
        return Ok(saved);
    }
    if protocol.completion().is_some() {
        return Err(Error::Changed.into());
    }
    Attempt::restore(s.clone(), protocol.preparation(), protocol.attempts())?;
    let value = encode(s)?;
    append_budget(&mut tx, &value, false).await?;
    sqlx::query("INSERT INTO credential_recovery_archive_attempts(id,preparation_id,account_id,epoch,auth_session_id,ordinal,review_hash,snapshot_hash,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(s.id).bind(s.preparation_id).bind(r.account_id).bind(r.epoch).bind(r.authorization.auth_session_id)
        .bind(i16::try_from(s.ordinal).map_err(|_| Error::Invalid)?).bind(&s.review_hash).bind(attempt.hash()?).bind(value)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(attempt.clone())
}

/// Commit only after complete copies and their directory have been fsynced and
/// observed again. This receipt does not replay or remove original credentials.
pub async fn complete(
    pool: &PgPool,
    key: &MasterKey,
    completion: &Completion,
) -> Result<Completion> {
    let s = completion.snapshot();
    let r = &s.review;
    let mut tx = fence(
        pool,
        key,
        r.account_id,
        r.epoch,
        &r.authorization,
        &r.binding_digest,
    )
    .await?;
    let protocols = read::load_account_on(&mut tx, r.account_id).await?;
    let protocol = protocols
        .iter()
        .find(|p| p.preparation().snapshot().id == s.preparation_id)
        .ok_or(Error::Missing)?;
    if let Some(saved) = protocol.completion() {
        if saved != completion {
            return Err(Error::Changed.into());
        }
        let saved = saved.clone();
        tx.commit().await?;
        return Ok(saved);
    }
    Completion::restore(s.clone(), protocol.preparation(), protocol.attempts())?;
    let value = encode(s)?;
    append_budget(&mut tx, &value, false).await?;
    sqlx::query("INSERT INTO credential_recovery_completions(id,preparation_id,final_attempt_id,account_id,epoch,auth_session_id,review_hash,snapshot_hash,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(s.id).bind(s.preparation_id).bind(s.final_attempt_id).bind(r.account_id).bind(r.epoch).bind(r.authorization.auth_session_id)
        .bind(&s.review_hash).bind(completion.hash()?).bind(value)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(completion.clone())
}

/// Reauthorize only memory settlement; immutable historical receipts survive
/// current-version/epoch changes. There is no filesystem or network I/O here.
pub async fn settlement_fence(
    pool: &PgPool,
    key: &MasterKey,
    review: &vane_cloud::recovery_journal::service::SettlementReview,
) -> Result<()> {
    let s = review.snapshot();
    let mut tx = fence(
        pool,
        key,
        s.account_id,
        s.epoch,
        &s.authorization,
        &s.binding_digest,
    )
    .await?;
    let protocols = read::load_account_on(&mut tx, s.account_id).await?;
    let protocol = protocols
        .iter()
        .find(|p| p.preparation().snapshot().id == s.preparation_id)
        .ok_or(Error::Missing)?;
    let completion = protocol.completion().ok_or(Error::Changed)?;
    if protocol.preparation().hash()? != s.preparation_hash
        || completion.snapshot().id != s.completion_id
        || completion.hash()? != s.completion_hash
    {
        return Err(Error::Changed.into());
    }
    tx.commit().await?;
    Ok(())
}
