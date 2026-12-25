use super::*;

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
async fn scheduler_ignores_legacy_cron_and_does_not_seed_empty_tasks() {
    with_database(|pool| async move {
        let fx=fixture(&pool).await;
        let app=&fx.app;
        let account=fx.insert_account("acct").await;
        let (task,id)=create_task_with_options(app,account,format!("{}/lib",fx.root()),serde_json::json!({})).await;
        let (status,_)=admin_call(app.clone(),"PATCH",&format!("/api/v1/sync-tasks/{id}"),Some(TOKEN),Some(serde_json::json!({"incremental_cron_expr":"* * * * * *"}))).await;
        assert_eq!(status,400);
        sqlx::query("UPDATE sync_tasks SET incremental_cron_expr='* * * * * *' WHERE id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        let scheduler=Scheduler::new(app.clone(),SchedulerConfig::default());
        scheduler.tick().await;
        scheduler.tick().await;
        assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM library_requests WHERE task_id=$1) OR EXISTS(SELECT FROM library_cron_cursors WHERE task_id=$1) OR EXISTS(SELECT FROM library_coverage WHERE task_id=$1)").bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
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
