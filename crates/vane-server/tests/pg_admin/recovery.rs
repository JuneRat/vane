//! Restore admission against isolated PostgreSQL and offline providers.
use super::*;
use serde_json::json;
use uuid::Uuid;
use vane_db::repos::{library_requests as requests, recovery};
use vane_library::{State, Store};
#[path = "recovery/credential_authorizations.rs"]
mod credential_authorizations;
#[path = "recovery/credential_dispositions.rs"]
mod credential_dispositions;
#[path = "recovery/credential_execution.rs"]
mod credential_execution;
#[path = "recovery/credential_journals.rs"]
mod credential_journals;
#[path = "recovery/credential_management.rs"]
mod credential_management;
#[path = "recovery/local_intents.rs"]
mod local_intents;
#[path = "recovery/paired_backup.rs"]
mod paired_backup;
#[path = "recovery/paired_media.rs"]
mod paired_media;
#[path = "recovery/restore_identity.rs"]
mod restore_identity;

async fn held_restart(pool: &PgPool, fx: Fixture) -> Fixture {
    held_restart_with(pool, fx, None).await
}
async fn held_restart_with(pool: &PgPool, fx: Fixture, restore_id: Option<Uuid>) -> Fixture {
    assert!(
        recovery::prepare(pool).await.is_err(),
        "running core owns its maintenance lease"
    );
    assert!(
        recovery::prepare_for_restore(pool, Uuid::now_v7())
            .await
            .is_err()
    );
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
    let first = prepare_after_stop(pool, restore_id).await;
    assert_eq!(recovery::prepare(pool).await.unwrap().epoch, first.epoch);
    if let Some(id) = restore_id {
        assert_eq!(
            recovery::prepare_for_restore(pool, id).await.unwrap().epoch,
            id
        );
    }
    let app = bootstrap_app(env.clone(), driver, storage.clone()).await;
    vane_server::library::suspend_for_test(&app).await;
    Fixture {
        app,
        env,
        storage,
        tag,
        _dir,
        _wire,
    }
}
pub(super) async fn prepare_after_stop(
    pool: &PgPool,
    restore_id: Option<Uuid>,
) -> recovery::Status {
    // Closing a connection sends Terminate; PostgreSQL may release its session
    // lease just after the client returns. Only retry that specific refusal.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let result = match restore_id {
                Some(id) => recovery::prepare_for_restore(pool, id).await,
                None => recovery::prepare(pool).await,
            };
            match result {
                Ok(status) => break status,
                Err(vane_db::DbError::Core(vane_core::CoreError::Invariant(error)))
                    if error.0 == "stop all core/all processes before recovery preparation" =>
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("recovery preparation failed: {error}"),
            }
        }
    })
    .await
    .expect("stopped core must release its PostgreSQL maintenance lease")
}
async fn checked_task(pool: &PgPool) -> (Fixture, AccountId, TaskId) {
    let fx = fixture(pool).await;
    vane_server::library::suspend_for_test(&fx.app).await;
    let account = create_account(&fx.app, "recovery").await;
    let root = format!("{}/library", fx.root());
    std::fs::create_dir(&root).unwrap();
    let (task, _) = create_task(&fx.app, account, root, None).await;
    let version = accounts::get(pool, account)
        .await
        .unwrap()
        .unwrap()
        .token_version;
    assert!(
        vane_db::repos::account_auth::bind_identity(pool, account, version, "12345")
            .await
            .unwrap()
    );
    *fx.storage.probe_identity.lock().unwrap() = Some("12345".into());
    (fx, account, task)
}
async fn review(app: &Arc<vane_server::App>) -> serde_json::Value {
    let (status, body) = admin_call(
        app.clone(),
        "POST",
        "/api/v1/recovery/review",
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    body
}
fn confirmation(value: &serde_json::Value) -> serde_json::Value {
    json!({"epoch":value["epoch"],"evidence_hash":value["evidence_hash"],"acknowledge_current_state":true})
}

#[tokio::test]
#[ignore]
async fn recovery_holds_survive_restart_and_gate_direct_workers_and_http() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _, task) = checked_task(&pool).await;
        let run = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        let before = sync_runs::get(&pool, run.id).await.unwrap().unwrap();
        let fx = held_restart(&pool, fx).await;
        assert!(!recovery::allowed(&pool).await.unwrap());
        assert_eq!(
            sync_runs::get(&pool, run.id).await.unwrap().unwrap(),
            before,
            "startup must preserve old run evidence"
        );
        Scheduler::new(fx.app.clone(), SchedulerConfig::default())
            .tick()
            .await;
        fx.app.events.tick(&fx.app).await.unwrap();
        vane_server::prewarm::step(&fx.app, task).await.unwrap();
        vane_server::prewarm::targeted_step(&fx.app, task)
            .await
            .unwrap();
        vane_server::library::rotate_for_test(&fx.app, 16)
            .await
            .unwrap();
        assert!(matches!(
            fx.app
                .engine
                .run_task(
                    task,
                    vane_library_adapter::RunOptions {
                        force: true,
                        mode: SyncRunMode::Incremental,
                        ..Default::default()
                    }
                )
                .await,
            Err(vane_library_adapter::AdapterError::Db(
                vane_db::DbError::RecoveryHeld
            ))
        ));
        assert!(matches!(
            vane_server::organizer_execution::prepare_live(
                &fx.app,
                Uuid::now_v7(),
                &"0".repeat(64),
                vec![]
            )
            .await,
            Err(vane_server::organizer_execution::ExecutionError::Database(
                vane_db::DbError::RecoveryHeld
            ))
        ));
        for (method, url, body) in [
            (
                "POST",
                format!("/api/v1/sync-tasks/{task}/run"),
                Some(json!({"mode":"INCREMENTAL","force":true})),
            ),
            (
                "POST",
                format!("/api/v1/sync-tasks/{task}/prewarm/run"),
                None,
            ),
            (
                "POST",
                "/api/v1/pending-deletes/approve".into(),
                Some(json!({})),
            ),
        ] {
            let (code, value) = admin_call(fx.app.clone(), method, &url, Some(TOKEN), body).await;
            assert_eq!(code, 409, "{value}");
            assert_eq!(value["error"]["code"], "recovery_held");
        }
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        assert!(fx.storage.flat_calls.lock().unwrap().is_empty());
        assert_eq!(fx.storage.refresh_calls(), 0);
        for (url, expected) in [
            ("/api/v1/library/requests", 401),
            ("/api/v1/sync/trigger-path", 404),
        ] {
            assert_eq!(
                admin_call(
                    fx.app.clone(),
                    "POST",
                    url,
                    Some("wrong"),
                    Some(json!({"path":"Movie"}))
                )
                .await
                .0,
                expected
            );
        }
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/sync/trigger-path",
                Some("recovery-webhook-test-only"),
                Some(json!({"path":"Movie"}))
            )
            .await
            .0,
            404
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("/api/v1/organizer/executions/{}/cancel", Uuid::now_v7()),
                Some(TOKEN),
                Some(json!({}))
            )
            .await
            .0,
            404
        );
        let view = review(&fx.app).await;
        assert_eq!(view["ready"], false);
        assert_eq!(view["blockers"]["sync_runs"], 1);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/review",
                None,
                None
            )
            .await
            .0,
            401
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("/api/v1/sync-runs/{}/cancel", run.id),
                Some(TOKEN),
                None
            )
            .await
            .0,
            202
        );
        assert!(
            until(
                || async {
                    sync_runs::get(&pool, run.id).await.unwrap().unwrap().status == "CANCELLED"
                },
                Duration::from_secs(3)
            )
            .await
        );
        let view = review(&fx.app).await;
        assert_eq!(view["ready"], true, "{view}");
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&view))
            )
            .await
            .0,
            204
        );
        assert!(recovery::allowed(&pool).await.unwrap());
        recovery::verify_restore(&pool).await.unwrap();
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_refuses_changed_identity_roots_confirmation_and_rolls_back_audit_failure() {
    event_cases::with_event_database(|pool| async move {
        let (fx,_,task)=checked_task(&pool).await;
        let fx=held_restart(&pool,fx).await;
        *fx.storage.probe_identity.lock().unwrap()=Some("67890".into());
        let bad=review(&fx.app).await; assert_eq!(bad["ready"],false); assert!(!bad["issues"].as_array().unwrap().is_empty());
        *fx.storage.probe_identity.lock().unwrap()=Some("12345".into());
        let good=review(&fx.app).await;assert_eq!(good["ready"],true,"{good}");
        let mut unack=confirmation(&good);unack["acknowledge_current_state"]=json!(false);
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(unack)).await.0,400);
        sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(confirmation(&good))).await.0,409);
        let good=review(&fx.app).await;assert_eq!(good["ready"],true,"{good}");
        sqlx::raw_sql("CREATE FUNCTION fail_recovery_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.action='admitted' THEN RAISE EXCEPTION 'fixture'; END IF; RETURN NEW; END $$; CREATE TRIGGER fail_recovery_audit BEFORE INSERT ON recovery_admission_audit FOR EACH ROW EXECUTE FUNCTION fail_recovery_audit()").execute(&pool).await.unwrap();
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(confirmation(&good))).await.0,409);
        assert!(!recovery::allowed(&pool).await.unwrap());
        sqlx::query("DROP TRIGGER fail_recovery_audit ON recovery_admission_audit").execute(&pool).await.unwrap();
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(confirmation(&good))).await.0,204);
        let count=fx.storage.identity_calls.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(confirmation(&good))).await.0,204);
        assert_eq!(fx.storage.identity_calls.load(std::sync::atomic::Ordering::SeqCst),count,"idempotent retry must not probe upstream");
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_retains_requests_until_explicit_cancel_and_never_refreshes_old_credentials() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        let (binding, _) = requests::binding(
            &pool,
            task.as_uuid(),
            vane_server::library::revision_for_test(&fx.app),
        )
        .await
        .unwrap();
        let client = Uuid::now_v7();
        requests::create_client(&pool, client, task.as_uuid(), "restore", &"b".repeat(64))
            .await
            .unwrap();
        let request = requests::PgStore(pool.clone())
            .accept(
                client,
                "held",
                &vane_library::Target {
                    binding,
                    relative_path: "Movie".into(),
                    directory_id: "10".into(),
                },
            )
            .await
            .unwrap();
        let fx = held_restart(&pool, fx).await;
        vane_server::library::dispatch_for_test(&fx.app, request.id())
            .await
            .unwrap();
        assert_eq!(
            requests::PgStore(pool.clone())
                .get(request.id())
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Waiting
        );
        let view = review(&fx.app).await;
        assert_eq!(view["blockers"]["library_requests"], 1);
        requests::cancel(&pool, request.id()).await.unwrap();
        vane_server::library::dispatch_for_test(&fx.app, request.id())
            .await
            .unwrap();
        assert_eq!(
            requests::PgStore(pool.clone())
                .get(request.id())
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Cancelled
        );
        let expired = creds("old-access", "old-refresh", -10);
        let envelope = vane_db::rows::seal_credentials(&fx.app.key, account, &expired).unwrap();
        sqlx::query("UPDATE accounts SET credentials_enc=$2 WHERE id=$1")
            .bind(account.as_uuid())
            .bind(envelope)
            .execute(&pool)
            .await
            .unwrap();
        let view = review(&fx.app).await;
        assert_eq!(view["ready"], false);
        assert_eq!(
            fx.storage.refresh_calls(),
            0,
            "restore review must not rotate old refresh tokens"
        );
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_keeps_pending_credentials_without_replaying_after_restart_or_read() {
    use vane_cloud::credentials::CredentialStore;
    event_cases::with_event_database(|pool| async move {
        let (fx, account, _) = checked_task(&pool).await;
        let store = vane_db::PgCredentialStore::new(pool.clone(), fx.app.key.clone());
        let before = store.load(account).await.unwrap();
        // Preserve the real encrypted journal when the post-refresh CAS fails.
        sqlx::raw_sql("CREATE FUNCTION fail_recovery_credentials() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.token_version<>OLD.token_version THEN RAISE EXCEPTION 'fixture'; END IF; RETURN NEW; END $$; CREATE TRIGGER fail_recovery_credentials BEFORE UPDATE ON accounts FOR EACH ROW EXECUTE FUNCTION fail_recovery_credentials()")
            .execute(&pool).await.unwrap();
        fx.storage.queue_refresh(Ok(tokens("recovery-new-access", "recovery-new-refresh")));
        fx.storage.listing_errors.lock().unwrap().push_back(DriverErrorKind::AuthExpired.into());
        let uri = format!("/api/v1/accounts/{account}/directories");
        assert_eq!(admin_call(fx.app.clone(),"GET",&uri,Some(TOKEN),None).await.0,200);
        sqlx::query("DROP TRIGGER fail_recovery_credentials ON accounts")
            .execute(&pool).await.unwrap();
        let path = format!("{}/token-recovery/{account}.pending",fx.root());
        let journal = std::fs::read(&path).unwrap();
        let fx = held_restart(&pool,fx).await;
        assert_eq!(store.load(account).await.unwrap().token_version(),before.token_version());
        assert_eq!(admin_call(fx.app.clone(),"GET",&uri,Some(TOKEN),None).await.0,200);
        assert_eq!(store.load(account).await.unwrap().token_version(),before.token_version());
        assert_eq!(std::fs::read(&path).unwrap(),journal);
        let view = review(&fx.app).await;
        assert_eq!(view["ready"],false);
        assert_eq!(view["blockers"]["credential_journal"],1);
        assert_eq!(fx.storage.refresh_calls(),1,"no additional token rotation during recovery");
        assert_eq!(fx.storage.identity_calls.load(std::sync::atomic::Ordering::SeqCst),0);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_rechecks_local_mount_identity_and_commit_snapshot() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _, task) = checked_task(&pool).await;
        let fx = held_restart(&pool, fx).await;
        let good = review(&fx.app).await;
        assert_eq!(good["ready"], true);
        let root = format!("{}/library", fx.root());
        std::fs::write(format!("{root}/foreign.txt"), "preserve").unwrap();
        std::fs::rename(&root, format!("{}/original", fx.root())).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&good))
            )
            .await
            .0,
            409
        );
        assert_eq!(
            std::fs::read_to_string(format!("{}/original/foreign.txt", fx.root())).unwrap(),
            "preserve"
        );
        let expected = recovery::snapshot(&mut pool.acquire().await.unwrap())
            .await
            .unwrap();
        sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let epoch: Uuid = good["epoch"].as_str().unwrap().parse().unwrap();
        let hash = good["evidence_hash"].as_str().unwrap();
        assert!(
            recovery::admit(
                &pool,
                epoch,
                &expected,
                hash,
                &json!({"version":1,"hash":hash})
            )
            .await
            .is_err()
        );
        assert!(!recovery::allowed(&pool).await.unwrap());
        let good = review(&fx.app).await;
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&good))
            )
            .await
            .0,
            204
        );
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_media_probe_is_readonly_and_invalid_or_failed_bindings_block_admission() {
    use vane_core::{entity::UpstreamUrl, secret::SecretString};
    use vane_media::{MediaServer, ServerKind};
    event_cases::with_event_database(|pool| async move {
        let (fx, _, task) = checked_task(&pool).await;
        let wire = Arc::new(MockServer::start().await);
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"Items":[],"TotalRecordCount":0})),
            )
            .mount(&wire)
            .await;
        let server = MediaServer::register(
            "recovery-media",
            ServerKind::Emby,
            UpstreamUrl::new(&wire.uri()).unwrap(),
            SecretString::new("fixture-key"),
            Some("restore.test"),
            None,
            vec![],
        )
        .unwrap();
        media_servers::insert(&pool, &server, &fx.app.key)
            .await
            .unwrap();
        media_servers::set_task_bindings(&pool, task, &[(server.id(), Some("library"))])
            .await
            .unwrap();
        let fx = held_restart(&pool, fx).await;
        let view = review(&fx.app).await;
        assert_eq!(view["ready"], true, "{view}");
        assert!(
            wire.received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| r.method == "GET")
        );
        wire.reset().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&wire)
            .await;
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&view))
            )
            .await
            .0,
            409
        );
        assert!(!recovery::allowed(&pool).await.unwrap());
        sqlx::query("UPDATE media_servers SET api_key_enc='\\x00' WHERE id=$1")
            .bind(server.id().as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let view = review(&fx.app).await;
        assert_eq!(
            view["ready"], false,
            "invalid binding must not disappear from recovery verification"
        );
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_resets_absence_grace_atomically_but_preserves_observation_history() {
    use vane_db::repos::library_observations as observations;
    event_cases::with_event_database(|pool| async move {
        let (fx,account,task)=checked_task(&pool).await;
        let (binding,_)=requests::binding(&pool,task.as_uuid(),vane_server::library::revision_for_test(&fx.app)).await.unwrap();
        let generation=binding.generation;
        observations::seed(&pool,&binding).await.unwrap();
        let id=observations::enqueue(&pool,vane_library::Target{binding,relative_path:String::new(),directory_id:"0".into()},vane_library::Origin::Scheduled).await.unwrap().unwrap();
        let request=requests::PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        let run=sync_runs::start_directory_request(&pool,&request).await.unwrap();
        observations::begin(&pool,id).await.unwrap();
        let progress=vane_library::observation::Progress::fresh().page(Some(0),0,None).unwrap();
        assert!(observations::commit_page(&pool,&request,0,progress,&[],&[],&[],run.run_seq).await.unwrap());
        observations::complete(&pool,id).await.unwrap();
        let original_observation=observations::get(&pool,id).await.unwrap().unwrap();
        let original_completed=original_observation.completed_at.unwrap();
        let cleanup=vane_library::cleanup::Snapshot::new(request.target().binding.clone(),request.scope(),request.target().relative_path.clone()).unwrap();
        vane_db::repos::library_cleanup::begin(&pool,id,&cleanup).await.unwrap();
        vane_db::repos::library_cleanup::complete(&pool,id,&request.target().directory_id,original_completed).await.unwrap();
        requests::bind_run(&pool,&request).await.unwrap();
        sync_runs::finish(&pool,run.id,SyncRunStatus::Completed,None,&json!({}),None).await.unwrap();
        requests::update(&pool,id,State::Succeeded,None).await.unwrap();
        let file:Uuid=sqlx::query_scalar("INSERT INTO media_files(task_id,account_id,driver_kind,file_id,file_category,remote_rel_path,size_bytes,status) VALUES($1,$2,'OPEN115','100','VIDEO','Movie.mkv',1,'ACTIVE') RETURNING id")
            .bind(task.as_uuid()).bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO library_missing(media_file_id,binding_generation,first_missing_at,last_observation_id,observations) VALUES($1,$2,now()-interval '3 days',$3,2)")
            .bind(file).bind(generation).bind(id).execute(&pool).await.unwrap();
        let fx=held_restart(&pool,fx).await;
        let good=review(&fx.app).await;assert_eq!(good["ready"],true,"{good}");
        sqlx::query("UPDATE library_cleanup_observations SET completed_at=completed_at+interval '1 second' WHERE run_id=$1").bind(id).execute(&pool).await.unwrap();
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(confirmation(&good))).await.0,409,"changed cleanup evidence invalidates the original review");
        sqlx::query("UPDATE library_cleanup_observations SET completed_at=$2 WHERE run_id=$1").bind(id).bind(original_completed).execute(&pool).await.unwrap();
        sqlx::raw_sql("CREATE FUNCTION reject_recovery_release() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NOT NEW.held THEN RAISE EXCEPTION 'fixture'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_recovery_release BEFORE UPDATE ON recovery_admission FOR EACH ROW EXECUTE FUNCTION reject_recovery_release()").execute(&pool).await.unwrap();
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(confirmation(&good))).await.0,409);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_missing").fetch_one(&pool).await.unwrap(),1);

        sqlx::query("DROP TRIGGER reject_recovery_release ON recovery_admission").execute(&pool).await.unwrap();
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(confirmation(&good))).await.0,204);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_missing").fetch_one(&pool).await.unwrap(),0);

        assert_eq!(observations::get(&pool,id).await.unwrap().unwrap().state,"complete");
        let evidence:serde_json::Value=sqlx::query_scalar("SELECT evidence FROM recovery_admission_audit WHERE action='admitted'").fetch_one(&pool).await.unwrap();
        assert_eq!(evidence["reset_library_missing"],1);assert!(evidence.get("reset_legacy_missing").is_none());
        recovery::verify_restore(&pool).await.unwrap();
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_root_replacement_requires_new_evidence_and_keeps_all_files() {
    use std::os::unix::fs::{MetadataExt, symlink};
    event_cases::with_event_database(|pool| async move {
        let (fx, _, task) = checked_task(&pool).await;
        let root = std::path::PathBuf::from(format!("{}/library", fx.root()));
        std::fs::write(root.join("original-note.txt"), b"retain original note").unwrap();
        let fx = held_restart(&pool, fx).await;
        let before = review(&fx.app).await;
        assert_eq!(before["ready"], true, "{before}");
        let path = root.to_str().unwrap();
        let previous = sync_tasks::root_identity(&pool, task, path).await.unwrap().unwrap();
        let original_inode = std::fs::metadata(&root).unwrap().ino();
        let retained = std::path::PathBuf::from(format!("{}/retained-root", fx.root()));
        std::fs::rename(&root, &retained).unwrap();
        symlink(&retained, &root).unwrap();
        let denied = review(&fx.app).await;
        assert_eq!(denied["ready"], false);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&before))
            )
            .await
            .0,
            409
        );
        assert!(!recovery::allowed(&pool).await.unwrap());
        std::fs::rename(&root, format!("{}/retained-link", fx.root())).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("foreign-note.txt"), b"retain replacement note").unwrap();
        assert_ne!(std::fs::metadata(&root).unwrap().ino(), original_inode);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&before))
            )
            .await
            .0,
            409
        );
        assert!(!recovery::allowed(&pool).await.unwrap());
        assert_eq!(sync_tasks::root_identity(&pool, task, path).await.unwrap(), Some(previous));
        assert!(fx.app.engine.open_task_root(task,path).await.is_err());
        let fresh = review(&fx.app).await;
        assert_eq!(fresh["root_changes"][0]["local_root"],path);
        assert_eq!(fresh["ready"], true, "{fresh}");
        assert_ne!(fresh["evidence_hash"], before["evidence_hash"]);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&fresh))
            )
            .await
            .0,
            204
        );
        assert!(recovery::allowed(&pool).await.unwrap());
        let current = std::fs::metadata(&root).unwrap();
        assert_eq!(sync_tasks::root_identity(&pool,task,path).await.unwrap(),Some((current.dev(),current.ino())));
        assert_eq!(fx.app.engine.probe_output(task,path).await.unwrap(), vane_library_adapter::fsops::OutputProbe::Passed);
        assert_eq!(
            std::fs::read(retained.join("original-note.txt")).unwrap(),
            b"retain original note"
        );
        assert_eq!(
            std::fs::read(root.join("foreign-note.txt")).unwrap(),
            b"retain replacement note"
        );
        assert_eq!(std::fs::metadata(&retained).unwrap().ino(), original_inode);
        println!("root identity API: symlink, old evidence, fresh root, explicit admission and retained files passed");
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn legacy_local_root_requires_review_and_explicit_admission() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _, task) = checked_task(&pool).await;
        let path = format!("{}/library", fx.root());
        for (dev, ino) in [
            (Some("1"), None),
            (None, Some("2")),
            (Some("00"), Some("3")),
            (Some("1"), Some("18446744073709551616")),
        ] {
            assert!(
                sqlx::query(
                    "UPDATE sync_tasks SET local_root_dev=$1,local_root_ino=$2 WHERE id=$3"
                )
                .bind(dev)
                .bind(ino)
                .bind(task.as_uuid())
                .execute(&pool)
                .await
                .is_err()
            );
        }
        sqlx::query("UPDATE sync_tasks SET local_root_dev=NULL,local_root_ino=NULL WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let fx = held_restart(&pool, fx).await;
        let fresh = review(&fx.app).await;
        assert_eq!(fresh["ready"], true, "{fresh}");
        assert!(fresh["root_changes"][0]["previous"].is_null());
        assert!(fx.app.engine.open_task_root(task, &path).await.is_err());
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&fresh))
            )
            .await
            .0,
            204
        );
        assert!(fx.app.engine.open_task_root(task, &path).await.is_ok());
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_cannot_rebind_an_output_to_another_owners_directory() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        let parent = format!("{}/output", fx.root());
        let path = format!("{parent}/library");
        let (output, _) = create_task_with_options(
            &fx.app,
            account,
            path.clone(),
            json!({"source_task_id":task.as_uuid()}),
        )
        .await;
        let previous = sync_tasks::root_identity(&pool, output, &path)
            .await
            .unwrap();
        let fx = held_restart(&pool, fx).await;
        std::fs::rename(&parent, format!("{}/retained", fx.root())).unwrap();
        std::os::unix::fs::symlink(fx.root(), &parent).unwrap();
        let denied = review(&fx.app).await;
        assert_eq!(denied["ready"], false, "{denied}");
        assert!(
            denied["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| issue["code"] == "duplicate_local_root")
        );
        assert!(denied["evidence_hash"].is_null());
        assert_eq!(
            sync_tasks::root_identity(&pool, output, &path)
                .await
                .unwrap(),
            previous
        );
        assert!(!recovery::allowed(&pool).await.unwrap());
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}
