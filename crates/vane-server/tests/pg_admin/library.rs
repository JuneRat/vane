use super::*;
use uuid::Uuid;
use vane_db::repos::library_requests::{self as repo, PgStore};
use vane_library::{State, Store};
use vane_server::library::{dispatch_for_test, suspend_for_test};

async fn request(
    app: &Arc<vane_server::App>,
    method: &str,
    uri: &str,
    token: &str,
    key: Option<&str>,
    body: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    use tower::ServiceExt;
    let mut builder = http::Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    if let Some(key) = key {
        builder = builder.header("Idempotency-Key", key);
    }
    let response = vane_server::admin::router(app.clone())
        .oneshot(
            builder
                .body(axum::body::Body::from(
                    body.map_or(String::new(), |v| v.to_string()),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}
fn directory(id: &'static str, name: &str) -> SimpleEntry {
    SimpleEntry {
        id,
        name: name.into(),
        is_dir: true,
        size: 0,
        pc: None,
        sha1: None,
    }
}
fn tree(fx: &Fixture) {
    set_listing(
        &fx.storage,
        vec![directory("10", "Movie"), directory("20", "Other")],
    );
    fx.storage.dirs.lock().unwrap().insert(
        "10".into(),
        vec![sfile("101", "Movie.mkv", 700 * 1024 * 1024, "pcr1")],
    );
    fx.storage.dirs.lock().unwrap().insert("20".into(), vec![]);
    *fx.storage.ancestors.lock().unwrap() = Some(vec![
        (
            "10".into(),
            vec![("0".into(), String::new()), ("10".into(), "Movie".into())],
        ),
        (
            "20".into(),
            vec![("0".into(), String::new()), ("20".into(), "Other".into())],
        ),
    ]);
}
async fn setup(pool: &PgPool) -> (Fixture, TaskId, String, Uuid) {
    let fx = fixture(pool).await;
    suspend_for_test(&fx.app).await;
    fx.app
        .webhook_limiter
        .configure(1000, Duration::from_secs(1));
    let account = create_account(&fx.app, "library-r1").await;
    let (task, _) = create_task(&fx.app, account, format!("{}/library", fx.root()), None).await;
    tree(&fx);
    let (status, body) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/sync-tasks/{task}/webhook-clients"),
        Some(TOKEN),
        Some(serde_json::json!({"name":"automation"})),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let token = body["token"].as_str().unwrap().to_owned();
    let client = body["id"].as_str().unwrap().parse().unwrap();
    (fx, task, token, client)
}
async fn submit(fx: &Fixture, token: &str, key: &str, path: &str) -> Uuid {
    let (status, body) = request(
        &fx.app,
        "POST",
        "/api/v1/library/requests",
        token,
        Some(key),
        Some(serde_json::json!({"path":path})),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    body["request_id"].as_str().unwrap().parse().unwrap()
}
async fn wait_state(app: &Arc<vane_server::App>, id: Uuid, expected: State) {
    assert!(
        until(
            || async {
                dispatch_for_test(app, id).await.unwrap();
                PgStore(app.pool.clone())
                    .get(id)
                    .await
                    .unwrap()
                    .unwrap()
                    .state()
                    == expected
            },
            Duration::from_secs(15)
        )
        .await,
        "expected {expected:?}: {:?}",
        PgStore(app.pool.clone()).get(id).await
    );
}

#[tokio::test]
#[ignore]
async fn library_request_is_durable_idempotent_scoped_and_materializes_once() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        let (left, right) = tokio::join!(
            submit(&fx, &token, "event-1", "Movie"),
            submit(&fx, &token, "event-1", "Movie")
        );
        assert_eq!(left, right);
        assert_eq!(submit(&fx, &token, "event-1", "/Movie/").await, left);
        let conflict = request(
            &fx.app,
            "POST",
            "/api/v1/library/requests",
            &token,
            Some("event-1"),
            Some(serde_json::json!({"path":"Other"})),
        )
        .await;
        assert_eq!(conflict.0, 409, "{conflict:?}");
        assert_eq!(
            request(
                &fx.app,
                "POST",
                "/api/v1/library/requests",
                TOKEN,
                Some("wrong"),
                Some(serde_json::json!({"path":"Movie"}))
            )
            .await
            .0,
            401
        );
        let (status, other) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/sync-tasks/{task}/webhook-clients"),
            Some(TOKEN),
            Some(serde_json::json!({"name":"second"})),
        )
        .await;
        assert_eq!(status, 201);
        let uri = format!("/api/v1/library/requests/{left}");
        assert_eq!(
            request(
                &fx.app,
                "GET",
                &uri,
                other["token"].as_str().unwrap(),
                None,
                None
            )
            .await
            .0,
            404
        );
        assert_eq!(
            request(
                &fx.app,
                "POST",
                &format!("{uri}/cancel"),
                other["token"].as_str().unwrap(),
                None,
                None
            )
            .await
            .0,
            404
        );
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0, "acceptance never requires a live executor");
        wait_state(&fx.app, left, State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_runs WHERE task_id=$1")
            .bind(task.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
        let (_, view) = request(&fx.app, "GET", &uri, &token, None, None).await;
        assert_eq!(view["state"], "succeeded");
        assert_eq!(repo::verify_restore(&pool).await.unwrap(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_busy_paused_and_cancelled_requests_keep_their_own_targets() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        let old = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        sync_runs::set_status(&pool, old.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        let id = submit(&fx, &token, "new-target", "Movie").await;
        dispatch_for_test(&fx.app, id).await.unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Waiting
        );
        assert!(
            sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(id))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            sync_runs::get(&pool, old.id)
                .await
                .unwrap()
                .unwrap()
                .status()
                .unwrap(),
            SyncRunStatus::PausedCooldown
        );
        let uri = format!("/api/v1/library/requests/{id}/cancel");
        assert_eq!(
            request(&fx.app, "POST", &uri, &token, None, None).await.0,
            202
        );
        wait_state(&fx.app, id, State::Cancelled).await;
        assert_eq!(
            sync_runs::get(&pool, old.id)
                .await
                .unwrap()
                .unwrap()
                .status()
                .unwrap(),
            SyncRunStatus::PausedCooldown
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_identity_policy_and_revocation_fail_closed() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, client) = setup(&pool).await;
        let moved = submit(&fx, &token, "moved", "Movie").await;
        fx.storage.ancestors.lock().unwrap().as_mut().unwrap()[0].1[1].1 = "Moved".into();
        dispatch_for_test(&fx.app, moved).await.unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .get(moved)
                .await
                .unwrap()
                .unwrap()
                .issue(),
            Some(vane_library::Issue::TargetChanged)
        );
        assert_eq!(
            submit(&fx, &token, "moved", "Movie").await,
            moved,
            "retry must not locate the replacement"
        );
        tree(&fx);
        let changed = submit(&fx, &token, "config", "Movie").await;
        sqlx::query("UPDATE sync_tasks SET fsync_files=NOT fsync_files WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        dispatch_for_test(&fx.app, changed).await.unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .get(changed)
                .await
                .unwrap()
                .unwrap()
                .issue(),
            Some(vane_library::Issue::BindingChanged)
        );
        let revoked = submit(&fx, &token, "revoked", "Movie").await;
        assert!(repo::revoke(&pool, client).await.unwrap());
        wait_state(&fx.app, revoked, State::Cancelled).await;
        assert_eq!(
            request(
                &fx.app,
                "GET",
                &format!("/api/v1/library/requests/{revoked}"),
                &token,
                None,
                None
            )
            .await
            .0,
            401
        );
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_restart_recovers_before_and_after_run_allocation() {
    for allocate in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, task, token, _) = setup(&pool).await;
            let id = submit(&fx, &token, "restart", "Movie").await;
            if allocate {
                let reserved = fx
                    .app
                    .engine
                    .try_reserve_path_request(
                        task,
                        vane_core::ids::SyncRunId::from_uuid(id),
                        "Movie",
                        &vane_core::ids::FileId::new("10").unwrap(),
                    )
                    .await
                    .unwrap();
                drop(reserved); // exact crash window: run exists, request association absent
            }
            let Fixture {
                app: old,
                storage,
                env,
                _dir: dir,
                ..
            } = fx;
            let open115 = old.open115.clone();
            old.shutdown(Duration::from_secs(1)).await;
            drop(old);
            let restarted = bootstrap_app_with_services(env, open115, storage, None, None).await;
            wait_state(&restarted, id, State::Succeeded).await;
            let row = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
            assert_eq!(row.target().directory_id, "10");
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_runs WHERE task_id=$1")
                .bind(task.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(count, 1);
            assert!(dir.path().join("library/Movie/Movie.strm").exists());
            restarted.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn library_running_cancellation_and_revocation_stop_the_owned_run() {
    for revoke in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, _, token, client) = setup(&pool).await;
            let id = submit(&fx, &token, "running", "Movie").await;
            *fx.storage
                .listing
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .delay
                .lock()
                .unwrap() = Duration::from_millis(300);
            dispatch_for_test(&fx.app, id).await.unwrap();
            assert!(fx.app.runs.active() > 0);
            if revoke {
                repo::revoke(&pool, client).await.unwrap();
            } else {
                let uri = format!("/api/v1/library/requests/{id}/cancel");
                assert_eq!(
                    request(&fx.app, "POST", &uri, &token, None, None).await.0,
                    202
                );
            }
            wait_state(&fx.app, id, State::Cancelled).await;
            assert_eq!(
                sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(id))
                    .await
                    .unwrap()
                    .unwrap()
                    .status()
                    .unwrap(),
                SyncRunStatus::Cancelled
            );
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn library_incomplete_or_foreign_files_never_claim_success_or_delete() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _, token, _) = setup(&pool).await;
        let foreign = std::path::PathBuf::from(fx.root()).join("library/Movie/Movie.strm");
        std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        std::fs::write(&foreign, "user-owned file").unwrap();
        let conflict = submit(&fx, &token, "foreign", "Movie").await;
        wait_state(&fx.app, conflict, State::NeedsReview).await;
        assert_eq!(std::fs::read_to_string(foreign).unwrap(), "user-owned file");
        assert_eq!(
            PgStore(pool.clone())
                .get(conflict)
                .await
                .unwrap()
                .unwrap()
                .issue(),
            Some(vane_library::Issue::Incomplete)
        );

        let mut policy = (*fx.app.engine.policy()).clone();
        policy.config.path_trigger_max_dirs = 1;
        fx.app.engine.set_policy(policy);
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .insert("20".into(), vec![directory("30", "Nested")]);
        let truncated = submit(&fx, &token, "bounded", "Other").await;
        wait_state(&fx.app, truncated, State::NeedsReview).await;
        let run = sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(truncated))
            .await
            .unwrap()
            .unwrap();
        let stats: vane_sync::RunStats = serde_json::from_value(run.stats).unwrap();
        assert!(stats.truncated_dirs > 0);
        assert_eq!(
            (stats.missing_advanced, stats.deleted, stats.frozen),
            (0, 0, 0)
        );
        assert_eq!(repo::verify_restore(&pool).await.unwrap(), 2);
        sqlx::query("INSERT INTO library_requests(id,caller_id,task_id,idempotency_key,target) SELECT $1,caller_id,task_id,'invalid-nil-id',target FROM library_requests WHERE id=$2")
            .bind(Uuid::nil()).bind(truncated).execute(&pool).await.unwrap();
        assert!(repo::verify_restore(&pool).await.is_err(), "nil request identities must not be skipped by pagination");
        sqlx::query("DELETE FROM library_requests WHERE id=$1").bind(Uuid::nil()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE sync_runs SET scope_path='wrong-target' WHERE id=$1")
            .bind(truncated)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            repo::verify_restore(&pool).await.is_err(),
            "restore rejects a run for another target"
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_capacity_rejects_new_work_but_preserves_idempotent_results() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _, token, _) = setup(&pool).await;
        let id = submit(&fx, &token, "original", "Movie").await;
        sqlx::query(
            "INSERT INTO library_requests(id,caller_id,task_id,idempotency_key,target)
            SELECT gen_random_uuid(),q.caller_id,q.task_id,'capacity-'||n,q.target
            FROM library_requests q CROSS JOIN generate_series(1,999) AS n WHERE q.id=$1",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        let response = request(
            &fx.app,
            "POST",
            "/api/v1/library/requests",
            &token,
            Some("excess"),
            Some(serde_json::json!({"path":"Other"})),
        )
        .await;
        assert_eq!(response.0, 429, "{response:?}");
        assert_eq!(submit(&fx, &token, "original", "Movie").await, id);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM library_requests")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1000);
        let (binding, _) = repo::binding(
            &pool,
            PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .target()
                .binding
                .task_id,
            "a".repeat(64),
        )
        .await
        .unwrap();
        let mut target = PgStore(pool.clone())
            .get(id)
            .await
            .unwrap()
            .unwrap()
            .target()
            .clone();
        target.binding = binding;
        sqlx::query("UPDATE sync_tasks SET fsync_files=NOT fsync_files WHERE id=$1")
            .bind(target.binding.task_id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(
            PgStore(pool.clone())
                .accept(
                    PgStore(pool.clone())
                        .get(id)
                        .await
                        .unwrap()
                        .unwrap()
                        .caller_id()
                        .unwrap(),
                    "stale-binding",
                    &target
                )
                .await,
            Err(vane_library::Error::Changed)
        ));
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
