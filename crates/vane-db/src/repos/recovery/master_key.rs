//! Pair the database with its master key even before the first account exists.
use crate::{DbError, error::Result};
use sqlx::PgPool;
use uuid::Uuid;
use vane_core::crypto::{MasterKey, RowAad};

const CHECK: &[u8] = b"vane/master-key-check/v1";

/// Existing installations must never generate replacement key material.
pub async fn master_key_bound(pool: &PgPool) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.master_key_check)")
            .fetch_one(pool)
            .await?,
    )
}

/// Only core startup can establish a binding. Concurrent starters must verify
/// the winning record, including when they supplied different keys.
pub async fn bind_master_key(pool: &PgPool, key: &MasterKey) -> Result<()> {
    let id = Uuid::now_v7();
    let envelope = key.seal(CHECK, &RowAad::MasterKeyCheck(id))?;
    sqlx::query(
        "INSERT INTO public.master_key_check (id, envelope) VALUES ($1, $2)
         ON CONFLICT (singleton) DO NOTHING",
    )
    .bind(id)
    .bind(envelope)
    .execute(pool)
    .await?;
    verify_master_key(pool, key).await
}

pub async fn verify_master_key(pool: &PgPool, key: &MasterKey) -> Result<()> {
    let (id, envelope): (Uuid, Vec<u8>) =
        sqlx::query_as("SELECT id, envelope FROM public.master_key_check WHERE singleton")
            .fetch_optional(pool)
            .await?
            .ok_or(DbError::MasterKeyMismatch)?;
    if !key
        .open(&envelope, &RowAad::MasterKeyCheck(id))
        .is_ok_and(|value| value == CHECK)
    {
        return Err(DbError::MasterKeyMismatch);
    }
    Ok(())
}
