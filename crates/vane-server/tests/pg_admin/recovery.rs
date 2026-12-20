//! Maintenance / recovery pause switch against isolated PostgreSQL and offline providers.
use super::*;
use serde_json::json;
use uuid::Uuid;
use vane_db::repos::{library_requests as requests, recovery};
use vane_library::{State, Store};

async fn held_restart(pool: &PgPool, fx: Fixture) -> Fixture {
    assert!(
        recovery::prepare(pool).await.is_err(),
        "running core owns its maintenance lease"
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
    let status = prepare_after_stop(pool).await;
    assert!(status.held);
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

pub(super) async fn prepare_after_stop(pool: &PgPool) -> recovery::Status {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match recovery::prepare(pool).await {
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
    (fx, account, task)
}

#[tokio::test]
#[ignore]
async fn recovery_pause_survives_restart_gates_workers_and_resumes_cleanly() {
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
            "startup must preserve old run while held"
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
        assert_eq!(fx.storage.refresh_calls(), 0);

        // Explicit acknowledgement required to admit.
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(json!({"acknowledge_current_state": false}))
            )
            .await
            .0,
            400
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(json!({"acknowledge_current_state": true}))
            )
            .await
            .0,
            204
        );
        assert!(recovery::allowed(&pool).await.unwrap());

        // Online pause switch works without stopping core.
        let (code, paused) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/recovery/pause",
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200, "{paused}");
        assert_eq!(paused["recovery"]["held"], true);
        assert!(!recovery::allowed(&pool).await.unwrap());

        // Administrators can mint an admin API key while paused (e.g. for CLI recovery admit)
        // and revoke it cleanly without leaving maintenance mode.
        let (code, issued) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/api-keys",
            Some(TOKEN),
            Some(json!({"name":"recovery-cli","scopes":["admin"]})),
        )
        .await;
        assert_eq!(code, 201, "{issued}");
        let cli_key = issued["token"].as_str().unwrap().to_owned();
        let cli_key_id = issued["id"].as_str().unwrap().to_owned();

        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(&cli_key),
                Some(json!({"acknowledge_current_state": true}))
            )
            .await
            .0,
            204
        );
        assert!(recovery::allowed(&pool).await.unwrap());
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "DELETE",
                &format!("/api/v1/api-keys/{cli_key_id}"),
                Some(TOKEN),
                None,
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
async fn recovery_admit_rebinds_replaced_local_root_and_rejects_symlinks_or_duplicates() {
    use std::os::unix::fs::{MetadataExt, symlink};
    event_cases::with_event_database(|pool| async move {
        let (fx, _, task) = checked_task(&pool).await;
        let root = std::path::PathBuf::from(format!("{}/library", fx.root()));
        std::fs::write(root.join("original-note.txt"), b"retain original note").unwrap();
        let fx = held_restart(&pool, fx).await;
        let path = root.to_str().unwrap();
        let original_inode = std::fs::metadata(&root).unwrap().ino();
        let retained = std::path::PathBuf::from(format!("{}/retained-root", fx.root()));
        std::fs::rename(&root, &retained).unwrap();
        symlink(&retained, &root).unwrap();

        // Symlinked local root is refused on admit.
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(json!({"acknowledge_current_state": true}))
            )
            .await
            .0,
            409
        );
        assert!(!recovery::allowed(&pool).await.unwrap());

        // Real directory replacement is re-bound atomically on admit.
        std::fs::rename(&root, format!("{}/retained-link", fx.root())).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("foreign-note.txt"), b"retain replacement note").unwrap();
        assert_ne!(std::fs::metadata(&root).unwrap().ino(), original_inode);
        assert!(fx.app.engine.open_task_root(task, path).await.is_err());

        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(json!({"acknowledge_current_state": true}))
            )
            .await
            .0,
            204
        );
        assert!(recovery::allowed(&pool).await.unwrap());
        let current = std::fs::metadata(&root).unwrap();
        assert_eq!(
            sync_tasks::root_identity(&pool, task, path).await.unwrap(),
            Some((current.dev(), current.ino()))
        );
        assert!(fx.app.engine.open_task_root(task, path).await.is_ok());
        assert_eq!(
            std::fs::read(retained.join("original-note.txt")).unwrap(),
            b"retain original note"
        );
        assert_eq!(
            std::fs::read(root.join("foreign-note.txt")).unwrap(),
            b"retain replacement note"
        );
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_admit_clears_absence_grace_while_preserving_observation_history() {
    use vane_db::repos::library_observations as observations;
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        let (binding, _) = requests::binding(
            &pool,
            task.as_uuid(),
            vane_server::library::revision_for_test(&fx.app),
        )
        .await
        .unwrap();
        let generation = binding.generation;
        observations::seed(&pool, &binding).await.unwrap();
        let id = observations::enqueue(
            &pool,
            vane_library::Target {
                binding,
                relative_path: String::new(),
                directory_id: "0".into(),
            },
            vane_library::Origin::Scheduled,
        )
        .await
        .unwrap()
        .unwrap();
        let request = requests::PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        let run = sync_runs::start_directory_request(&pool, &request)
            .await
            .unwrap();
        observations::begin(&pool, id).await.unwrap();
        let progress = vane_library::observation::Progress::fresh()
            .page(Some(0), 0, None)
            .unwrap();
        assert!(
            observations::commit_page(&pool, &request, 0, progress, &[], &[], &[], run.run_seq)
                .await
                .unwrap()
        );
        observations::complete(&pool, id).await.unwrap();
        let original_completed = observations::get(&pool, id)
            .await
            .unwrap()
            .unwrap()
            .completed_at
            .unwrap();
        let cleanup = vane_library::cleanup::Snapshot::new(
            request.target().binding.clone(),
            request.scope(),
            request.target().relative_path.clone(),
        )
        .unwrap();
        vane_db::repos::library_cleanup::begin(&pool, id, &cleanup)
            .await
            .unwrap();
        vane_db::repos::library_cleanup::complete(
            &pool,
            id,
            &request.target().directory_id,
            original_completed,
        )
        .await
        .unwrap();
        requests::bind_run(&pool, &request).await.unwrap();
        sync_runs::finish(&pool, run.id, SyncRunStatus::Completed, None, &json!({}), None)
            .await
            .unwrap();
        requests::update(&pool, id, State::Succeeded, None)
            .await
            .unwrap();
        let file: Uuid = sqlx::query_scalar(
            "INSERT INTO media_files(task_id,account_id,driver_kind,file_id,file_category,remote_rel_path,size_bytes,status) VALUES($1,$2,'OPEN115','100','VIDEO','Movie.mkv',1,'ACTIVE') RETURNING id",
        )
        .bind(task.as_uuid())
        .bind(account.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO library_missing(media_file_id,binding_generation,first_missing_at,last_observation_id,observations) VALUES($1,$2,now()-interval '3 days',$3,2)",
        )
        .bind(file)
        .bind(generation)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();

        let fx = held_restart(&pool, fx).await;
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(json!({"acknowledge_current_state": true}))
            )
            .await
            .0,
            204
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            observations::get(&pool, id).await.unwrap().unwrap().state,
            "complete"
        );
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}
