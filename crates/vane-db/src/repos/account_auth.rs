//! Verified 115 identities and atomic, idempotent dual-credential writes.
use crate::{DbError, error::Result, rows::seal_credentials};
use sqlx::PgPool;
use uuid::Uuid;
use vane_cloud::enums::AccountStatus;
use vane_cloud::{account::Account, credentials::Credentials};
use vane_core::{
    crypto::MasterKey,
    ids::{AccountId, UserIdentity},
};

fn valid_identity(user: &str) -> Result<()> {
    vane_cloud::account::UserIdentity::parse(user)
        .map(|_| ())
        .map_err(|_| DbError::invariant("invalid 115 identity"))
}

pub async fn identity(pool: &PgPool, id: AccountId) -> Result<Option<String>> {
    let user: Option<String> =
        sqlx::query_scalar("SELECT user_id FROM account_115_identities WHERE account_id=$1")
            .bind(id.as_uuid())
            .fetch_optional(pool)
            .await?;
    if let Some(user) = &user {
        valid_identity(user)?;
    }
    Ok(user)
}

/// Missing or malformed identities must never produce a playable file.
pub async fn required_identity(pool: &PgPool, id: AccountId) -> Result<UserIdentity> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT user_id FROM account_115_identities WHERE account_id=$1")
            .bind(id.as_uuid())
            .fetch_optional(pool)
            .await?;
    UserIdentity::parse(raw.as_deref().unwrap_or_default())
        .map_err(|_| DbError::invariant("missing or invalid verified 115 identity"))
}

/// Pin a verified identity only if the exact probed credential version remains current.
pub async fn bind_identity(pool: &PgPool, id: AccountId, version: i64, user: &str) -> Result<bool> {
    valid_identity(user)?;
    let mut tx = pool.begin().await?;
    let current: Option<i64> =
        sqlx::query_scalar("SELECT token_version FROM accounts WHERE id=$1 FOR UPDATE")
            .bind(id.as_uuid())
            .fetch_optional(&mut *tx)
            .await?;
    if current != Some(version) {
        return Ok(false);
    }
    sqlx::query("INSERT INTO account_115_identities(account_id,user_id) VALUES($1,$2) ON CONFLICT DO NOTHING")
        .bind(id.as_uuid()).bind(user).execute(&mut *tx).await?;
    let saved: Option<String> =
        sqlx::query_scalar("SELECT user_id FROM account_115_identities WHERE account_id=$1")
            .bind(id.as_uuid())
            .fetch_optional(&mut *tx)
            .await?;
    if saved.as_deref() != Some(user) {
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

#[derive(Clone)]
pub struct Expected {
    pub token_version: i64,
    pub event_generation: Option<i64>,
}

#[derive(Clone)]
pub enum Write<'a> {
    New(&'a Account),
    Existing {
        id: AccountId,
        credentials: &'a Credentials,
        expected: &'a Expected,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    Applied,
    Stale,
    IdentityMismatch,
    AlreadyRegistered,
}

/// Dual-credential callers hold AccountEvents then AccountTokenRefresh locks.
/// OAuth-only callers use the same row/version guard and leave Cookie untouched.
/// All identity/credential/Cookie verification has already completed outside this transaction.
pub async fn save(
    pool: &PgPool,
    key: &MasterKey,
    write: Write<'_>,
    user: &str,
    cookie: Option<&[u8]>,
    session: Uuid,
) -> Result<Saved> {
    valid_identity(user)?;
    if session.is_nil() {
        return Err(DbError::invariant("invalid authorization session"));
    }
    let id = match &write {
        Write::New(a) => a.id(),
        Write::Existing { id, .. } => *id,
    };
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '15s'")
        .execute(&mut *tx)
        .await?;
    // Duplicate scans can race with different local IDs and the same name.
    // Serialize registration before inserting the account or its quota row.
    if matches!(write, Write::New(_)) {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 115))")
            .bind(user)
            .execute(&mut *tx)
            .await?;
        let owner: Option<Uuid> =
            sqlx::query_scalar("SELECT account_id FROM account_115_identities WHERE user_id=$1")
                .bind(user)
                .fetch_optional(&mut *tx)
                .await?;
        if owner.is_some_and(|owner| owner != id.as_uuid()) {
            return Ok(Saved::AlreadyRegistered);
        }
    }
    let version: Option<i64> =
        sqlx::query_scalar("SELECT token_version FROM accounts WHERE id=$1 FOR UPDATE")
            .bind(id.as_uuid())
            .fetch_optional(&mut *tx)
            .await?;
    let identity: Option<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT user_id,last_auth_session_id FROM account_115_identities WHERE account_id=$1",
    )
    .bind(id.as_uuid())
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((saved_user, saved_session)) = &identity {
        if saved_user != user {
            return Ok(Saved::IdentityMismatch);
        }
        // Handles a lost COMMIT acknowledgement without issuing OAuth again.
        if *saved_session == Some(session) {
            return Ok(Saved::Applied);
        }
    }
    match write {
        Write::New(account) => {
            if version.is_some() {
                return Ok(Saved::Stale);
            }
            let (_, limits) = super::settings::open115_default_limits(&mut tx).await?;
            super::accounts::insert_in(&mut tx, account, key, limits).await?;
            sqlx::query("INSERT INTO account_115_identities(account_id,user_id) VALUES($1,$2)")
                .bind(id.as_uuid())
                .bind(user)
                .execute(&mut *tx)
                .await?;
        }
        Write::Existing {
            credentials,
            expected,
            ..
        } => {
            if version != Some(expected.token_version) || identity.is_none() {
                return Ok(Saved::Stale);
            }
            if cookie.is_some() {
                let generation: Option<i64> = sqlx::query_scalar(
                    "SELECT generation FROM account_event_sources WHERE account_id=$1 FOR UPDATE",
                )
                .bind(id.as_uuid())
                .fetch_optional(&mut *tx)
                .await?;
                if generation != expected.event_generation {
                    return Ok(Saved::Stale);
                }
            }
            let enc = seal_credentials(key, id, credentials)?;
            sqlx::query("UPDATE accounts SET credentials_enc=$2,token_version=token_version+1,refresh_token_expires_at=$3,status=$4,expiry_alert_after=NULL,reauth_alert_after=NULL,updated_at=NOW() WHERE id=$1")
                .bind(id.as_uuid()).bind(enc).bind(credentials.refresh_token_expires_at()).bind(AccountStatus::Active.as_str())
                .execute(&mut *tx).await?;
            sqlx::query("UPDATE account_quota_states SET refresh_cooldown_until=NULL,updated_at=NOW() WHERE account_id=$1")
                .bind(id.as_uuid()).execute(&mut *tx).await?;
        }
    }
    if let Some(cookie) = cookie {
        sqlx::query("INSERT INTO account_event_sources(account_id,cookie_enc) VALUES($1,$2) ON CONFLICT(account_id) DO UPDATE SET cookie_enc=$2,generation=account_event_sources.generation+1,enabled=TRUE,issue_code=NULL,auth_alert_after=NULL,next_poll_at=NOW(),updated_at=NOW()")
            .bind(id.as_uuid()).bind(cookie).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE account_115_identities SET last_auth_session_id=$2,updated_at=NOW() WHERE account_id=$1")
        .bind(id.as_uuid()).bind(session).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Saved::Applied)
}

/// The UID identifies the account. Only the client entrance requires a live media route.
pub async fn playback_accounts(
    conn: &mut sqlx::PgConnection,
    driver: vane_core::enums::DriverKind,
    uid: &vane_core::ids::UserIdentity,
    server: Option<vane_core::ids::MediaServerId>,
) -> Result<Vec<uuid::Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT a.id FROM account_115_identities i JOIN accounts a ON a.id=i.account_id
 WHERE i.user_id=$1 AND a.driver_kind=$2 AND a.status='ACTIVE'
 AND ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM media_servers WHERE id=$3 AND enabled)) LIMIT 2",
    )
    .bind(uid.as_str())
    .bind(driver.as_str())
    .bind(server.map(|s| s.as_uuid()))
    .fetch_all(conn)
    .await?)
}
