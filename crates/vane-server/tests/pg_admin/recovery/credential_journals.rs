//! Actual held-epoch API, persisted credentials and exact encrypted log bytes.
use super::*;
use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    sync::atomic::Ordering,
};
use vane_core::crypto::RowAad;
use vane_db::repos::credential_recovery_journal as journal;

pub(super) async fn held_pending(pool: &PgPool) -> (Fixture, AccountId, Vec<u8>) {
    let (fx, account, _) = checked_task(pool).await;
    held_pending_with(pool, fx, account).await
}
pub(super) async fn held_pending_with(
    pool: &PgPool,
    fx: Fixture,
    account: AccountId,
) -> (Fixture, AccountId, Vec<u8>) {
    sqlx::raw_sql("CREATE FUNCTION refuse_journal_refresh() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.token_version<>OLD.token_version THEN RAISE EXCEPTION 'fixture'; END IF; RETURN NEW; END $$; CREATE TRIGGER refuse_journal_refresh BEFORE UPDATE ON accounts FOR EACH ROW EXECUTE FUNCTION refuse_journal_refresh()")
        .execute(pool).await.unwrap();
    fx.storage
        .queue_refresh(Ok(tokens("journal-old-access", "journal-old-refresh")));
    fx.storage
        .listing_errors
        .lock()
        .unwrap()
        .push_back(DriverErrorKind::AuthExpired.into());
    assert_eq!(
        admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/accounts/{account}/directories"),
            Some(TOKEN),
            None
        )
        .await
        .0,
        200
    );
    sqlx::query("DROP TRIGGER refuse_journal_refresh ON accounts")
        .execute(pool)
        .await
        .unwrap();
    let path = format!("{}/token-recovery/{account}.pending", fx.root());
    let original = std::fs::read(&path).unwrap();
    let mut plain = fx
        .app
        .key
        .open(&original, &RowAad::TokenRecovery(account))
        .unwrap();
    // Model logs written after the restored database snapshot: fresh auth's
    // numeric version is lower, but its held-epoch identity proof is current.
    let start = b"vane-token-recovery-v1\0".len();
    plain[start..start + 8].copy_from_slice(&99u64.to_be_bytes());
    let bytes = fx
        .app
        .key
        .seal(&plain, &RowAad::TokenRecovery(account))
        .unwrap();
    std::fs::write(&path, &bytes).unwrap();
    std::fs::copy(
        &path,
        format!("{}/token-recovery/{account}.complete.tmp", fx.root()),
    )
    .unwrap();
    let fx = held_restart(pool, fx).await;
    (fx, account, bytes)
}
pub(super) async fn fresh(pool: &PgPool, fx: &Fixture, account: AccountId) {
    let version = accounts::get(pool, account)
        .await
        .unwrap()
        .unwrap()
        .token_version;
    assert_eq!(
        credential_authorizations::save(pool, fx, account, Uuid::now_v7(), version, "12345", None)
            .await
            .unwrap(),
        vane_db::repos::account_auth::Saved::Applied
    );
}
pub(super) async fn check(fx: &Fixture, account: AccountId) -> (u16, serde_json::Value) {
    admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/recovery/credentials/{account}/review"),
        Some(TOKEN),
        None,
    )
    .await
}
#[tokio::test]
#[ignore]
async fn recovery_journal_review_requires_fresh_proof_and_preserves_pending_database_and_file_bytes()
 {
    event_cases::with_event_database(|pool| async move {
        let (fx,account,bytes)=held_pending(&pool).await;
        assert_eq!(check(&fx,account).await.0,409);
        assert_eq!(admin_call(fx.app.clone(),"POST",&format!("/api/v1/recovery/credentials/{account}/review"),None,None).await.0,401);
        fresh(&pool,&fx,account).await;
        let before:serde_json::Value=sqlx::query_scalar("SELECT jsonb_build_object('account',(SELECT to_jsonb(a) FROM accounts a WHERE id=$1),'identity',(SELECT to_jsonb(i) FROM account_115_identities i WHERE account_id=$1),'proofs',(SELECT jsonb_agg(to_jsonb(p)) FROM credential_recovery_authorizations p))")
            .bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        let path=format!("{}/token-recovery/{account}.pending",fx.root());
        let metadata=std::fs::metadata(&path).unwrap();
        let (status,body)=check(&fx,account).await;
        assert_eq!(status,200,"{body}");
        let restored=vane_cloud::recovery_journal::Review::restore(serde_json::from_value(body["review"].clone()).unwrap()).unwrap();
        assert_eq!(body["evidence_hash"],restored.hash().unwrap());
        assert_eq!(body["review"]["authorization_evidence"]["token_version"],"2");
        assert_eq!(body["review"]["observation"]["sources"].as_array().unwrap().len(),2);
        assert!(body["review"]["observation"]["sources"].as_array().unwrap().iter().all(|s| s["expected_version"]=="99"));
        let text=body.to_string(); for secret in ["journal-old-access","journal-old-refresh","fresh-auth-access","fresh-auth-refresh"] {assert!(!text.contains(secret));}
        let after:serde_json::Value=sqlx::query_scalar("SELECT jsonb_build_object('account',(SELECT to_jsonb(a) FROM accounts a WHERE id=$1),'identity',(SELECT to_jsonb(i) FROM account_115_identities i WHERE account_id=$1),'proofs',(SELECT jsonb_agg(to_jsonb(p)) FROM credential_recovery_authorizations p))")
            .bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(before,after); assert_eq!(std::fs::read(&path).unwrap(),bytes);
        let after=std::fs::metadata(&path).unwrap();
        assert_eq!((metadata.ino(),metadata.mtime_nsec(),metadata.ctime_nsec()),(after.ino(),after.mtime_nsec(),after.ctime_nsec()));
        let (status,list)=admin_call(fx.app.clone(),"GET","/api/v1/recovery/credentials",Some(TOKEN),None).await;
        assert_eq!(status,200,"{list}"); assert_eq!(list["accounts"],json!([account.as_uuid()]));
        assert_eq!(review(&fx.app).await["blockers"]["credential_journal"],1);
        assert_eq!(fx.storage.refresh_calls(),1); assert!(!recovery::allowed(&pool).await.unwrap());
        let fx=held_restart(&pool,fx).await;
        assert_eq!(check(&fx,account).await.0,200); assert_eq!(std::fs::read(&path).unwrap(),bytes);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_journal_review_rejects_changed_identity_expired_proof_and_changed_file_objects() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, bytes) = held_pending(&pool).await;
        fresh(&pool, &fx, account).await;
        let (_, original) = check(&fx, account).await;
        *fx.storage.probe_identity.lock().unwrap() = Some("67890".into());
        assert_eq!(check(&fx, account).await.0, 409);
        *fx.storage.probe_identity.lock().unwrap() = Some("12345".into());
        let path = format!("{}/token-recovery/{account}.pending", fx.root());
        let replacement = format!("{}/replacement", fx.root());
        std::fs::write(&replacement, &bytes).unwrap();
        std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        let (status, changed) = check(&fx, account).await;
        assert_eq!(status, 200, "{changed}");
        assert_ne!(changed["evidence_hash"], original["evidence_hash"]);
        sqlx::query(
            "UPDATE account_115_identities SET last_auth_session_id=NULL WHERE account_id=$1",
        )
        .bind(account.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let calls = fx.storage.identity_calls.load(Ordering::SeqCst);
        assert_eq!(check(&fx, account).await.0, 409);
        assert_eq!(fx.storage.identity_calls.load(Ordering::SeqCst), calls);
        assert!(journal::load(&pool, &fx.app.key, account).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(fx.storage.refresh_calls(), 1);
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_journal_review_rechecks_credentials_after_quota_wait_and_cancellation_preserves_protection()
 {
    event_cases::with_event_database(|pool| async move {
        let (fx,account,bytes)=held_pending(&pool).await; fresh(&pool,&fx,account).await;
        sqlx::query("UPDATE accounts SET quota_config=jsonb_set(quota_config,'{list_qps}','0.1'::jsonb),quota_revision=quota_revision+1 WHERE id=$1")
            .bind(account.as_uuid()).execute(&pool).await.unwrap();
        let input=journal::load(&pool,&fx.app.key,account).await.unwrap().input;
        fx.app.governor.configure_versioned(account,input.account().quota_revision(),input.account().limits());
        drop(fx.app.governor.acquire_owned(account,vane_cloud::quota::Channel::List,vane_core::enums::QuotaClass::Incremental).await.unwrap());
        let calls=fx.storage.identity_calls.load(Ordering::SeqCst);
        let app=fx.app.clone();
        let pending=tokio::spawn(async move {vane_server::credential_recovery::review(&app,account).await});
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!pending.is_finished()); pending.abort(); assert!(pending.await.unwrap_err().is_cancelled());
        assert_eq!(fx.storage.identity_calls.load(Ordering::SeqCst),calls);
        let lease=tokio::time::timeout(Duration::from_secs(2),fx.app.locks.acquire(vane_db::LockDomain::AccountTokenRefresh,account.as_uuid())).await.unwrap().unwrap();
        lease.unlock().await.unwrap();
        let app=fx.app.clone();
        let waiting=tokio::spawn(async move {vane_server::credential_recovery::review(&app,account).await});
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waiting.is_finished()); fresh(&pool,&fx,account).await;
        let result=tokio::time::timeout(Duration::from_secs(12),waiting).await.unwrap().unwrap();
        assert_eq!(result.unwrap_err(),vane_cloud::recovery_journal::Error::Changed);
        assert_eq!(fx.storage.identity_calls.load(Ordering::SeqCst),calls,"no stale pair reaches the identity probe");
        assert_eq!(std::fs::read(format!("{}/token-recovery/{account}.pending",fx.root())).unwrap(),bytes);
        assert!(!recovery::allowed(&pool).await.unwrap()); assert_eq!(fx.storage.refresh_calls(),1);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_journal_unknown_files_block_whole_admission_and_readonly_binary_preserves_files()
{
    event_cases::with_event_database(|pool| async move {
        let (fx, account, bytes) = held_pending(&pool).await;
        fresh(&pool, &fx, account).await;
        let config = fx.env.0.lock().unwrap().clone();
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new(env!("CARGO_BIN_EXE_vane"))
                .arg("verify-restore")
                .env_clear()
                .envs(config)
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 pending accounts (not replayed)")
        );
        let foreign = format!("{}/token-recovery/foreign.archive", fx.root());
        std::fs::write(&foreign, b"unmanaged-original").unwrap();
        assert_eq!(check(&fx, account).await.0, 409);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/review",
                Some(TOKEN),
                None
            )
            .await
            .0,
            409
        );
        let config = fx.env.0.lock().unwrap().clone();
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new(env!("CARGO_BIN_EXE_vane"))
                .arg("verify-restore")
                .env_clear()
                .envs(config)
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("unmanaged-original"));
        assert_eq!(std::fs::read(&foreign).unwrap(), b"unmanaged-original");
        assert_eq!(
            std::fs::read(format!("{}/token-recovery/{account}.pending", fx.root())).unwrap(),
            bytes
        );
        assert!(!recovery::allowed(&pool).await.unwrap());
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}
