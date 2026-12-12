//! Same-identity authorization evidence, with old pending bytes kept intact.
use super::*;
use vane_cloud::{credentials::Credentials, recovery_authorization::AuthorizationError};
use vane_db::repos::{account_auth as auth, credential_recovery_authorizations as proofs};

pub(super) async fn save(
    pool: &PgPool,
    fx: &Fixture,
    account: AccountId,
    session: Uuid,
    version: i64,
    user: &str,
    cookie: Option<&[u8]>,
) -> Result<auth::Saved, vane_db::DbError> {
    let expected = auth::Expected {
        token_version: version,
        event_generation: None,
    };
    let now = time::OffsetDateTime::now_utc();
    let credentials = Credentials::new(
        vane_core::secret::SecretString::new("fresh-auth-access"),
        vane_core::secret::SecretString::new("fresh-auth-refresh"),
        now + time::Duration::hours(2),
        now + time::Duration::days(365),
    )
    .unwrap();
    auth::save(
        pool,
        &fx.app.key,
        auth::Write::Existing {
            id: account,
            credentials: &credentials,
            expected: &expected,
        },
        user,
        cookie,
        session,
    )
    .await
}
async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM credential_recovery_authorizations")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore]
async fn recovery_fresh_oauth_proof_preserves_pending_credentials_and_never_opens_writes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        vane_server::library::suspend_for_test(&fx.app).await;
        let account = create_account(&fx.app, "recovery-oauth-proof").await;
        let original = accounts::get(&pool, account).await.unwrap().unwrap();
        auth::bind_identity(&pool, account, original.token_version, "12345").await.unwrap();
        sqlx::raw_sql("CREATE FUNCTION reject_pending_proof() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.token_version<>OLD.token_version THEN RAISE EXCEPTION 'fixture'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_pending_proof BEFORE UPDATE ON accounts FOR EACH ROW EXECUTE FUNCTION reject_pending_proof()")
            .execute(&pool).await.unwrap();
        fx.storage.queue_refresh(Ok(tokens("old-pending-access", "old-pending-refresh")));
        fx.storage.listing_errors.lock().unwrap().push_back(DriverErrorKind::AuthExpired.into());
        assert_eq!(admin_call(fx.app.clone(), "GET", &format!("/api/v1/accounts/{account}/directories"), Some(TOKEN), None).await.0, 200);
        sqlx::query("DROP TRIGGER reject_pending_proof ON accounts").execute(&pool).await.unwrap();
        let journal_path = format!("{}/token-recovery/{account}.pending", fx.root());
        let encrypted = std::fs::read(&journal_path).unwrap();
        let fx = held_restart(&pool, fx).await;
        let epoch = recovery::status(&pool).await.unwrap().unwrap().epoch;
        assert_eq!(count(&pool).await, 0);
        Mock::given(method("GET")).and(path("/open/user/info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"data":{"user_id":"12345"}})))
            .mount(&wire).await;
        let (status, body) = admin_call(fx.app.clone(), "POST", "/api/v1/accounts/115/device-code", Some(TOKEN), Some(json!({"account_name":"existing","target_account_id":account.as_uuid()}))).await;
        assert_eq!(status, 200, "{body}");
        let session = body["session_id"].as_str().unwrap();
        wait_exchanged(&fx.app, session).await;
        let current = accounts::get(&pool, account).await.unwrap().unwrap();
        assert_eq!(current.token_version, original.token_version + 1);
        let proof = proofs::latest(&pool, epoch, account).await.unwrap().unwrap();
        assert_eq!(proof.snapshot().auth_session_id, session.parse::<Uuid>().unwrap());
        proof.matches_current(epoch, account, current.token_version as u64, Some(session.parse().unwrap()), "12345", &proofs::credential_digest(&current.credentials_enc)).unwrap();
        assert_eq!(count(&pool).await, 1);
        assert_eq!(std::fs::read(&journal_path).unwrap(), encrypted);
        assert_eq!(review(&fx.app).await["blockers"]["credential_journal"], 1);
        assert_eq!(fx.storage.refresh_calls(), 1);
        proofs::verify_restore(&pool).await.unwrap();
        assert_eq!(review(&fx.app).await["blockers"]["credential_journal"], 1);
        assert!(!recovery::allowed(&pool).await.unwrap());
        assert_eq!(save(&pool, &fx, account, session.parse().unwrap(), 0, "12345", None).await.unwrap(), auth::Saved::Applied);
        assert_eq!(count(&pool).await, 1);
        let fx = held_restart(&pool, fx).await;
        proofs::verify_restore(&pool).await.unwrap();
        assert_eq!(std::fs::read(&journal_path).unwrap(), encrypted);
        assert_eq!(review(&fx.app).await["blockers"]["credential_journal"], 1);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_old_sessions_stale_identity_and_failed_cookie_transactions_cannot_create_proofs()
{
    event_cases::with_event_database(|pool| async move {
        let (fx, account, _) = checked_task(&pool).await;
        let version = accounts::get(&pool, account).await.unwrap().unwrap().token_version;
        let old_session = Uuid::now_v7();
        assert_eq!(save(&pool, &fx, account, old_session, version, "12345", None).await.unwrap(), auth::Saved::Applied);
        assert_eq!(count(&pool).await, 0, "authorization before held recovery has no epoch proof");
        let fx = held_restart(&pool, fx).await;
        let version = version + 1;
        assert_eq!(save(&pool, &fx, account, old_session, 0, "12345", None).await.unwrap(), auth::Saved::Applied);
        assert_eq!(count(&pool).await, 0, "old idempotent sessions cannot forge a fresh proof");
        assert_eq!(save(&pool, &fx, account, Uuid::now_v7(), version - 1, "12345", None).await.unwrap(), auth::Saved::Stale);
        assert_eq!(save(&pool, &fx, account, Uuid::now_v7(), version, "67890", None).await.unwrap(), auth::Saved::IdentityMismatch);
        assert!(save(&pool, &fx, account, Uuid::nil(), version, "12345", None).await.is_err());
        assert_eq!(count(&pool).await, 0);
        sqlx::query("UPDATE account_quota_states SET refresh_cooldown_until=now()+interval '1 hour' WHERE account_id=$1")
            .bind(account.as_uuid()).execute(&pool).await.unwrap();
        let quota_before: serde_json::Value = sqlx::query_scalar("SELECT to_jsonb(q) FROM account_quota_states q WHERE account_id=$1")
            .bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        let identity_before: serde_json::Value = sqlx::query_scalar("SELECT to_jsonb(i) FROM account_115_identities i WHERE account_id=$1")
            .bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        let before: serde_json::Value = sqlx::query_scalar("SELECT to_jsonb(a) FROM accounts a WHERE id=$1").bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        sqlx::raw_sql("CREATE FUNCTION reject_auth_proof() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture'; END $$; CREATE TRIGGER reject_auth_proof BEFORE INSERT ON credential_recovery_authorizations FOR EACH ROW EXECUTE FUNCTION reject_auth_proof()")
            .execute(&pool).await.unwrap();
        let session = Uuid::now_v7();
        assert!(save(&pool, &fx, account, session, version, "12345", Some(b"fixture-cookie-envelope")).await.is_err());
        let after: serde_json::Value = sqlx::query_scalar("SELECT to_jsonb(a) FROM accounts a WHERE id=$1").bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(after, before, "credentials and status roll back with rejected proof");
        let quota_after: serde_json::Value = sqlx::query_scalar("SELECT to_jsonb(q) FROM account_quota_states q WHERE account_id=$1")
            .bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        let identity_after: serde_json::Value = sqlx::query_scalar("SELECT to_jsonb(i) FROM account_115_identities i WHERE account_id=$1")
            .bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(quota_after, quota_before, "failed authorization preserves cooldown state");
        assert_eq!(identity_after, identity_before, "failed authorization preserves the prior session");
        assert_eq!(count(&pool).await, 0);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM account_event_sources").fetch_one(&pool).await.unwrap(), 0);
        sqlx::query("DROP TRIGGER reject_auth_proof ON credential_recovery_authorizations").execute(&pool).await.unwrap();
        assert_eq!(save(&pool, &fx, account, session, version, "12345", Some(b"fixture-cookie-envelope")).await.unwrap(), auth::Saved::Applied);
        assert_eq!(count(&pool).await, 1);
        proofs::verify_restore(&pool).await.unwrap();
        assert!(!recovery::allowed(&pool).await.unwrap());
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_authorization_restore_rejects_corrupt_references_current_ciphertexts_and_missing_modern_schema()
 {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, _) = checked_task(&pool).await;
        let fx = held_restart(&pool, fx).await;
        let original = accounts::get(&pool, account).await.unwrap().unwrap();
        assert_eq!(save(&pool, &fx, account, Uuid::now_v7(), original.token_version, "12345", None).await.unwrap(), auth::Saved::Applied);
        let epoch = recovery::status(&pool).await.unwrap().unwrap().epoch;
        let proof = proofs::latest(&pool, epoch, account).await.unwrap().unwrap();
        let row = accounts::get(&pool, account).await.unwrap().unwrap();
        proofs::verify_restore(&pool).await.unwrap();
        assert!(sqlx::query("DELETE FROM credential_recovery_authorizations").execute(&pool).await.is_err());
        sqlx::query("UPDATE accounts SET credentials_enc=$2 WHERE id=$1").bind(account.as_uuid()).bind(&original.credentials_enc).execute(&pool).await.unwrap();
        assert!(matches!(proofs::verify_restore(&pool).await, Err(vane_db::DbError::CredentialRecovery(AuthorizationError::Changed))));
        sqlx::query("UPDATE accounts SET credentials_enc=$2 WHERE id=$1").bind(account.as_uuid()).bind(&row.credentials_enc).execute(&pool).await.unwrap();
        sqlx::query("UPDATE account_115_identities SET last_auth_session_id=NULL WHERE account_id=$1").bind(account.as_uuid()).execute(&pool).await.unwrap();
        assert!(proofs::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE account_115_identities SET last_auth_session_id=$2 WHERE account_id=$1").bind(account.as_uuid()).bind(proof.snapshot().auth_session_id).execute(&pool).await.unwrap();
        proofs::verify_restore(&pool).await.unwrap();
        let id: Uuid = sqlx::query_scalar("SELECT id FROM credential_recovery_authorizations").fetch_one(&pool).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_authorizations DISABLE TRIGGER preserve_credential_recovery_authorization").execute(&pool).await.unwrap();
        sqlx::query("UPDATE credential_recovery_authorizations SET id=$1").bind(Uuid::nil()).execute(&pool).await.unwrap();
        assert!(proofs::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE credential_recovery_authorizations SET id=$1,epoch=$2").bind(id).bind(Uuid::now_v7()).execute(&pool).await.unwrap();
        assert!(proofs::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE credential_recovery_authorizations SET epoch=$1").bind(epoch).execute(&pool).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_authorizations ENABLE TRIGGER preserve_credential_recovery_authorization").execute(&pool).await.unwrap();
        proofs::verify_restore(&pool).await.unwrap();
        assert_eq!(save(&pool, &fx, account, Uuid::now_v7(), row.token_version, "12345", None).await.unwrap(), auth::Saved::Applied);
        proofs::verify_restore(&pool).await.unwrap();
        assert_eq!(count(&pool).await, 2, "new authorizations retain historical proofs");
        sqlx::query("ALTER TABLE credential_recovery_authorizations RENAME TO proof_fixture_saved").execute(&pool).await.unwrap();
        assert!(proofs::verify_restore(&pool).await.is_err());
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version=2026121201").execute(&pool).await.unwrap();
        assert!(proofs::verify_restore(&pool).await.is_err());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM proof_fixture_saved").fetch_one(&pool).await.unwrap(), 2);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_authorization_locks_epoch_before_account_and_cancellation_cannot_publish_evidence()
 {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, _) = checked_task(&pool).await;
        let fx = held_restart(&pool, fx).await;
        let before = accounts::get(&pool, account).await.unwrap().unwrap();
        let mut fence = pool.begin().await.unwrap();
        sqlx::query("SELECT epoch FROM recovery_admission WHERE singleton FOR UPDATE").execute(&mut *fence).await.unwrap();
        let pending = {
            let pool = pool.clone(); let key = fx.app.key.clone();
            let version = before.token_version;
            tokio::spawn(async move {
                let row = accounts::get(&pool, account).await.unwrap().unwrap();
                let credentials = row.into_domain(&key).unwrap().credentials().clone();
                let expected = auth::Expected { token_version: version, event_generation: None };
                auth::save(&pool, &key, auth::Write::Existing { id: account, credentials: &credentials, expected: &expected }, "12345", None, Uuid::now_v7()).await
            })
        };
        assert!(until(|| async {
            sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE '%FROM recovery_admission%FOR SHARE%')")
                .fetch_one(&pool).await.unwrap()
        }, Duration::from_secs(2)).await, "reauthorization waits at the recovery fence");
        let mut other = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL lock_timeout='500ms'").execute(&mut *other).await.unwrap();
        sqlx::query("SELECT id FROM accounts WHERE id=$1 FOR UPDATE").bind(account.as_uuid()).execute(&mut *other).await.unwrap();
        other.rollback().await.unwrap();
        pending.abort();
        assert!(pending.await.unwrap_err().is_cancelled());
        assert_eq!(count(&pool).await, 0);
        assert_eq!(accounts::get(&pool, account).await.unwrap().unwrap(), before);
        fence.rollback().await.unwrap();
        let mut audit_fence = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE credential_recovery_authorizations IN SHARE MODE")
            .execute(&mut *audit_fence).await.unwrap();
        let writing = {
            let pool = pool.clone(); let key = fx.app.key.clone();
            let original = before.clone();
            tokio::spawn(async move {
                let version = original.token_version;
                let credentials = original.into_domain(&key).unwrap().credentials().clone();
                let expected = auth::Expected { token_version: version, event_generation: None };
                auth::save(&pool, &key, auth::Write::Existing { id: account, credentials: &credentials, expected: &expected }, "12345", Some(b"fixture-cookie-envelope"), Uuid::now_v7()).await
            })
        };
        assert!(until(|| async {
            sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE '%INSERT INTO credential_recovery_authorizations%')")
                .fetch_one(&pool).await.unwrap()
        }, Duration::from_secs(2)).await, "authorization reached its final proof insert after writing credentials and cookie");
        writing.abort();
        assert!(writing.await.unwrap_err().is_cancelled());
        assert_eq!(accounts::get(&pool, account).await.unwrap().unwrap(), before);
        assert_eq!(count(&pool).await, 0);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM account_event_sources").fetch_one(&pool).await.unwrap(), 0);
        audit_fence.rollback().await.unwrap();
        let session = Uuid::now_v7();
        assert_eq!(save(&pool, &fx, account, session, before.token_version, "12345", None).await.unwrap(), auth::Saved::Applied);
        let epoch = recovery::status(&pool).await.unwrap().unwrap().epoch;
        let all = review(&fx.app).await;
        assert_eq!(all["ready"], true, "{all}");
        assert_eq!(admin_call(fx.app.clone(), "POST", "/api/v1/recovery/admit", Some(TOKEN), Some(confirmation(&all))).await.0, 204);
        let fx = held_restart(&pool, fx).await;
        let next_epoch = recovery::status(&pool).await.unwrap().unwrap().epoch;
        assert_ne!(next_epoch, epoch);
        assert_eq!(save(&pool, &fx, account, session, 0, "12345", None).await.unwrap(), auth::Saved::Applied);
        assert!(proofs::latest(&pool, next_epoch, account).await.unwrap().is_none(), "prior epoch's idempotent session supplies no fresh proof");
        assert_eq!(count(&pool).await, 1);
        proofs::verify_restore(&pool).await.unwrap();
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}
