//! Durable evidence produced only by an explicit authorization transaction.
use crate::{DbError, error::Result};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vane_cloud::recovery_authorization::{Authorization, AuthorizationSnapshot};
use vane_core::ids::AccountId;

pub fn credential_digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}
#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    format_version: i16,
    epoch: Uuid,
    account_id: Uuid,
    auth_session_id: Uuid,
    token_version: i64,
    user_id: String,
    credential_digest: String,
}
impl Row {
    fn checked(self) -> Result<Authorization> {
        if self.id.is_nil() {
            return Err(DbError::invariant(
                "invalid recovery authorization audit identity",
            ));
        }
        Ok(Authorization::restore(AuthorizationSnapshot {
            version: u32::try_from(self.format_version)
                .map_err(|_| DbError::invariant("invalid recovery authorization format"))?,
            epoch: self.epoch,
            account_id: self.account_id,
            auth_session_id: self.auth_session_id,
            token_version: self.token_version.to_string(),
            user_id: self.user_id,
            credential_digest: self.credential_digest,
        })?)
    }
}
#[derive(sqlx::FromRow)]
struct Current {
    token_version: i64,
    credentials_enc: Vec<u8>,
    last_auth_session_id: Option<Uuid>,
    user_id: Option<String>,
}
const COLUMNS: &str =
    "id,format_version,epoch,account_id,auth_session_id,token_version,user_id,credential_digest";

/// Caller has locked the held epoch before the account and saved new credentials.
pub(super) async fn record(conn: &mut PgConnection, proof: &Authorization) -> Result<()> {
    let s = proof.snapshot();
    sqlx::query("INSERT INTO credential_recovery_authorizations(epoch,account_id,auth_session_id,token_version,user_id,credential_digest) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(s.epoch).bind(s.account_id).bind(s.auth_session_id).bind(proof.token_version() as i64)
        .bind(&s.user_id).bind(&s.credential_digest).execute(conn).await?;
    Ok(())
}

pub async fn latest(
    pool: &PgPool,
    epoch: Uuid,
    account: AccountId,
) -> Result<Option<Authorization>> {
    let mut conn = pool.acquire().await?;
    latest_on(&mut conn, epoch, account).await
}
pub(super) async fn latest_on(
    conn: &mut PgConnection,
    epoch: Uuid,
    account: AccountId,
) -> Result<Option<Authorization>> {
    let row: Option<Row> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM credential_recovery_authorizations WHERE epoch=$1 AND account_id=$2 ORDER BY token_version DESC LIMIT 1"))
        .bind(epoch).bind(account.as_uuid()).fetch_optional(conn).await?;
    row.map(Row::checked).transpose()
}

/// Historical reviews must name the precise durable proof, never just a latest
/// account version. Later normal credential changes do not revoke old receipts.
pub(super) async fn checked_reference_on(
    conn: &mut PgConnection,
    expected: &AuthorizationSnapshot,
) -> Result<()> {
    super::recovery::checked_prepared_on(conn, expected.epoch).await?;
    let row: Row = sqlx::query_as(&format!("SELECT {COLUMNS} FROM credential_recovery_authorizations WHERE epoch=$1 AND account_id=$2 AND auth_session_id=$3"))
        .bind(expected.epoch).bind(expected.account_id).bind(expected.auth_session_id)
        .fetch_optional(&mut *conn).await?
        .ok_or_else(|| DbError::invariant("credential recovery proof reference is missing"))?;
    if row.checked()?.snapshot() != expected {
        return Err(DbError::invariant(
            "credential recovery proof reference changed",
        ));
    }
    Ok(())
}

/// Old schemas remain read-only verifiable. Recorded modern schemas fail closed.
pub async fn verify_restore(pool: &PgPool) -> Result<()> {
    let migration: Option<bool> =
        sqlx::query_scalar("SELECT success FROM _sqlx_migrations WHERE version=36")
            .fetch_optional(pool)
            .await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.credential_recovery_authorizations') IS NOT NULL",
    )
    .fetch_one(pool)
    .await?;
    if migration == Some(false) || (!exists && migration.is_some()) {
        return Err(DbError::invariant(
            "recovery authorization schema is incomplete",
        ));
    }
    if !exists {
        return Ok(());
    }
    let mut after = None;
    loop {
        let rows: Vec<Row> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM credential_recovery_authorizations WHERE ($1::UUID IS NULL OR id>$1) ORDER BY id LIMIT 200"))
            .bind(after).fetch_all(pool).await?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            after = Some(row.id);
            let proof = row.checked()?;
            let s = proof.snapshot();
            {
                let mut conn = pool.acquire().await?;
                super::recovery::checked_prepared_on(&mut conn, s.epoch).await?;
            }
            let current: Option<Current> = sqlx::query_as(
                "SELECT a.token_version,a.credentials_enc,i.last_auth_session_id,i.user_id FROM accounts a LEFT JOIN account_115_identities i ON i.account_id=a.id WHERE a.id=$1")
                .bind(s.account_id).fetch_optional(pool).await?;
            if let Some(Current {
                token_version: version,
                credentials_enc: enc,
                last_auth_session_id: session,
                user_id: user,
            }) = current
            {
                if version < proof.token_version() as i64 {
                    return Err(DbError::invariant(
                        "account precedes its recovery authorization",
                    ));
                }
                if version == proof.token_version() as i64 {
                    proof.matches_current(
                        s.epoch,
                        proof.account_id(),
                        proof.token_version(),
                        session,
                        user.as_deref().ok_or_else(|| {
                            DbError::invariant("recovery authorization identity is missing")
                        })?,
                        &credential_digest(&enc),
                    )?;
                }
            }
        }
    }
    Ok(())
}
