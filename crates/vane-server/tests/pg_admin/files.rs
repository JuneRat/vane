use super::*;
use serde_json::json;
use vane_db::repos::media_files;

#[tokio::test]
#[ignore]
async fn managed_catalog_filters_literal_paths_paginates_and_reports_local_facts() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("files-{}", fx.tag)).await;
        let (task, _) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        set_listing(
            &fx.storage,
            vec![
                sfile(
                    "9223372036854775800",
                    "A%Movie.mkv",
                    100 * 1024 * 1024,
                    "managedkeya",
                ),
                sfile("2", "B.mkv", 100 * 1024 * 1024, "managedkeyb"),
                sfile("3", "C.mkv", 100 * 1024 * 1024, "managedkeyc"),
            ],
        );
        app.engine
            .run_scoped_full(task, "", vane_library_adapter::RunOptions::default())
            .await
            .unwrap();
        let uri = format!("/api/v1/media-files?task_id={task}&limit=1");
        assert_eq!(
            admin_call(app.clone(), "GET", &uri, None, None).await.0,
            401
        );
        for query in [
            "limit=0",
            "limit=201",
            "status=NOPE",
            "category=NOPE",
            "after=nope",
            "q=%00",
        ] {
            assert_eq!(
                admin_call(
                    app.clone(),
                    "GET",
                    &format!("/api/v1/media-files?{query}"),
                    Some(TOKEN),
                    None
                )
                .await
                .0,
                400
            );
        }
        let (code, first) = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(code, 200, "{first}");
        assert_eq!(first["items"].as_array().unwrap().len(), 1);
        let next = first["next"].as_str().unwrap();
        let (_, second) = admin_call(
            app.clone(),
            "GET",
            &format!("{uri}&after={next}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_ne!(first["items"][0]["id"], second["items"][0]["id"]);
        let (_, found) = admin_call(
            app.clone(),
            "GET",
            &format!("/api/v1/media-files?task_id={task}&q=%25&status=ACTIVE&category=VIDEO"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(
            found["items"].as_array().unwrap().len(),
            1,
            "percent is literal, never a wildcard"
        );
        let file = &found["items"][0];
        assert_eq!(file["file_id"], "9223372036854775800");
        assert!(file["size_bytes"].is_string() && file["row_version"].is_string());
        assert!(!found.to_string().contains("managedkeya"));
        let recent_uri = "/api/v1/media-files/recent";
        assert_eq!(
            admin_call(app.clone(), "GET", recent_uri, None, None)
                .await
                .0,
            401
        );
        let (status, recent) = admin_call(app.clone(), "GET", recent_uri, Some(TOKEN), None).await;
        assert_eq!(status, 200);
        let metrics = "/api/v1/overview/metrics";
        assert_eq!(
            admin_call(app.clone(), "GET", metrics, None, None).await.0,
            401
        );
        let (status, summary) = admin_call(app.clone(), "GET", metrics, Some(TOKEN), None).await;
        assert_eq!(status, 200);
        assert_eq!(summary["videos"], "3");
        assert_eq!(summary["redirects"], "0");
        assert_eq!(summary["transcodes"], "0");
        assert_eq!(summary["accounts"][0].as_object().unwrap().len(), 4);
        assert_eq!(summary["accounts"][0]["active"], true);
        let home = "/api/v1/overview/recent";
        assert_eq!(
            admin_call(app.clone(), "GET", home, None, None).await.0,
            401
        );
        let (status, snapshot) = admin_call(app.clone(), "GET", home, Some(TOKEN), None).await;
        assert_eq!(status, 200);
        assert_eq!(snapshot["videos"], recent);
        assert_eq!(snapshot["downloads"], serde_json::json!([]));
        assert!(snapshot["organizing"].is_array());
        let videos = recent.as_array().unwrap();
        assert_eq!(videos.len(), 3);
        assert!(
            videos
                .windows(2)
                .all(|pair| pair[0]["id"].as_str() > pair[1]["id"].as_str())
        );
        assert!(
            videos
                .iter()
                .any(|v| v["id"] == file["id"] && v["path"] == file["local_rel_path"])
        );
        assert!(!recent.to_string().contains("managedkey"));
        let detail_uri = format!("/api/v1/media-files/{}", file["id"].as_str().unwrap());
        assert_eq!(
            admin_call(app.clone(), "GET", &detail_uri, None, None)
                .await
                .0,
            401
        );
        let (_, detail) = admin_call(app.clone(), "GET", &detail_uri, Some(TOKEN), None).await;
        assert_eq!(detail["local"]["state"], "MATCHES");
        let lookup = |id: uuid::Uuid, remote: &str| {
            format!("/api/v1/media-files/by-remote?task_id={id}&file_id={remote}")
        };
        let scoped = lookup(task.as_uuid(), "9223372036854775800");
        assert_eq!(
            admin_call(app.clone(), "GET", &scoped, None, None).await.0,
            401
        );
        let (code, exact) = admin_call(app.clone(), "GET", &scoped, Some(TOKEN), None).await;
        assert_eq!(code, 200);
        assert_eq!(exact["file"], detail["file"]);
        assert_eq!(exact["local"]["state"], "MATCHES");
        for (id, remote, expected) in [
            (uuid::Uuid::now_v7(), "9223372036854775800", 404),
            (task.as_uuid(), "922337203685477580", 404),
            (task.as_uuid(), "A%25Movie", 400),
        ] {
            assert_eq!(
                admin_call(app.clone(), "GET", &lookup(id, remote), Some(TOKEN), None)
                    .await
                    .0,
                expected
            );
        }
        assert_eq!(detail["observation"]["status"], "COMPLETED");
        assert!(detail["observation"]["execution_id"].is_null());
        assert!(
            detail["task"]["local_root"]
                .as_str()
                .unwrap()
                .ends_with("/lib")
        );
        let path = std::path::Path::new(&fx.root())
            .join("lib")
            .join(file["local_rel_path"].as_str().unwrap());
        std::fs::write(&path, "foreign-sensitive-content").unwrap();
        let (_, detail) = admin_call(app.clone(), "GET", &detail_uri, Some(TOKEN), None).await;
        assert_eq!(detail["local"]["state"], "DIFFERENT");
        assert!(!detail.to_string().contains("foreign-sensitive-content"));
        let guard = PgAdvisoryLockGuard::acquire(&pool, LockDomain::SyncTask, task.as_uuid())
            .await
            .unwrap();
        let (_, detail) = admin_call(app.clone(), "GET", &detail_uri, Some(TOKEN), None).await;
        assert_eq!(detail["local"]["state"], "BUSY");
        guard.unlock().await.unwrap();
        std::fs::remove_file(&path).unwrap();
        let (_, detail) = admin_call(app.clone(), "GET", &detail_uri, Some(TOKEN), None).await;
        assert_eq!(detail["local"]["state"], "MISSING");
        delete_fixture_row(&pool, task).await.unwrap();
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn managed_repair_api_checks_versions_auth_scope_and_returns_durable_run_receipt() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("repair-{}", fx.tag)).await;
        let (task, _) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        set_listing(
            &fx.storage,
            vec![sfile("1", "A.mkv", 100 * 1024 * 1024, "repairkey")],
        );
        app.engine
            .run_scoped_full(task, "", vane_library_adapter::RunOptions::default())
            .await
            .unwrap();
        let row = media_files::get_by_file_id(&pool, task, "1")
            .await
            .unwrap()
            .unwrap();
        let uri = format!("/api/v1/sync-tasks/{task}/repair");
        let body = json!({"action": "REBUILD_STRM", "files": [{"id": row.id().as_uuid(), "row_version": row.row_version().to_string()}]});
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, None, Some(body.clone()))
                .await
                .0,
            401
        );
        assert_eq!(
            admin_call(
                app.clone(),
                "POST",
                &uri,
                Some(TOKEN),
                Some(json!({"action":"RETRY", "files":[]}))
            )
            .await
            .0,
            400
        );
        let stale = json!({"action":"RETRY", "files":[{"id":row.id().as_uuid(), "row_version":(row.row_version()+1).to_string()}]});
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), Some(stale))
                .await
                .0,
            409
        );
        let guard = PgAdvisoryLockGuard::acquire(&pool, LockDomain::SyncTask, task.as_uuid())
            .await
            .unwrap();
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), Some(body.clone()))
                .await
                .0,
            409
        );
        guard.unlock().await.unwrap();
        let path = std::path::Path::new(&fx.root()).join("lib/A.strm");
        std::fs::remove_file(&path).unwrap();
        let (code, started) =
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), Some(body.clone())).await;
        assert_eq!(code, 202, "{started}");
        let run_id =
            vane_core::ids::SyncRunId::from_uuid(started["run_id"].as_str().unwrap().parse().unwrap());
        assert!(sync_runs::get(&pool, run_id).await.unwrap().is_some());
        wait_runs(&pool, task, 2).await;
        assert!(
            until(
                || async { !lock_held(&pool, task.as_uuid()).await },
                Duration::from_secs(5)
            )
            .await
        );
        assert!(path.exists());
        let run = sync_runs::get(&pool, run_id).await.unwrap().unwrap();
        assert_eq!(run.mode, "FILE_REPAIR");
        assert_eq!(run.stats["created"], 1);
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), Some(body))
                .await
                .0,
            409
        );
        assert_eq!(
            admin_call(
                app.clone(),
                "POST",
                &format!("/api/v1/sync-tasks/{task}/run"),
                Some(TOKEN),
                Some(json!({"mode":"FILE_REPAIR"}))
            )
            .await
            .0,
            400
        );
        delete_fixture_row(&pool, task).await.unwrap();
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}
