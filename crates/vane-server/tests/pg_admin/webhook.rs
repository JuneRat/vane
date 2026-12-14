use super::*;
use vane_db::repos::media_files;

// Keep the one-second schedule internally consistent while making it due.
async fn make_due(pool: &PgPool, task: TaskId) {
    let due = now().unix_timestamp();
    let result = sqlx::query("UPDATE library_cron_cursors SET advanced_at=$2,next_due=$3 WHERE task_id=$1 AND next_due=advanced_at+1")
        .bind(task.as_uuid())
        .bind(due - 1)
        .bind(due)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(result.rows_affected(), 1);
}

/// Wait until background runs have finished.
async fn wait_idle(app: &Arc<vane_server::App>) {
    assert!(
        until(|| async { app.runs.active() == 0 }, Duration::from_secs(20)).await,
        "runs still active after 20 seconds"
    );
}

type Auth = Option<(&'static str, String)>;

fn bearer(value: &str) -> Auth {
    Some(("authorization", format!("Bearer {value}")))
}

fn header_secret(value: &str) -> Auth {
    Some(("x-vane-webhook-secret", value.to_owned()))
}

/// A webhook call with the given secret header flavour.
async fn trigger(
    app: Arc<vane_server::App>,
    body: serde_json::Value,
    auth: Auth,
) -> (u16, serde_json::Value) {
    use tower::ServiceExt;
    let mut builder = http::Request::builder()
        .method("POST")
        .uri("/api/v1/sync/trigger-path")
        .header("content-type", "application/json");
    if let Some((name, value)) = &auth {
        builder = builder.header(*name, value);
    }
    let req = builder
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let res = vane_server::admin::router(app).oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let bytes = http_body_util::BodyExt::collect(res.into_body())
        .await
        .unwrap()
        .to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
#[ignore]
async fn run_endpoint_accepts_a_mode_and_refuses_what_it_cannot_run() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = fx.insert_account("acct").await;
        set_listing(&fx.storage, vec![]);
        *fx.storage.flat.lock().unwrap() = vec![];
        let (t, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;

        // Management scans allow FULL and INCREMENTAL. Scoped webhook requests
        // use the library API and cannot borrow the management identity.
        for (mode, why) in [
            ("PATH_TRIGGER", "task-scoped credentials"),
            ("bogus", "must be FULL or INCREMENTAL"),
        ] {
            let (status, err) = admin_call(
                Arc::clone(app),
                "POST",
                &format!("/api/v1/sync-tasks/{id}/run"),
                Some(TOKEN),
                Some(serde_json::json!({ "mode": mode })),
            )
            .await;
            assert_eq!(status, 400, "{mode}: {err}");
            assert!(
                err["error"]["message"].as_str().unwrap().contains(why),
                "{err}"
            );
        }
        assert!(
            sync_runs::list_for_task(&pool, t, 10)
                .await
                .unwrap()
                .is_empty(),
            "refused requests open no run"
        );

        // The receipt records the requested mode; no implicit FULL scan occurs.
        let (status, body) = admin_call(
            Arc::clone(app),
            "POST",
            &format!("/api/v1/sync-tasks/{id}/run"),
            Some(TOKEN),
            Some(serde_json::json!({ "mode": "INCREMENTAL" })),
        )
        .await;
        assert_eq!(status, 202, "{body}");
        assert_eq!(body["manual"]["mode"], "INCREMENTAL");
        wait_runs(&pool, t, 1).await;
        wait_idle(app).await;
        let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
        assert_eq!(runs[0].mode, "INCREMENTAL", "no implicit full scan");
        assert!(
            sync_tasks::get_row(&pool, t)
                .await
                .unwrap()
                .unwrap()
                .incremental_watermark
                .is_some()
        );

        // From now on it is a real incremental run.
        let (status, body) = admin_call(
            Arc::clone(app),
            "POST",
            &format!("/api/v1/sync-tasks/{id}/run"),
            Some(TOKEN),
            Some(serde_json::json!({ "mode": "INCREMENTAL" })),
        )
        .await;
        assert_eq!(status, 202, "{body}");
        wait_runs(&pool, t, 2).await;
        wait_idle(app).await;
        let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
        assert_eq!(runs[0].mode, "INCREMENTAL");
        assert_eq!(fx.storage.flat_calls.lock().unwrap().len(), 2);

        // Full reconciliation explicitly selects the task root.
        let (status, body) = admin_call(
            Arc::clone(app),
            "POST",
            &format!("/api/v1/sync-tasks/{id}/run"),
            Some(TOKEN),
            Some(serde_json::json!({"mode":"FULL","directory":"/"})),
        )
        .await;
        assert_eq!(status, 202, "{body}");
        assert_eq!(body["manual"]["mode"], "FULL");
        wait_runs(&pool, t, 3).await;
        wait_idle(app).await;
        let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
        assert_eq!(runs[0].mode, "FULL");
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn removed_shared_secret_route_never_starts_or_resumes_work() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = fx.insert_account("acct").await;
        std::fs::create_dir_all(format!("{}/lib/Movies", fx.root())).unwrap();
        let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        let old = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        sync_runs::set_status(&pool, old.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        for auth in [
            None,
            bearer(TOKEN),
            bearer("removed-fixture"),
            header_secret("removed-fixture"),
        ] {
            let (status, value) = trigger(
                app.clone(),
                serde_json::json!({"task_id":id,"path":"Movies","force":true}),
                auth,
            )
            .await;
            assert_eq!(status, 404);
            assert!(value.is_null());
        }
        let rows = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, old.id.as_uuid());
        assert_eq!(rows[0].status, "PAUSED_COOLDOWN");
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        assert!(fx.storage.flat_calls.lock().unwrap().is_empty());
        app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn scheduler_admits_incremental_cron_hot_reloads_and_leaves_unrelated_paused_runs() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = fx.insert_account("acct").await;
        set_listing(&fx.storage, vec![]);
        // A baseline so the watermark exists, then a new arrival for the flat
        // listing to find.
        let (t, id) = create_task_with_options(
            app,
            account,
            format!("{}/lib", fx.root()),
            serde_json::json!({
                "incremental_cron_expr": "*/30 * * * *",
                "cron_expr": null
            }),
        )
        .await;
        let scheduler = Scheduler::new(Arc::clone(app), SchedulerConfig::default());
        scheduler.tick().await;
        let cursor: (uuid::Uuid, Option<i64>) =
            sqlx::query_as("SELECT generation,next_due FROM library_cron_cursors WHERE task_id=$1")
                .bind(t.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(cursor.1.is_some());
        assert!(
            sync_runs::list_for_task(&pool, t, 5)
                .await
                .unwrap()
                .is_empty()
        );
        sync_tasks::update_incremental_watermark(
            &pool,
            t,
            time::OffsetDateTime::now_utc() - time::Duration::hours(1),
        )
        .await
        .unwrap();
        *fx.storage.flat.lock().unwrap() = vec![fvideo("701", "0", "Movie.mkv", "pc7a", 300)];

        // Hot reload: every second fires on the next tick, in INCREMENTAL mode.
        let (status, task) = admin_call(
            Arc::clone(app),
            "PATCH",
            &format!("/api/v1/sync-tasks/{id}"),
            Some(TOKEN),
            Some(serde_json::json!({ "incremental_cron_expr": "* * * * * *" })),
        )
        .await;
        assert_eq!(status, 200, "{task}");
        assert_eq!(task["incremental_cron_expr"], "* * * * * *");
        assert_eq!(
            task["cron_expr"],
            serde_json::Value::Null,
            "full schedule is disabled"
        );
        scheduler.tick().await; // registers the new expression, waits for its slot
        assert!(
            sync_runs::list_for_task(&pool, t, 5)
                .await
                .unwrap()
                .is_empty()
        );
        make_due(&pool, t).await;
        scheduler.tick().await;
        assert!(
            until(
                || async {
                    !sync_runs::list_for_task(&pool, t, 5)
                        .await
                        .unwrap()
                        .is_empty()
                },
                Duration::from_secs(5)
            )
            .await,
            "the incremental schedule fired without a restart"
        );
        wait_runs(&pool, t, 1).await;
        let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
        assert_eq!(runs[0].mode, "INCREMENTAL", "the right kind of run");
        assert_eq!(runs[0].stats["created"], 1);
        assert!(
            media_files::get_by_file_id(&pool, t, "701")
                .await
                .unwrap()
                .is_some(),
            "the arrival was ingested"
        );
        assert!(
            runs.iter().all(|r| r.mode != "FULL"),
            "full scheduling stays disabled"
        );
        wait_idle(app).await;

        // Clearing the schedule stops new admission and retains the audit cursor.
        let (status, task) = admin_call(
            Arc::clone(app),
            "PATCH",
            &format!("/api/v1/sync-tasks/{id}"),
            Some(TOKEN),
            Some(serde_json::json!({ "incremental_cron_expr": null })),
        )
        .await;
        assert_eq!(status, 200, "{task}");
        scheduler.tick().await;
        let before = sync_runs::list_for_task(&pool, t, 50).await.unwrap().len();
        make_due(&pool, t).await;
        scheduler.tick().await;
        let admitted: i64 = sqlx::query_scalar("SELECT count(*) FROM library_requests WHERE task_id=$1 AND source='cron'")
            .bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(admitted, 1, "disabled schedule admitted new work");
        assert_eq!(
            sync_runs::list_for_task(&pool, t, 50).await.unwrap().len(),
            before
        );

        // An old paused run is preserved; the new durable request waits behind it.
        let (status, _) = admin_call(
            Arc::clone(app),
            "PATCH",
            &format!("/api/v1/sync-tasks/{id}"),
            Some(TOKEN),
            Some(serde_json::json!({ "incremental_cron_expr": "* * * * * *" })),
        )
        .await;
        assert_eq!(status, 200);
        let run = sync_runs::start(&pool, t, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        sync_runs::commit_page(&pool, run.id, &[], &serde_json::json!({ "next_offset": 0 }))
            .await
            .unwrap();
        sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        scheduler.tick().await;
        make_due(&pool, t).await;
        Scheduler::new(app.clone(), SchedulerConfig::default())
            .tick()
            .await;
        assert!(until(|| async {
            sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM library_requests WHERE task_id=$1 AND source='cron' AND issue='busy')")
                .bind(t.as_uuid()).fetch_one(&pool).await.unwrap()
        },Duration::from_secs(5)).await);
        wait_idle(app).await;
        let runs = sync_runs::list_for_task(&pool, t, 50).await.unwrap();
        assert_eq!(
            runs.len(),
            before + 1,
            "legacy run preserved, request waits: {runs:?}"
        );
        assert_eq!(runs[0].id, run.id.as_uuid());
        assert_eq!(runs[0].status, "PAUSED_COOLDOWN");

        // A full cron is refused even if incremental work is configured.
        let (status, _) = admin_call(
            app.clone(),
            "PATCH",
            &format!("/api/v1/sync-tasks/{id}"),
            Some(TOKEN),
            Some(serde_json::json!({"cron_expr":"* * * * * *"})),
        )
        .await;
        assert_eq!(status, 400);
        let (status, _) = admin_call(
            Arc::clone(app),
            "PATCH",
            &format!("/api/v1/sync-tasks/{id}"),
            Some(TOKEN),
            Some(serde_json::json!({"cron_expr":null, "incremental_cron_expr":null})),
        )
        .await;
        assert_eq!(status, 200);
    })
    .await;
}
