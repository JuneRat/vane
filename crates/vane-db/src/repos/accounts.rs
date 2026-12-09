//! `accounts` + `account_quota_states` repository.

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_cloud::{
    account::{Account, RateLimits},
    credentials::Credentials,
};
use vane_core::{
    crypto::MasterKey,
    enums::{AccountStatus, IpScope},
    ids::AccountId,
};

use crate::{
    error::{DbError, Result},
    json::QuotaConfigJson,
    rows::{AccountQuotaStateRow, AccountRow, seal_credentials},
};

/// Outcome of the compare-and-set credential update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshCas {
    /// The new envelope was persisted and `token_version` bumped.
    Applied,
    /// Account row does not exist.
    NotFound,
    /// Another writer advanced `token_version` first.
    VersionConflict,
}

/// Insert an account together with its 1:1 quota-state row (single transaction).
pub async fn insert(pool: &PgPool, account: &Account, key: &MasterKey) -> Result<AccountRow> {
    let mut tx = pool.begin().await?;
    let row = insert_in(&mut tx, account, key).await?;
    tx.commit().await?;
    Ok(row)
}

pub(super) async fn insert_in(
    conn: &mut sqlx::PgConnection,
    account: &Account,
    key: &MasterKey,
) -> Result<AccountRow> {
    let enc = seal_credentials(key, account.id(), account.credentials())?;
    let row = sqlx::query_as::<_, AccountRow>(
        "INSERT INTO accounts (id, name, driver_kind, status, credentials_enc, token_version,
                               refresh_token_expires_at, ip_scope, quota_config, quota_revision)
         VALUES ($1, $2, $3, $4, $5, 1, $6, $7, $8, $9)
         RETURNING id, created_at, updated_at, name, driver_kind, status, credentials_enc,
                   token_version, refresh_token_expires_at, ip_scope, quota_config, quota_revision",
    )
    .bind(account.id().as_uuid())
    .bind(account.name())
    .bind(account.driver_kind().as_str())
    .bind(account.status().as_str())
    .bind(&enc)
    .bind(account.credentials().refresh_token_expires_at())
    .bind(account.ip_scope().as_str())
    .bind(QuotaConfigJson::from_limits(account.limits()).to_value())
    .bind(account.quota_revision().get() as i64)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query("INSERT INTO account_quota_states (account_id) VALUES ($1) ON CONFLICT (account_id) DO NOTHING")
        .bind(account.id().as_uuid())
        .execute(&mut *conn)
        .await?;
    Ok(row)
}

/// Fetch one account row.
pub async fn get(pool: &PgPool, id: AccountId) -> Result<Option<AccountRow>> {
    sqlx::query_as::<_, AccountRow>("SELECT * FROM accounts WHERE id = $1")
        .bind(id.as_uuid())
        .fetch_optional(pool)
        .await
        .map_err(Into::into)
}

/// Fetch one account row by its unique name.
pub async fn get_by_name(pool: &PgPool, name: &str) -> Result<Option<AccountRow>> {
    sqlx::query_as::<_, AccountRow>("SELECT * FROM accounts WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await
        .map_err(Into::into)
}

/// All account rows, ordered by name.
pub async fn list(pool: &PgPool) -> Result<Vec<AccountRow>> {
    sqlx::query_as::<_, AccountRow>("SELECT * FROM accounts ORDER BY name")
        .fetch_all(pool)
        .await
        .map_err(Into::into)
}

/// Read-only recovery of accounts before migration 0033 assigns revision 1.
/// Never supplies a default for a missing or invalid current-schema field.
pub async fn list_for_restore(pool: &PgPool) -> Result<Vec<AccountRow>> {
    let (has_revision, applied_revision, newer_migration): (bool, bool, bool) = sqlx::query_as(
        "SELECT EXISTS(SELECT 1 FROM pg_attribute
            WHERE attrelid='public.accounts'::regclass AND attname='quota_revision' AND NOT attisdropped),
            EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version=33 AND success),
            EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version>=33)",
    )
    .fetch_one(pool)
    .await?;
    if has_revision != applied_revision || (newer_migration && !applied_revision) {
        return Err(DbError::invariant(
            "restored account quota revision mismatch",
        ));
    }
    if has_revision {
        return list(pool).await;
    }
    sqlx::query_as::<_, AccountRow>(
        "SELECT accounts.*, 1::BIGINT AS quota_revision FROM accounts ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Rename an account (unique; a duplicate surfaces as `UniqueViolation`).
pub async fn set_name(pool: &PgPool, id: AccountId, name: &str) -> Result<bool> {
    let n = sqlx::query("UPDATE accounts SET name = $2, updated_at = NOW() WHERE id = $1")
        .bind(id.as_uuid())
        .bind(name)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Overwrite the status column; returns whether a row matched.
pub async fn set_status(pool: &PgPool, id: AccountId, status: AccountStatus) -> Result<bool> {
    let n = sqlx::query("UPDATE accounts SET status = $2, reauth_alert_after = CASE WHEN status <> $2 THEN NULL ELSE reauth_alert_after END, updated_at = NOW() WHERE id = $1")
        .bind(id.as_uuid())
        .bind(status.as_str())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Overwrite the CDN cache isolation scope.
pub async fn set_ip_scope(pool: &PgPool, id: AccountId, scope: IpScope) -> Result<bool> {
    let n = sqlx::query("UPDATE accounts SET ip_scope = $2, updated_at = NOW() WHERE id = $1")
        .bind(id.as_uuid())
        .bind(scope.as_str())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Overwrite `quota_config`.
pub async fn set_limits(pool: &PgPool, id: AccountId, limits: RateLimits) -> Result<bool> {
    let n = sqlx::query("UPDATE accounts SET quota_config = $2, updated_at = NOW() WHERE id = $1")
        .bind(id.as_uuid())
        .bind(QuotaConfigJson::from_limits(limits).to_value())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Encrypted credentials plus `token_version` — the raw material the refresh
/// orchestration double-checks against before calling 115.
pub async fn load_encrypted_credentials(
    pool: &PgPool,
    id: AccountId,
) -> Result<Option<(Vec<u8>, u64)>> {
    let row: Option<(Vec<u8>, i64)> =
        sqlx::query_as("SELECT credentials_enc, token_version FROM accounts WHERE id = $1")
            .bind(id.as_uuid())
            .fetch_optional(pool)
            .await?;
    row.map(|(enc, v)| {
        Ok((
            enc,
            u64::try_from(v)
                .map_err(|_| DbError::invariant("accounts.token_version is negative"))?,
        ))
    })
    .transpose()
}

/// Compare-and-set the refreshed envelope (docs/database.md §5.1). Short
/// transaction, never around an HTTP call; the CAS predicate is `token_version`.
pub async fn apply_refreshed_credentials(
    pool: &PgPool,
    id: AccountId,
    expected_version: u64,
    enc: &[u8],
) -> Result<RefreshCas> {
    let n = sqlx::query(
        "UPDATE accounts
         SET credentials_enc = $2, token_version = token_version + 1, updated_at = NOW()
         WHERE id = $1 AND token_version = $3",
    )
    .bind(id.as_uuid())
    .bind(enc)
    .bind(
        i64::try_from(expected_version)
            .map_err(|_| DbError::invariant("token_version exceeds i64"))?,
    )
    .execute(pool)
    .await?
    .rows_affected();
    if n > 0 {
        return Ok(RefreshCas::Applied);
    }
    let exists: Option<Uuid> = sqlx::query_scalar("SELECT id FROM accounts WHERE id = $1")
        .bind(id.as_uuid())
        .fetch_optional(pool)
        .await?;
    Ok(if exists.is_none() {
        RefreshCas::NotFound
    } else {
        RefreshCas::VersionConflict
    })
}

/// Outcome of a re-authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reauth {
    /// The fresh envelope replaced the old one and `token_version` was bumped.
    Applied,
    /// Account row does not exist.
    NotFound,
}

/// Replace an account's credentials after a successful re-authorization
/// (Admin API `target_account_id`): new envelope, new absolute refresh expiry,
/// `token_version + 1` (any in-flight refresh CAS now loses), status `ACTIVE`.
pub async fn reauthorize(
    pool: &PgPool,
    id: AccountId,
    credentials: &Credentials,
    key: &MasterKey,
) -> Result<Reauth> {
    let enc = seal_credentials(key, id, credentials)?;
    // One short transaction: the fresh pair lands, the account is ACTIVE
    // again and any refresh-channel cooldown left by the dead token is
    // lifted — otherwise the first refresh after re-authorisation would sit
    // out a stale 10-minute cooldown.
    let mut tx = pool.begin().await?;
    // Serialize with identity pinning before taking the statement snapshot.
    // A subquery in UPDATE alone can miss an identity inserted while waiting
    // for the row lock under READ COMMITTED.
    let locked: Option<Uuid> = sqlx::query_scalar("SELECT id FROM accounts WHERE id=$1 FOR UPDATE")
        .bind(id.as_uuid())
        .fetch_optional(&mut *tx)
        .await?;
    if locked.is_none() {
        return Ok(Reauth::NotFound);
    }
    let updated: Option<Uuid> = sqlx::query_scalar(
        "UPDATE accounts
         SET credentials_enc = $2, refresh_token_expires_at = $3, token_version = token_version + 1,
             status = $4, expiry_alert_after = NULL, reauth_alert_after = NULL, updated_at = NOW()
         WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM account_115_identities WHERE account_id = $1)
         RETURNING id",
    )
    .bind(id.as_uuid())
    .bind(&enc)
    .bind(credentials.refresh_token_expires_at())
    .bind(AccountStatus::Active.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    if updated.is_none() {
        tx.rollback().await?;
        return Ok(Reauth::NotFound);
    }
    sqlx::query(
        "UPDATE account_quota_states
         SET refresh_cooldown_until = NULL, updated_at = NOW()
         WHERE account_id = $1 AND refresh_cooldown_until IS NOT NULL",
    )
    .bind(id.as_uuid())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Reauth::Applied)
}

/// Delete an account. Fails with a unique/FK violation while tasks or media
/// files still reference it (`ON DELETE RESTRICT`) — callers check first and
/// surface a 409.
pub async fn delete(pool: &PgPool, id: AccountId) -> Result<bool> {
    let n = sqlx::query("DELETE FROM accounts WHERE id = $1")
        .bind(id.as_uuid())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Mark every account whose refresh token has lapsed as `REAUTH_REQUIRED`
/// (scheduler duty; 115 refresh tokens expire one year after first authorization
/// and refreshes never extend that). Returns the number of accounts flipped.
pub async fn mark_expired_refresh_tokens(pool: &PgPool, now: OffsetDateTime) -> Result<u64> {
    let n = sqlx::query(
        "UPDATE accounts SET status = $2, reauth_alert_after = NULL, updated_at = NOW()
         WHERE refresh_token_expires_at <= $1 AND status = $3",
    )
    .bind(now)
    .bind(AccountStatus::ReauthRequired.as_str())
    .bind(AccountStatus::Active.as_str())
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n)
}

/// Read the quota-state row (all three cooldown columns + window snapshot).
pub async fn quota_state(pool: &PgPool, id: AccountId) -> Result<Option<AccountQuotaStateRow>> {
    sqlx::query_as::<_, AccountQuotaStateRow>(
        "SELECT account_id, sync_cooldown_until, refresh_cooldown_until,
                playback_cooldown_until, window_snapshot
         FROM account_quota_states WHERE account_id = $1",
    )
    .bind(id.as_uuid())
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

/// Non-secret columns needed for a scrape, including accounts without a saved snapshot.
#[derive(sqlx::FromRow)]
pub struct QuotaSample {
    pub id: Uuid,
    pub refresh_token_expires_at: OffsetDateTime,
    pub window_snapshot: Option<serde_json::Value>,
}

pub async fn quota_samples(pool: &PgPool) -> Result<Vec<QuotaSample>> {
    Ok(sqlx::query_as(
        "SELECT a.id, a.refresh_token_expires_at, q.window_snapshot
         FROM accounts a LEFT JOIN account_quota_states q ON q.account_id = a.id
         ORDER BY a.id",
    )
    .fetch_all(pool)
    .await?)
}

/// Persist a local incident without shortening a concurrently stored deadline.
/// Explicit replacement/clearing remains separate from incident recording.
pub async fn extend_cooldown(
    pool: &PgPool,
    id: AccountId,
    domain: vane_cloud::quota::Domain,
    until: OffsetDateTime,
) -> Result<()> {
    let query = match domain {
        vane_cloud::quota::Domain::Sync =>
            "INSERT INTO account_quota_states (account_id, sync_cooldown_until)
             VALUES ($1, $2)
             ON CONFLICT (account_id) DO UPDATE SET
               sync_cooldown_until = GREATEST(account_quota_states.sync_cooldown_until, EXCLUDED.sync_cooldown_until),
               updated_at = NOW()",
        vane_cloud::quota::Domain::Playback =>
            "INSERT INTO account_quota_states (account_id, playback_cooldown_until)
             VALUES ($1, $2)
             ON CONFLICT (account_id) DO UPDATE SET
               playback_cooldown_until = GREATEST(account_quota_states.playback_cooldown_until, EXCLUDED.playback_cooldown_until),
               updated_at = NOW()",
    };
    sqlx::query(query)
        .bind(id.as_uuid())
        .bind(until)
        .execute(pool)
        .await?;
    Ok(())
}

/// Set or clear the sync-channel cooldown (`None` clears the column). Only this
/// column is written: a `429` on the sync channel must never wipe the refresh
/// channel's cooldown, and vice versa.
pub async fn set_sync_cooldown(
    pool: &PgPool,
    id: AccountId,
    until: Option<OffsetDateTime>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO account_quota_states (account_id, sync_cooldown_until)
         VALUES ($1, $2)
         ON CONFLICT (account_id) DO UPDATE SET
           sync_cooldown_until = EXCLUDED.sync_cooldown_until,
           updated_at = NOW()",
    )
    .bind(id.as_uuid())
    .bind(until)
    .execute(pool)
    .await?;
    Ok(())
}

/// Atomically extend both deadlines of a confirmed refresh refusal without
/// shortening newer values or touching playback, windows or credentials.
pub async fn extend_refresh_refusal(
    pool: &PgPool,
    id: AccountId,
    refresh_until: OffsetDateTime,
    sync_until: OffsetDateTime,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO account_quota_states (account_id, refresh_cooldown_until, sync_cooldown_until)
         VALUES ($1, $2, $3)
         ON CONFLICT (account_id) DO UPDATE SET
           refresh_cooldown_until = GREATEST(account_quota_states.refresh_cooldown_until, EXCLUDED.refresh_cooldown_until),
           sync_cooldown_until = GREATEST(account_quota_states.sync_cooldown_until, EXCLUDED.sync_cooldown_until),
           updated_at = NOW()",
    )
    .bind(id.as_uuid())
    .bind(refresh_until)
    .bind(sync_until)
    .execute(pool)
    .await?;
    Ok(())
}

/// Explicit replacement/clearing; provider incident recording uses
/// [`extend_refresh_refusal`] instead.
pub async fn set_refresh_cooldown(
    pool: &PgPool,
    id: AccountId,
    until: Option<OffsetDateTime>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO account_quota_states (account_id, refresh_cooldown_until)
         VALUES ($1, $2)
         ON CONFLICT (account_id) DO UPDATE SET
           refresh_cooldown_until = EXCLUDED.refresh_cooldown_until,
           updated_at = NOW()",
    )
    .bind(id.as_uuid())
    .bind(until)
    .execute(pool)
    .await?;
    Ok(())
}

/// Set or clear the `PlaybackBreaker` cooldown (`[Phase 2]`, architecture.md
/// §5.3 双域熔断); see [`set_sync_cooldown`]. The third single-column
/// UPSERT: a playback `429` touches neither the sync nor the refresh cooldown
/// (the reverse linkage — playback tripping the `SyncBreaker` — is the
/// caller's decision and goes through [`set_sync_cooldown`] explicitly).
pub async fn set_playback_cooldown(
    pool: &PgPool,
    id: AccountId,
    until: Option<OffsetDateTime>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO account_quota_states (account_id, playback_cooldown_until)
         VALUES ($1, $2)
         ON CONFLICT (account_id) DO UPDATE SET
           playback_cooldown_until = EXCLUDED.playback_cooldown_until,
           updated_at = NOW()",
    )
    .bind(id.as_uuid())
    .bind(until)
    .execute(pool)
    .await?;
    Ok(())
}

/// Persist the limiter's window snapshot (QPM/QPH ring-window counters and the
/// daily traffic figure). The **whole** snapshot is replaced — the caller owns
/// its shape — and no cooldown column is touched. An explicit `{}` is how the
/// limiter clears its counters after a restart or an AIMD reset.
pub async fn update_window_snapshot(
    pool: &PgPool,
    id: AccountId,
    snapshot: &serde_json::Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO account_quota_states (account_id, window_snapshot)
         VALUES ($1, $2)
         ON CONFLICT (account_id) DO UPDATE SET
           window_snapshot = EXCLUDED.window_snapshot,
           updated_at = NOW()",
    )
    .bind(id.as_uuid())
    .bind(snapshot)
    .execute(pool)
    .await?;
    Ok(())
}

/// Lock one row for an atomic, validated administrator patch. No HTTP in this transaction.
pub async fn get_for_update(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: AccountId,
) -> Result<Option<AccountRow>> {
    Ok(
        sqlx::query_as("SELECT * FROM accounts WHERE id=$1 FOR UPDATE")
            .bind(id.as_uuid())
            .fetch_optional(&mut **tx)
            .await?,
    )
}

/// Apply the already validated patch while retaining the row lock used to merge it.
pub async fn patch_locked(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: AccountId,
    name: Option<&str>,
    status: Option<AccountStatus>,
    scope: Option<IpScope>,
    limits: Option<RateLimits>,
) -> Result<AccountRow> {
    Ok(sqlx::query_as("UPDATE accounts SET name=COALESCE($2,name),
        reauth_alert_after=CASE WHEN status<>COALESCE($3,status) THEN NULL ELSE reauth_alert_after END,
        status=COALESCE($3,status),ip_scope=COALESCE($4,ip_scope),quota_config=COALESCE($5,quota_config),updated_at=NOW()
        WHERE id=$1 RETURNING *")
        .bind(id.as_uuid()).bind(name).bind(status.map(AccountStatus::as_str)).bind(scope.map(IpScope::as_str))
        .bind(limits.map(|l|QuotaConfigJson::from_limits(l).to_value())).fetch_one(&mut **tx).await?)
}
