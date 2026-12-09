//! Consistent, read-only input for current-epoch rotation-log review.
use crate::rows::{AccountQuotaStateRow, AccountRow};
use sqlx::{PgConnection, PgPool};
use vane_cloud::{
    account::{AccountFacts, AccountInfo},
    credentials::Credentials,
    recovery_journal::{Error, Input, Result},
};
use vane_core::{crypto::MasterKey, ids::AccountId};

pub struct Context {
    pub input: Input,
    pub credentials: Credentials,
}
pub async fn load(pool: &PgPool, key: &MasterKey, id: AccountId) -> Result<Context> {
    let mut tx = pool.begin().await.map_err(|_| Error::Storage)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?;
    let context = load_on(&mut tx, key, id).await?;
    tx.commit().await.map_err(|_| Error::Storage)?;
    Ok(context)
}

/// Reuse the exact checked input inside a caller's short commit fence.
pub(super) async fn load_on(
    conn: &mut PgConnection,
    key: &MasterKey,
    id: AccountId,
) -> Result<Context> {
    let epoch: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT epoch FROM recovery_admission WHERE singleton AND held")
            .fetch_optional(&mut *conn)
            .await
            .map_err(|_| Error::Storage)?;
    let epoch = epoch.ok_or(Error::NotHeld)?;
    super::recovery::checked_prepared_on(conn, epoch)
        .await
        .map_err(|_| Error::Invalid)?;
    let row: AccountRow = sqlx::query_as("SELECT * FROM accounts WHERE id=$1")
        .bind(id.as_uuid())
        .fetch_optional(&mut *conn)
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::Missing)?;
    let version = u64::try_from(row.token_version).map_err(|_| Error::Invalid)?;
    let ciphertext_digest =
        super::credential_recovery_authorizations::credential_digest(&row.credentials_enc);
    let domain = row.into_domain(key).map_err(|_| Error::Invalid)?;
    let (user, session): (String, Option<uuid::Uuid>) = sqlx::query_as(
        "SELECT user_id,last_auth_session_id FROM account_115_identities WHERE account_id=$1",
    )
    .bind(id.as_uuid())
    .fetch_optional(&mut *conn)
    .await
    .map_err(|_| Error::Storage)?
    .ok_or(Error::AuthorizationRequired)?;
    let proof = super::credential_recovery_authorizations::latest_on(conn, epoch, id)
        .await
        .map_err(|_| Error::Invalid)?
        .ok_or(Error::AuthorizationRequired)?;
    let quota: Option<AccountQuotaStateRow> =
        sqlx::query_as("SELECT * FROM account_quota_states WHERE account_id=$1")
            .bind(id.as_uuid())
            .fetch_optional(&mut *conn)
            .await
            .map_err(|_| Error::Storage)?;
    let binding = serde_json::json!({"epoch":epoch,"account":id.as_uuid(),"status":domain.status().as_str(),
        "driver":domain.driver_kind().as_str(),"ip_scope":domain.ip_scope().as_str(),"version":version.to_string(),
        "user":user,"session":session,"credential_digest":ciphertext_digest,
        "quota_revision":domain.quota_revision().get().to_string(),"quota":crate::json::QuotaConfigJson::from_limits(domain.limits()).to_value()});
    let input = Input::new(
        epoch,
        AccountInfo::from_facts(AccountFacts {
            id,
            driver_kind: domain.driver_kind(),
            status: domain.status(),
            limits: domain.limits(),
            quota_revision: domain.quota_revision(),
            ip_scope: domain.ip_scope(),
            sync_cooldown_until: quota.as_ref().and_then(|q| q.sync_cooldown_until),
            playback_cooldown_until: quota.as_ref().and_then(|q| q.playback_cooldown_until),
        }),
        version,
        session,
        &user,
        &ciphertext_digest,
        blake3::hash(&serde_json::to_vec(&binding).map_err(|_| Error::Invalid)?)
            .to_hex()
            .to_string(),
        proof,
    )?;
    let credentials = domain.credentials().clone();
    Ok(Context { input, credentials })
}
