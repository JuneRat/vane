use super::*;
use serde_json::json;
use vane_library::enums::{SyncRunMode, SyncRunStatus};

#[tokio::test]
#[ignore]
async fn account_quota_revision_patch_retains_policy_when_old_callers_resume() {
    use vane_server::{AccountDirectory, PgAccountDirectory};
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let id = fx.insert_account("quota-revision").await;
        let directory = PgAccountDirectory::new(pool.clone());
        let old_info = directory.info(id).await.unwrap();
        let path = format!("/api/v1/accounts/{id}");
        let patch = |body| admin_call(fx.app.clone(), "PATCH", &path, Some(TOKEN), Some(body));
        let update = json!({"list_qps":0.5,"qpm":17,"p0_reserve_ratio":0.5});
        let (code, response) = patch(update.clone()).await;
        assert_eq!(code, 200, "{response}");
        let committed = directory.info(id).await.unwrap();
        let stored = accounts::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(response["limits"], stored.quota_config);
        assert_eq!(stored.quota_config.as_object().unwrap().len(), 8);
        assert_eq!(stored.quota_config["qpm"], 17);
        assert_eq!(stored.quota_config["p0_reserve_ratio"], 0.5);
        assert_eq!(committed.limits().list_qps(), 0.5);
        assert_eq!(
            committed.limits().downurl_qps(),
            old_info.limits().downurl_qps()
        );
        assert!(committed.quota_revision() > old_info.quota_revision());
        assert_eq!(fx.app.governor.limits(id), Some(committed.limits()));
        fx.app
            .governor
            .configure_versioned(id, old_info.quota_revision(), old_info.limits());
        assert_eq!(fx.app.governor.limits(id), Some(committed.limits()));

        for (body, expected) in [
            (update, 200),
            (json!({"list_qps":0}), 400),
            (json!({"p0_reserve_ratio":0.1}), 400),
            (json!({"limits":{"qpm":60}}), 400),
        ] {
            let (code, response) = patch(body).await;
            assert_eq!(code, expected, "{response}");
            if code == 400 {
                assert_eq!(response["error"]["code"], "bad_request");
            }
            let after = accounts::get(&pool, id).await.unwrap().unwrap();
            assert_eq!(after.quota_revision, stored.quota_revision);
            assert_eq!(after.quota_config, stored.quota_config);
            assert_eq!(fx.app.governor.limits(id), Some(committed.limits()));
        }

        sqlx::query("UPDATE accounts SET quota_config=$2 WHERE id=$1")
            .bind(id.as_uuid())
            .bind(json!({"list_qps":0.5,"qpm":"invalid"}))
            .execute(&pool)
            .await
            .unwrap();
        let broken = accounts::get(&pool, id).await.unwrap().unwrap();
        assert!(directory.info(id).await.is_err());
        let (code, error) = patch(json!({"name":"uncommitted","qph":300})).await;
        assert_eq!(code, 409, "{error}");
        assert_eq!(error["error"]["code"], "invalid_quota_config");
        let after = accounts::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(after.name, broken.name);
        assert_eq!(after.quota_config, broken.quota_config);
        assert_eq!(after.quota_revision, broken.quota_revision);
        assert_eq!(fx.app.governor.limits(id), Some(committed.limits()));
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn management_writes_fail_fast_while_task_is_locked_and_release_after_errors() {
    with_database(|pool| async move {
    let fx = fixture(&pool).await;
    let account = fx.insert_account("console-lock").await;
    let (_, id) = create_task(&fx.app, account, format!("{}/lock", fx.root()), None).await;
    let guard = PgAdvisoryLockGuard::acquire(&pool, LockDomain::SyncTask, id)
        .await
        .unwrap();
    for (method, path, body) in [
        (
            "PATCH",
            format!("/api/v1/sync-tasks/{id}"),
            Some(json!({"enabled":false})),
        ),
        ("DELETE", format!("/api/v1/sync-tasks/{id}"), None),
        (
            "PUT",
            format!("/api/v1/sync-tasks/{id}/prewarm"),
            Some(
                json!({"enabled":false,"cron_expr":"0 0 18 * * *","interval_secs":60,"max_items":100}),
            ),
        ),
    ] {
        let (code, error) = tokio::time::timeout(
            Duration::from_secs(1),
            admin_call(fx.app.clone(), method, &path, Some(TOKEN), body),
        )
        .await
        .unwrap();
        assert_eq!(code, 409, "{error}");
        assert_eq!(error["error"]["code"], "task_busy");
    }
    guard.unlock().await.unwrap();
    let missing = uuid::Uuid::now_v7();
    for _ in 0..3 {
        assert_eq!(admin_call(fx.app.clone(),"PUT",&format!("/api/v1/sync-tasks/{missing}/prewarm"),Some(TOKEN),Some(json!({"enabled":false,"cron_expr":"0 0 18 * * *","interval_secs":60,"max_items":100}))).await.0,404);
        let lock = PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, missing)
            .await
            .unwrap()
            .unwrap();
        lock.unlock().await.unwrap();
    }
    }).await;
}

#[tokio::test]
#[ignore]
async fn account_patch_is_atomic_and_cannot_clear_reauthorization_requirement() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let first = fx.insert_account("console-a").await;
        let second_name = "console-b";
        fx.insert_account(second_name).await;
        let path = format!("/api/v1/accounts/{first}");
        let before = accounts::get(&pool, first).await.unwrap().unwrap();
        let (code, _) = admin_call(
            fx.app.clone(),
            "PATCH",
            &path,
            Some(TOKEN),
            Some(json!({"name":second_name,"ip_scope":"CLIENT_IP","qpm":9})),
        )
        .await;
        assert_eq!(code, 409);
        let after = accounts::get(&pool, first).await.unwrap().unwrap();
        assert_eq!(before.name, after.name);
        assert_eq!(before.ip_scope, after.ip_scope);
        assert_eq!(before.quota_config, after.quota_config);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "PATCH",
                &path,
                Some(TOKEN),
                Some(json!({"status":"REAUTH_REQUIRED"}))
            )
            .await
            .0,
            400
        );
        accounts::set_status(
            &pool,
            first,
            vane_cloud::enums::AccountStatus::ReauthRequired,
        )
        .await
        .unwrap();
        for status in ["ACTIVE", "DISABLED"] {
            let (code, error) = admin_call(
                fx.app.clone(),
                "PATCH",
                &path,
                Some(TOKEN),
                Some(json!({"status":status,"qpm":9})),
            )
            .await;
            assert_eq!(code, 409);
            assert_eq!(error["error"]["code"], "reauth_required");
        }
        accounts::set_status(&pool, first, vane_cloud::enums::AccountStatus::Disabled)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE accounts SET refresh_token_expires_at=NOW()-INTERVAL '1 second' WHERE id=$1",
        )
        .bind(first.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "PATCH",
                &path,
                Some(TOKEN),
                Some(json!({"status":"ACTIVE"}))
            )
            .await
            .0,
            409
        );
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn console_snapshots_and_admitted_runs_are_queryable_without_secrets() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = create_account(&fx.app, &format!("console-read-{}", fx.tag)).await;
        let (task, id) = create_task(&fx.app, account, format!("{}/read", fx.root()), None).await;
        let (code, body) = trigger(&fx.app, id).await;
        assert_eq!(code, 202, "{body}");
        wait_runs(&pool, task, 1).await;
        let run = body["run_id"].as_str().unwrap();
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "GET",
                &format!("/api/v1/sync-runs/{run}"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            200
        );
        for path in [
            "/api/v1/overview",
            "/api/v1/accounts",
            "/api/v1/media-servers",
            "/api/v1/sync-tasks",
            "/api/v1/pending-deletes?limit=1",
            "/api/v1/task-media-servers",
        ] {
            let (code, body) = admin_call(fx.app.clone(), "GET", path, Some(TOKEN), None).await;
            assert_eq!(code, 200, "{path}: {body}");
            assert!(!body.to_string().contains("credentials_enc"));
            assert!(!body.to_string().contains("AT-NEW"));
            if path.ends_with("overview") {
                assert!(body["counts"]["tasks_total"].is_string());
                assert!(
                    body["recent_runs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|r| r.get("progress").is_none())
                );
            }
            if path.ends_with("sync-tasks") {
                let item = body
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["id"] == id.to_string())
                    .unwrap();
                assert!(item["summary"]["conflict_count"].is_string());
                assert_eq!(item["has_records"], true);
            }
        }
        for filter in ["status=CONFLICT_CREATE,CONFLICT_MOVE", "attention=true"] {
            let (code, _) = admin_call(
                fx.app.clone(),
                "GET",
                &format!("/api/v1/media-files?task_id={task}&{filter}"),
                Some(TOKEN),
                None,
            )
            .await;
            assert_eq!(code, 200);
        }
        fx.app.runs.drain(Duration::from_secs(5)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn catalog_attention_and_pending_cursors_keep_scope_and_exact_versions() {
    use vane_db::repos::{media_files, pending_deletes};
    with_database(|pool| async move {
    let fx = fixture(&pool).await;
    let app = &fx.app;
    let account = fx.insert_account("console-filters").await;
    let (task, _) = create_task(app, account, format!("{}/filters", fx.root()), None).await;
    set_listing(
        &fx.storage,
        vec![
            sfile("1", "A.mkv", 100 * 1024 * 1024, "filtera"),
            sfile("2", "B.mkv", 100 * 1024 * 1024, "filterb"),
            sfile("3", "C.mkv", 100 * 1024 * 1024, "filterc"),
        ],
    );
    app.engine
        .run_scoped_full(task, "", vane_library_adapter::RunOptions::default())
        .await
        .unwrap();
    for (id, status) in [
        ("1", vane_library::enums::FileStatus::ConflictMove),
        ("2", vane_library::enums::FileStatus::Writing),
    ] {
        let file = media_files::get_by_file_id(&pool, task, id)
            .await
            .unwrap()
            .unwrap();
        media_files::transition(
            &pool,
            file.id(),
            file.row_version(),
            &media_files::Transition {
                status,
                local_rel_path: file.local_rel_path().map(str::to_owned),
                pending_target_path: (id == "1").then(|| "moved/A.strm".to_owned()),
            },
        )
        .await
        .unwrap();
    }
    for (filter, expected) in [
        ("status=CONFLICT_CREATE,CONFLICT_MOVE", 1),
        ("attention=true", 2),
        ("status=ACTIVE&attention=true", 1),
    ] {
        let (code, body) = admin_call(
            app.clone(),
            "GET",
            &format!("/api/v1/media-files?task_id={task}&{filter}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(body["items"].as_array().unwrap().len(), expected);
        assert!(
            body["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|f| f["task_id"] == task.as_uuid().to_string())
        );
    }
    sqlx::query(
        "UPDATE media_files SET status='ACTIVE',pending_target_path=NULL,row_version=9007199254740993 WHERE task_id=$1",
    )
    .bind(task.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let rows = media_files::list_live(&pool, task).await.unwrap();
    let run = sync_runs::list_for_task(&pool, task, 1)
        .await
        .unwrap()
        .remove(0);
    let candidates = rows
        .into_iter()
        .map(|row| {
            let version = row.row_version();
            (row, version)
        })
        .collect::<Vec<_>>();
    pending_deletes::freeze_together(
        &pool,
        task,
        run.id,
        run.run_seq as u64,
        &format!("{}/filters", fx.root()),
        &candidates,
    )
    .await
    .unwrap();
    let path = format!("/api/v1/pending-deletes?task_id={task}&limit=2");
    let (code, first) = admin_call(app.clone(), "GET", &path, Some(TOKEN), None).await;
    assert_eq!(code, 200);
    let first = first.as_array().unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0]["expected_row_version"], "9007199254740994");
    let (_, second) = admin_call(
        app.clone(),
        "GET",
        &format!("{path}&after={}", first[1]["id"].as_str().unwrap()),
        Some(TOKEN),
        None,
    )
    .await;
    let second = second.as_array().unwrap();
    assert_eq!(second.len(), 1);
    assert!(first.iter().all(|item| item["id"] != second[0]["id"]));
    assert_eq!(second[0]["task_id"], task.as_uuid().to_string());
    let (_, snapshot) = admin_call(
        app.clone(),
        "GET",
        &format!("/api/v1/sync-tasks/{task}"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(snapshot["summary"]["pending_delete_count"], "3");
    }).await;
}

#[tokio::test]
#[ignore]
async fn durable_admission_recovers_without_allocating_another_run() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = create_account(&fx.app, &format!("console-recover-{}", fx.tag)).await;
        let (task, _) = create_task(&fx.app, account, format!("{}/recover", fx.root()), None).await;
        for (mode, target) in [
            (SyncRunMode::Full, Some("")),
            (SyncRunMode::Incremental, None),
        ] {
            let options = vane_library_adapter::RunOptions {
                mode,
                ..Default::default()
            };
            let admission = fx
                .app
                .engine
                .try_reserve(task, options, target)
                .await
                .unwrap();
            let id = admission.run_id().unwrap();
            let row = sync_runs::get(&pool, id).await.unwrap().unwrap();
            assert_eq!(row.status, SyncRunStatus::Running.as_str());
            assert!(row.bfs_checkpoint.is_some());
            // Simulate loss after acknowledging admission, before the worker starts.
            drop(admission);
            assert!(
                until(
                    || async { !lock_held(&pool, task.as_uuid()).await },
                    Duration::from_secs(5)
                )
                .await
            );
            vane_library_adapter::reconcile_startup(
                &pool,
                &vane_db::PgLockManager::new(&pool),
                "admission restart test",
            )
            .await
            .unwrap();
            let resumed = fx
                .app
                .engine
                .try_reserve(task, options, target)
                .await
                .unwrap();
            assert_eq!(resumed.run_id(), Some(id));
            assert!(resumed.is_resume());
            assert_eq!(resumed.mode(), mode);
            resumed.run().await.unwrap();
            let row = sync_runs::get(&pool, id).await.unwrap().unwrap();
            assert_eq!(row.status, SyncRunStatus::Completed.as_str());
        }
        assert_eq!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .len(),
            2
        );
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn background_saturation_keeps_health_and_admin_reads_available_and_refuses_new_runs() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = create_account(&fx.app, &format!("capacity-{}", fx.tag)).await;
        let (task, id) =
            create_task(&fx.app, account, format!("{}/capacity", fx.root()), None).await;
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(
                fx.app
                    .locks
                    .acquire(LockDomain::SyncTask, uuid::Uuid::now_v7())
                    .await
                    .unwrap(),
            );
        }
        for path in ["/healthz", "/api/v1/sync-tasks"] {
            let (status, body) = tokio::time::timeout(
                Duration::from_secs(1),
                admin_call(fx.app.clone(), "GET", path, Some(TOKEN), None),
            )
            .await
            .unwrap();
            assert_eq!(status, 200, "{body}");
            if path == "/healthz" {
                assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
                assert_eq!(body["revision"], vane_server::BUILD_REVISION);
            }
        }
        let (status, body) = tokio::time::timeout(Duration::from_secs(1), trigger(&fx.app, id))
            .await
            .unwrap();
        assert_eq!(status, 202, "{body}");
        assert!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .is_empty()
        );
        for guard in held {
            guard.unlock().await.unwrap();
        }
        library_cases::wait_state(
            &fx.app,
            body["request_id"].as_str().unwrap().parse().unwrap(),
            vane_library::State::Succeeded,
        )
        .await;
        wait_runs(&pool, task, 1).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn task_summary_includes_bound_servers_and_prewarm_status() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = fx.insert_account("summary").await;
        let (task, id) =
            create_task(&fx.app, account, format!("{}/summary", fx.root()), None).await;
        let (status, initial) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/sync-tasks/{id}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200, "{initial}");
        assert_eq!(initial["has_records"], false);
        for (index, status) in ["ACTIVE", "CONFLICT_CREATE", "CONFLICT_MOVE"].iter().enumerate() {
            sqlx::query("INSERT INTO media_files(task_id,account_id,driver_kind,file_id,file_category,remote_rel_path,size_bytes,status)
                SELECT id,account_id,'115',$2,'VIDEO',$2||'.mp4',100000,$3 FROM sync_tasks WHERE id=$1")
                .bind(id).bind(index.to_string()).bind(status).execute(&pool).await.unwrap();
            for filter in [None, Some(id)] {
                let summaries = vane_db::repos::console::task_summaries(&pool, filter).await.unwrap();
                assert_eq!(summaries[&id]["has_records"], true);
                assert_eq!(summaries[&id]["conflict_count"], index.to_string());
            }
        }
        assert_eq!(initial["summary"]["bound_servers"], serde_json::json!([]));
        assert_eq!(initial["summary"]["prewarm_enabled"], false);
        assert_eq!(initial["summary"]["prewarm_auto_new"], true);
        assert_eq!(initial["summary"]["prewarm_manual_requested"], false);
        assert_eq!(initial["summary"]["prewarm_status"], "IDLE");
        assert_eq!(initial["summary"]["prewarm_automatic_pending"], "0");

        let (status, server) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/media-servers",
            Some(TOKEN),
            Some(serde_json::json!({
                "name": format!("summary-jf-{}", fx.tag),
                "server_kind": "JELLYFIN",
                "upstream_url": "http://127.0.0.1:18096",
                "api_key": "summary-key",
                "route_host": format!("summary-{}.local", fx.tag),
            })),
        )
        .await;
        assert_eq!(status, 201, "{server}");
        let sid = server["id"].as_str().unwrap().to_owned();
        let (status, _) = admin_call(
            fx.app.clone(),
            "PUT",
            &format!("/api/v1/sync-tasks/{id}/servers"),
            Some(TOKEN),
            Some(serde_json::json!([
                { "media_server_id": sid, "library_id": null }
            ])),
        )
        .await;
        assert_eq!(status, 200);
        let (status, _) = admin_call(
            fx.app.clone(),
            "PUT",
            &format!("/api/v1/sync-tasks/{id}/prewarm"),
            Some(TOKEN),
            Some(serde_json::json!({
                "enabled": true,
                "auto_new": true,
                "cron_expr": "0 18 * * *",
                "interval_secs": 30,
                "max_items": 50
            })),
        )
        .await;
        assert_eq!(status, 200);
        let (status, updated) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/sync-tasks/{id}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200, "{updated}");
        assert_eq!(updated["summary"]["server_count"], "1");
        assert_eq!(
            updated["summary"]["bound_servers"],
            serde_json::json!([{
                "id": sid,
                "name": format!("summary-jf-{}", fx.tag),
                "server_kind": "JELLYFIN", "enabled":true,"library_id":null,
            }])
        );
        assert_eq!(updated["summary"]["prewarm_enabled"], true);
        assert_eq!(updated["summary"]["prewarm_auto_new"], true);
        assert_eq!(updated["summary"]["prewarm_status"], "IDLE");
        let _ = task;
    })
    .await;
}
