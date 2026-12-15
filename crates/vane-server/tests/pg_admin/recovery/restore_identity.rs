//! New restore epochs invalidate copied authorization receipts without changing data.
use super::*;
use vane_db::repos::{
    credential_recovery_authorizations as proofs, credential_recovery_journal as journal,
};
use vane_drivers::StorageDriver;

async fn latch(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar("SELECT jsonb_build_object('state',(SELECT to_jsonb(r) FROM recovery_admission r),'audit',(SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM recovery_admission_audit a))")
        .fetch_one(pool).await.unwrap()
}
async fn business(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar("SELECT jsonb_build_object('accounts',(SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM accounts a),'identities',(SELECT jsonb_agg(to_jsonb(i) ORDER BY account_id) FROM account_115_identities i),'quotas',(SELECT jsonb_agg(to_jsonb(q) ORDER BY account_id) FROM account_quota_states q),'tasks',(SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM sync_tasks t),'runs',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM sync_runs r),'requests',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM library_requests r),'files',(SELECT jsonb_agg(to_jsonb(f) ORDER BY id) FROM media_files f),'organizer',(SELECT jsonb_agg(to_jsonb(e) ORDER BY id) FROM organizer_executions e),'proofs',(SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM credential_recovery_authorizations p),'migrations',(SELECT jsonb_agg(to_jsonb(m) ORDER BY version) FROM _sqlx_migrations m))")
        .fetch_one(pool).await.unwrap()
}
async fn lease_released(pool: &PgPool) {
    assert!(
        until(
            || async {
                match recovery::RuntimeLease::acquire(pool).await {
                    Ok(lease) => {
                        lease.close().await.unwrap();
                        true
                    }
                    Err(_) => false,
                }
            },
            Duration::from_secs(3)
        )
        .await,
        "cancelled preparation must release maintenance exclusion"
    );
}

#[tokio::test]
#[ignore]
async fn new_restore_identity_preserves_old_data_and_requires_new_same_identity_authorization() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, bytes) = credential_journals::held_pending(&pool).await;
        credential_journals::fresh(&pool, &fx, account).await;
        assert_eq!(credential_journals::check(&fx, account).await.0, 200);
        let old_epoch = recovery::status(&pool).await.unwrap().unwrap().epoch;
        let proof = proofs::latest(&pool, old_epoch, account)
            .await
            .unwrap()
            .unwrap();
        let Fixture {
            app,
            env,
            storage,
            tag,
            _dir,
            _wire,
        } = fx;
        let driver = app.open115.clone();
        app.shutdown(Duration::from_secs(3)).await;
        drop(app);
        let before = business(&pool).await;
        let old_audit = latch(&pool).await["audit"].clone();
        let restore_id = Uuid::now_v7();
        assert_eq!(
            prepare_after_stop(&pool, Some(restore_id)).await.epoch,
            restore_id
        );
        let after = business(&pool).await;
        for (table, value) in before.as_object().unwrap() {
            assert!(
                *value == after[table],
                "offline preparation changed business table {table}"
            );
        }
        assert_ne!(old_epoch, restore_id);
        let audit = latch(&pool).await["audit"].as_array().unwrap().clone();
        assert_eq!(audit.len(), old_audit.as_array().unwrap().len() + 1);
        for old in old_audit.as_array().unwrap() {
            assert!(audit.contains(old));
        }
        let app = bootstrap_app(env.clone(), driver, storage.clone()).await;
        vane_server::library::suspend_for_test(&app).await;
        let fx = Fixture {
            app,
            env,
            storage,
            tag,
            _dir,
            _wire,
        };
        let account_before = accounts::get(&pool, account).await.unwrap().unwrap();
        assert!(
            proofs::latest(&pool, restore_id, account)
                .await
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            journal::load(&pool, &fx.app.key, account).await,
            Err(vane_cloud::recovery_journal::Error::AuthorizationRequired)
        ));
        assert_eq!(credential_journals::check(&fx, account).await.0, 409);
        assert_eq!(
            credential_authorizations::save(
                &pool,
                &fx,
                account,
                proof.snapshot().auth_session_id,
                0,
                "12345",
                None
            )
            .await
            .unwrap(),
            vane_db::repos::account_auth::Saved::Applied
        );
        assert!(
            proofs::latest(&pool, restore_id, account)
                .await
                .unwrap()
                .is_none(),
            "old session's idempotent branch cannot mint a new epoch proof"
        );
        assert!(accounts::get(&pool, account).await.unwrap().unwrap() == account_before);
        assert_eq!(business(&pool).await["proofs"], before["proofs"]);
        credential_journals::fresh(&pool, &fx, account).await;
        assert_eq!(credential_journals::check(&fx, account).await.0, 200);
        assert_eq!(review(&fx.app).await["blockers"]["credential_journal"], 1);
        for name in [
            format!("{account}.pending"),
            format!("{account}.complete.tmp"),
        ] {
            assert_eq!(
                std::fs::read(format!("{}/token-recovery/{name}", fx.root())).unwrap(),
                bytes
            );
        }
        assert_eq!(
            fx.storage.refresh_calls(),
            1,
            "no automatic refresh during preparation or reauthorization"
        );
        proofs::verify_restore(&pool).await.unwrap();
        recovery::verify_restore(&pool).await.unwrap();
        assert!(!recovery::allowed(&pool).await.unwrap());
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn restore_identity_retries_only_current_keyed_held_receipt_and_rejects_used_ids() {
    event_cases::with_event_database(|pool| async move {
        let initial = recovery::prepare(&pool).await.unwrap();
        let original = latch(&pool).await;
        assert_eq!(
            recovery::prepare_for_restore(&pool, initial.epoch)
                .await
                .unwrap()
                .epoch,
            initial.epoch
        );
        assert!(
            recovery::prepare_for_restore(&pool, Uuid::nil())
                .await
                .is_err()
        );
        assert_eq!(latch(&pool).await, original);
        let id = Uuid::now_v7();
        assert_eq!(
            recovery::prepare_for_restore(&pool, id)
                .await
                .unwrap()
                .epoch,
            id
        );
        let original = latch(&pool).await;
        assert_eq!(
            recovery::prepare_for_restore(&pool, id)
                .await
                .unwrap()
                .epoch,
            id
        );
        assert_eq!(recovery::prepare(&pool).await.unwrap().epoch, id);
        assert_eq!(
            latch(&pool).await,
            original,
            "lost receipt retries preserve preparation timestamp and audit"
        );
        let next = Uuid::now_v7();
        recovery::prepare_for_restore(&pool, next).await.unwrap();
        let original = latch(&pool).await;
        for used in [initial.epoch, id] {
            assert!(recovery::prepare_for_restore(&pool, used).await.is_err());
        }
        assert_eq!(latch(&pool).await, original);
        let snapshot = recovery::snapshot(&mut pool.acquire().await.unwrap())
            .await
            .unwrap();
        let hash = "a".repeat(64);
        recovery::admit(
            &pool,
            next,
            &snapshot,
            &hash,
            &json!({"version":1,"hash":hash}),
        )
        .await
        .unwrap();
        let admitted = latch(&pool).await;
        assert!(recovery::prepare_for_restore(&pool, next).await.is_err());
        assert_eq!(latch(&pool).await, admitted);
        assert!(recovery::allowed(&pool).await.unwrap());
        let fresh = recovery::prepare(&pool).await.unwrap();
        assert_ne!(
            fresh.epoch, next,
            "one-call preparation from admitted state starts another held epoch"
        );
        recovery::verify_restore(&pool).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn restore_identity_failed_receipt_rolls_back_initial_and_existing_state() {
    event_cases::with_event_database(|pool| async move {
        sqlx::raw_sql("CREATE FUNCTION refuse_restore_receipt() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture'; END $$; CREATE TRIGGER refuse_restore_receipt BEFORE INSERT ON recovery_admission_audit FOR EACH ROW EXECUTE FUNCTION refuse_restore_receipt()")
            .execute(&pool).await.unwrap();
        let before = latch(&pool).await;
        assert!(recovery::prepare_for_restore(&pool, Uuid::now_v7()).await.is_err());
        assert_eq!(latch(&pool).await, before);
        lease_released(&pool).await;
        assert!(recovery::allowed(&pool).await.unwrap());
        sqlx::query("DROP TRIGGER refuse_restore_receipt ON recovery_admission_audit").execute(&pool).await.unwrap();
        recovery::prepare(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER refuse_restore_receipt BEFORE INSERT ON recovery_admission_audit FOR EACH ROW EXECUTE FUNCTION refuse_restore_receipt()")
            .execute(&pool).await.unwrap();
        let before = latch(&pool).await;
        let id = Uuid::now_v7();
        assert!(recovery::prepare_for_restore(&pool, id).await.is_err());
        assert_eq!(latch(&pool).await, before);
        lease_released(&pool).await;
        assert!(!recovery::allowed(&pool).await.unwrap());
        sqlx::query("DROP TRIGGER refuse_restore_receipt ON recovery_admission_audit").execute(&pool).await.unwrap();
        assert_eq!(recovery::prepare_for_restore(&pool, id).await.unwrap().epoch, id);
    }).await;
}

#[tokio::test]
#[ignore]
async fn restore_identity_cancellation_and_lock_timeout_preserve_original_epoch_and_release_lease()
{
    event_cases::with_event_database(|pool| async move {
        let old = recovery::prepare(&pool).await.unwrap();
        let before = latch(&pool).await;
        let mut fence = pool.begin().await.unwrap();
        sqlx::query("SELECT epoch FROM recovery_admission WHERE singleton FOR UPDATE").execute(&mut *fence).await.unwrap();
        let id = Uuid::now_v7();
        let waiting = { let pool = pool.clone(); tokio::spawn(async move { recovery::prepare_for_restore(&pool, id).await }) };
        assert!(until(|| async { sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE '%FROM recovery_admission%FOR UPDATE%')")
            .fetch_one(&pool).await.unwrap() }, Duration::from_secs(2)).await);
        assert!(recovery::RuntimeLease::acquire(&pool).await.is_err(), "preparation owns exclusion while waiting");
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        assert_eq!(latch(&pool).await, before);
        lease_released(&pool).await;
        assert!(recovery::prepare_for_restore(&pool, id).await.is_err(), "bounded lock wait must fail without changing the epoch");
        assert_eq!(latch(&pool).await, before);
        lease_released(&pool).await;
        fence.rollback().await.unwrap();
        assert_eq!(recovery::status(&pool).await.unwrap().unwrap().epoch, old.epoch);
        recovery::prepare_for_restore(&pool, id).await.unwrap();
        recovery::verify_restore(&pool).await.unwrap();
    }).await;
}

#[tokio::test]
#[ignore]
async fn restore_identity_cancellation_at_receipt_insert_rolls_back_updated_epoch() {
    event_cases::with_event_database(|pool| async move {
        recovery::prepare(&pool).await.unwrap();
        let before = latch(&pool).await;
        sqlx::raw_sql("CREATE FUNCTION wait_restore_receipt() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(1947054); RETURN NEW; END $$; CREATE TRIGGER wait_restore_receipt BEFORE INSERT ON recovery_admission_audit FOR EACH ROW EXECUTE FUNCTION wait_restore_receipt()")
            .execute(&pool).await.unwrap();
        let mut fence = pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(1947054)").execute(&mut *fence).await.unwrap();
        let id = Uuid::now_v7();
        let waiting = { let pool = pool.clone(); tokio::spawn(async move { recovery::prepare_for_restore(&pool, id).await }) };
        assert!(until(|| async { sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE '%INSERT INTO recovery_admission_audit%')")
            .fetch_one(&pool).await.unwrap() }, Duration::from_secs(2)).await, "preparation reached receipt insert after changing latch in its transaction");
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        lease_released(&pool).await;
        assert_eq!(latch(&pool).await, before, "cancelled final insert rolls back the updated epoch and prepared time");
        assert!(!recovery::allowed(&pool).await.unwrap());
        fence.rollback().await.unwrap();
        sqlx::query("DROP TRIGGER wait_restore_receipt ON recovery_admission_audit").execute(&pool).await.unwrap();
        assert_eq!(recovery::prepare_for_restore(&pool, id).await.unwrap().epoch, id);
        recovery::verify_restore(&pool).await.unwrap();
    }).await;
}

#[tokio::test]
#[ignore]
async fn restore_identity_corrupt_prepared_evidence_rejects_verification_preparation_and_startup() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, _) = checked_task(&pool).await;
        let id = Uuid::now_v7();
        let fx = held_restart_with(&pool, fx, Some(id)).await;
        credential_journals::fresh(&pool, &fx, account).await;
        let account_before = accounts::get(&pool, account).await.unwrap().unwrap();
        let valid = json!({"version":1,"restore_id":id});
        for invalid in [json!(null), json!({"version":2,"restore_id":id}), json!({"version":1,"restore_id":Uuid::now_v7()}), json!({"version":1,"restore_id":id,"secret":"fixture-secret"})] {
            sqlx::query("UPDATE recovery_admission_audit SET evidence=$2 WHERE epoch=$1 AND action='prepared'").bind(id).bind(invalid).execute(&pool).await.unwrap();
            assert!(recovery::verify_restore(&pool).await.is_err());
            assert!(journal::load(&pool, &fx.app.key, account).await.is_err());
            assert!(proofs::verify_restore(&pool).await.is_err());
            assert!(credential_authorizations::save(&pool, &fx, account, Uuid::now_v7(), account_before.token_version, "12345", None).await.is_err());
            assert!(accounts::get(&pool, account).await.unwrap().unwrap() == account_before);
            let snapshot = recovery::snapshot(&mut pool.acquire().await.unwrap()).await.unwrap();
            let hash = "a".repeat(64);
            assert!(recovery::admit(&pool, id, &snapshot, &hash, &json!({"version":1,"hash":hash})).await.is_err());
            assert!(!recovery::allowed(&pool).await.unwrap());
        }
        let database = pool.connect_options().to_url_lossy().to_string();
        let data_dir = fx.root();
        let key = vane_core::config::EnvSource::get(&fx.env, "VANE_MASTER_KEY").unwrap();
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new(env!("CARGO_BIN_EXE_vane"))
                .arg("verify-restore").env_clear()
                .env("VANE_MASTER_KEY", key)
                .env("VANE_DATABASE_URL", database).env("VANE_DATA_DIR", data_dir)
                .output().unwrap()
        }).await.unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("recovery admission record is invalid"));
        assert!(!error.contains("fixture-secret"));
        let before = latch(&pool).await;
        let Fixture { app, env, storage, tag: _, _wire, _dir } = fx;
        let driver = app.open115.clone();
        app.shutdown(Duration::from_secs(2)).await;
        drop(app);
        lease_released(&pool).await;
        assert!(recovery::prepare(&pool).await.is_err());
        lease_released(&pool).await;
        assert!(recovery::prepare_for_restore(&pool, id).await.is_err());
        lease_released(&pool).await;
        assert!(recovery::prepare_for_restore(&pool, Uuid::now_v7()).await.is_err());
        assert_eq!(latch(&pool).await, before);
        lease_released(&pool).await;
        let cfg = vane_core::config::StaticConfig::load_with(&Default::default(), &env, &[]).unwrap();
        let error = vane_server::App::bootstrap_with(cfg, vane_server::ReloadSource { cli: Default::default(), env: Box::new(env.clone()), default_paths: vec![] }, vane_server::BootstrapDeps { open115: driver.clone(), storage_overrides: vec![storage.clone() as Arc<dyn StorageDriver>], events: None, combined_auth: None, browser_sessions: None }).await.err().unwrap();
        assert!(error.to_string().contains("invalid recovery preparation evidence"));
        assert!(!error.to_string().contains("fixture-secret"));
        lease_released(&pool).await;
        sqlx::query("UPDATE recovery_admission_audit SET evidence=$2 WHERE epoch=$1 AND action='prepared'").bind(id).bind(valid).execute(&pool).await.unwrap();
        recovery::verify_restore(&pool).await.unwrap();
        let app = bootstrap_app(env, driver, storage).await;
        app.shutdown(Duration::from_secs(2)).await;
        drop(_dir);
    }).await;
}

#[tokio::test]
#[ignore]
async fn restore_identity_missing_current_schema_and_bad_evidence_never_default() {
    event_cases::with_event_database(|pool| async move {
        let old = recovery::prepare(&pool).await.unwrap().epoch;
        recovery::prepare_for_restore(&pool, Uuid::now_v7())
            .await
            .unwrap();
        sqlx::query("UPDATE _sqlx_migrations SET success=false WHERE version=2026121201")
            .execute(&pool)
            .await
            .unwrap();
        assert!(recovery::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE _sqlx_migrations SET success=true WHERE version=2026121201")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE recovery_admission_audit SET evidence='[]'::jsonb WHERE epoch=$1")
            .bind(old)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            recovery::verify_restore(&pool).await.is_err(),
            "historical prepared evidence is checked too"
        );
        sqlx::query("UPDATE recovery_admission_audit SET evidence=$2 WHERE epoch=$1")
            .bind(old)
            .bind(json!({"version":1,"restore_id":old}))
            .execute(&pool)
            .await
            .unwrap();
        recovery::verify_restore(&pool).await.unwrap();
        sqlx::query("ALTER TABLE recovery_admission RENAME TO restore_state_fixture")
            .execute(&pool)
            .await
            .unwrap();
        assert!(recovery::verify_restore(&pool).await.is_err());
        sqlx::query("ALTER TABLE recovery_admission_audit RENAME TO restore_audit_fixture")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            recovery::verify_restore(&pool).await.is_err(),
            "recorded modern migration with both tables missing is invalid"
        );
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version=2026121201")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            recovery::verify_restore(&pool).await.is_err(),
            "missing current baseline is invalid"
        );
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version>=2026121201")
            .execute(&pool)
            .await
            .unwrap();
        assert!(recovery::verify_restore(&pool).await.is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM restore_audit_fixture")
                .fetch_one(&pool)
                .await
                .unwrap(),
            2
        );
    })
    .await;
}
