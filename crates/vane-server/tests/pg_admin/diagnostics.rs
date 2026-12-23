use super::*;
use serde_json::{Value, json};
use vane_core::{
    ids::{MediaServerId, SyncRunId},
    strm::InternalBase,
};
use vane_db::repos::media_files;
use wiremock::matchers::header;

fn check<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == name)
        .unwrap()
}

#[tokio::test]
#[ignore]
async fn diagnostics_checks_real_proxy_authorization_mapping_and_redacts_links() {
    for kind in ["EMBY", "JELLYFIN"] {
        diagnostic_chain(kind).await;
    }
}

async fn diagnostic_chain(kind: &'static str) {
    event_cases::with_event_database(move |pool| async move {
        let prefix = if kind == "EMBY" { "/emby" } else { "" };
        let fx = fixture(&pool).await;
    let app = &fx.app;
    let account = create_account(app, &format!("diag-{}", fx.tag)).await;
    let play_key: &'static str = Box::leak(format!("diag{}", fx.tag).into_boxed_str());
    let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
    let resolver_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let internal = format!("http://{}", resolver_listener.local_addr().unwrap());
    let mut cfg = (*app.cfg()).clone();
    // This legacy diagnostic case probes an unscoped STRM URL. Shared mode
    // must now be explicit; strict node authorization has separate coverage.
    cfg.resolver_isolation_mode = vane_core::config::ResolverIsolationMode::Shared;
    cfg.internal_base = InternalBase::new(&internal).unwrap();
    // The injected listener is also the startup fallback for later DB reloads.
    app.operator.startup.store(Arc::new(cfg.clone()));
    app.engine.set_policy(vane_server::app::sync_policy(&cfg));
    app.proxy.set_config(vane_server::app::proxy_config(&cfg));
    app.cfg.store(Arc::new(cfg));
    let resolver_router = app.proxy.p_router(vane_proxy::PRouteScope::Configured);
    let resolver = tokio::spawn(async move {
        axum::serve(resolver_listener, resolver_router)
            .await
            .unwrap()
    });
    set_listing(
        &fx.storage,
        vec![sfile(
            "9007199254740993",
            "A.mkv",
            100 * 1024 * 1024,
            play_key,
        )],
    );
    app.engine
        .run_scoped_full(task, "", vane_library_adapter::RunOptions::default())
        .await
        .unwrap();
    let sample = media_files::diagnostic_samples(&pool, task)
        .await
        .unwrap()
        .remove(0);
    let upstream = MockServer::start().await;
    crate::common::allow_playback(&upstream).await;
    let server_kind = vane_media::ServerKind::parse(kind).unwrap();
    let (server_auth_name, server_auth_value) =
        vane_media::http::auth_header(server_kind, "server-secret").unwrap();
    let (denied_auth_name, denied_auth_value) =
        vane_media::http::auth_header(server_kind, "denied-user").unwrap();
    let (allowed_auth_name, allowed_auth_value) =
        vane_media::http::auth_header(server_kind, "allowed-user").unwrap();
    Mock::given(method("GET"))
        .and(path(format!("{prefix}/Library/MediaFolders")))
        .and(header(server_auth_name, server_auth_value.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items":[{"Id":"lib1"}]})))
        .mount(&upstream)
        .await;
    let item = json!({"Id":"item1","Path":"/media/A.strm","MediaSources":[{"Id":"source1","Path":format!("{internal}/p/115/12345/{play_key}.mkv")}]});
    Mock::given(method("GET"))
        .and(path(format!("{prefix}/Items")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"TotalRecordCount":1,"Items":[item.clone()]})),
        )
        .mount(&upstream)
        .await;
    if kind == "JELLYFIN" {
        Mock::given(method("GET"))
            .and(path("/Items/item1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(item))
            .mount(&upstream)
            .await;
    }
    let oracle = if kind == "EMBY" {
        "/emby/Items"
    } else {
        "/Items/item1"
    };
    // This user cannot see the item. The proxy must not substitute the stored API key.
    Mock::given(method("GET"))
        .and(path(oracle))
        .and(header(denied_auth_name, denied_auth_value.as_str()))
        .respond_with(ResponseTemplate::new(403).set_body_string("never expose body-secret"))
        .with_priority(1)
        .mount(&upstream)
        .await;
    let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let (status, server) = admin_call(app.clone(), "POST", "/api/v1/media-servers", Some(TOKEN), Some(json!({
        "name":format!("diag-server-{}",fx.tag), "upstream_url":upstream.uri(), "server_kind":kind, "api_key":"server-secret",
        "listen_port":proxy_addr.port(),"path_prefix_map":[{"container":"/media","host":format!("{}/lib",fx.root())}]
    }))).await;
    assert_eq!(status, 201, "{server}");
    let server_id: uuid::Uuid = server["id"].as_str().unwrap().parse().unwrap();
    let endpoint = format!("/api/v1/sync-tasks/{id}/diagnostics");
    let input = json!({"media_server_id":server_id,"sample_id":sample.id().as_uuid(),"playback":{"proxy_base":format!("http://{proxy_addr}"),"user_token":"allowed-user"}});
    let (status, rejected) = admin_call(
        app.clone(),
        "POST",
        &endpoint,
        Some(TOKEN),
        Some(input.clone()),
    )
    .await;
    assert_eq!(status, 400);
    assert!(!rejected.to_string().contains("allowed-user"));
    assert_eq!(
        admin_call(
            app.clone(),
            "PUT",
            &format!("/api/v1/sync-tasks/{id}/servers"),
            Some(TOKEN),
            Some(json!([{"media_server_id":server_id,"library_id":"lib1"}]))
        )
        .await
        .0,
        200
    );
    let proxy_router = app.proxy.proxy_router(proxy_addr.port());
    let proxy =
        tokio::spawn(async move { axum::serve(proxy_listener, proxy_router).await.unwrap() });
    fx.storage.default_download(
        "https://cdn.example/movie.mkv?signature=link-secret",
        Some(7200),
    );
    assert_eq!(
        admin_call(app.clone(), "POST", &endpoint, None, Some(input.clone()))
            .await
            .0,
        401
    );
    let (code, report) = admin_call(
        app.clone(),
        "POST",
        &endpoint,
        Some(TOKEN),
        Some(input.clone()),
    )
    .await;
    assert_eq!(code, 200, "{report}");
    for name in [
        "filesystem",
        "binding",
        "strm",
        "mapping",
        "resolver",
        "playback",
    ] {
        assert_eq!(check(&report, name)["status"], "PASS", "{report}");
    }
    for secret in [
        "server-secret",
        "allowed-user",
        "link-secret",
        "body-secret",
    ] {
        assert!(!report.to_string().contains(secret));
    }
    let requests = upstream.received_requests().await.unwrap();
    assert!(
        requests.iter().any(|r| r
            .headers
            .get(allowed_auth_name.to_ascii_lowercase().as_str())
            .is_some_and(|v| v == allowed_auth_value.as_str())),
        "the proxy checks the user's token"
    );
    let mut denied = input.clone();
    denied["playback"]["user_token"] = json!("denied-user");
    let (_, report) = admin_call(app.clone(), "POST", &endpoint, Some(TOKEN), Some(denied)).await;
    assert_eq!(check(&report, "playback")["status"], "FAIL", "{report}");
    assert!(
        check(&report, "playback")["detail"]
            .as_str()
            .unwrap()
            .contains("403")
    );
    assert!(!report.to_string().contains("body-secret"));
    // The API key and user token must never be forwarded to internal resolver/CDN.
    let mut invalid = input;
    invalid["playback"]["proxy_base"] = json!("http://host/?secret=bad-secret");
    let (code, report) =
        admin_call(app.clone(), "POST", &endpoint, Some(TOKEN), Some(invalid)).await;
    assert_eq!(code, 400);
    assert!(!report.to_string().contains("bad-secret"));
    let (_, samples) = admin_call(
        app.clone(),
        "GET",
        &format!("/api/v1/sync-tasks/{id}/diagnostic-samples"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(samples[0]["path"], "A.strm");
    let (code, report) = admin_call(
        app.clone(),
        "POST",
        &endpoint,
        Some(TOKEN),
        Some(json!({"media_server_id":server_id})),
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(check(&report, "playback")["status"], "SKIP");
    proxy.abort();
    resolver.abort();
        media_servers::delete(&pool, MediaServerId::from_uuid(server_id))
            .await
            .unwrap();
        delete_manual_fixture_task(&pool, task).await;
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn run_detail_observes_waiting_work_and_persists_stop_and_file_issues() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("progress-{}", fx.tag)).await;
        let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        set_listing(
            &fx.storage,
            vec![sfile("9007199254740993", "A.mkv", 100 * 1024 * 1024, "pca")],
        );
        set_listing_delay(&fx.storage, Duration::from_secs(30));
        assert_eq!(trigger(app, id).await.0, 202);
        let observed = until(
            || async {
                let rows = sync_runs::list_for_task(&pool, task, 1).await.unwrap();
                rows.first().is_some_and(|r| {
                    r.progress["activities"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v["kind"] == "LISTING"))
                })
            },
            Duration::from_secs(5),
        )
        .await;
        assert!(
            observed,
            "progress must be visible while a request is waiting"
        );
        let row = sync_runs::list_for_task(&pool, task, 1)
            .await
            .unwrap()
            .remove(0);
        let endpoint = format!("/api/v1/sync-runs/{}", row.id);
        assert_eq!(
            admin_call(app.clone(), "GET", &endpoint, None, None)
                .await
                .0,
            401
        );
        let (code, detail) = admin_call(app.clone(), "GET", &endpoint, Some(TOKEN), None).await;
        assert_eq!(code, 200);
        assert_eq!(detail["status"], "RUNNING");
        assert_eq!(detail["progress"]["stage"], "LISTING");
        assert_eq!(
            admin_call(
                app.clone(),
                "POST",
                &format!("{endpoint}/cancel"),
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
                    sync_runs::get(&pool, SyncRunId::from_uuid(row.id))
                        .await
                        .unwrap()
                        .is_some_and(|r| {
                            r.status == "CANCELLED" && r.progress["stage"] == "FINISHED"
                        })
                },
                Duration::from_secs(5)
            )
            .await
        );
        let stopped = sync_runs::get(&pool, SyncRunId::from_uuid(row.id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stopped.progress["activities"], json!([]));
        // Next run preserves a foreign file and reports the exact failing file ID.
        set_listing_delay(&fx.storage, Duration::ZERO);
        std::fs::write(format!("{}/lib/A.strm", fx.root()), "foreign-content").unwrap();
        let result = app
            .engine
            .run_scoped_full(task, "", vane_library_adapter::RunOptions::default())
            .await
            .unwrap();
        let run = sync_runs::get(&pool, result.report().run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.progress["processed_files"], 1);
        assert_eq!(run.progress["total_files"], 1);
        let issue = &run.progress["issues"][0];
        assert_eq!(issue["code"], "CREATE_CONFLICT");
        assert_eq!(issue["file_id"], "9007199254740993");
        assert_eq!(issue["path"], "A.mkv");
        assert_eq!(
            std::fs::read_to_string(format!("{}/lib/A.strm", fx.root())).unwrap(),
            "foreign-content"
        );
        let absent = format!("/api/v1/sync-runs/{}", uuid::Uuid::now_v7());
        assert_eq!(
            admin_call(app.clone(), "GET", &absent, Some(TOKEN), None)
                .await
                .0,
            404
        );
        delete_manual_fixture_task(&pool, task).await;
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn filesystem_diagnostics_are_scoped_to_one_current_output_without_media() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("probe-{}", fx.tag)).await;
        let primary = format!("{}/primary", fx.root());
        let output = format!("{}/other", fx.root());
        let (_, source) = create_task(app, account, primary.clone(), None).await;
        let (target, id) = create_task_with_options(
            app,
            account,
            output.clone(),
            json!({"source_task_id":source}),
        )
        .await;
        let endpoint = format!("/api/v1/sync-tasks/{id}/diagnostics/filesystem");
        let request = |token, root: &str| {
            admin_call(
                app.clone(),
                "POST",
                &endpoint,
                token,
                Some(json!({"expected_local_root":root})),
            )
        };
        assert_eq!(request(None, &output).await.0, 401);
        let (code, stale) = request(Some(TOKEN), &primary).await;
        assert_eq!(code, 200);
        assert_eq!(stale["status"], "WARN");
        assert!(stale["detail"].as_str().unwrap().contains("变更"));

        let guard = app.locks.acquire(LockDomain::SyncTask, id).await.unwrap();
        let (code, busy) = request(Some(TOKEN), &output).await;
        assert_eq!(code, 200);
        assert_eq!(busy["status"], "WARN");
        assert!(busy["detail"].as_str().unwrap().contains("正忙"));
        guard.unlock().await.unwrap();

        // The primary's mount is unavailable. Its lock must not prevent the
        // selected output from testing its own filesystem.
        std::fs::remove_dir(&primary).unwrap();
        let guard = app
            .locks
            .acquire(LockDomain::SyncTask, source)
            .await
            .unwrap();
        let (code, check) = request(Some(TOKEN), &output).await;
        assert_eq!(code, 200, "{check}");
        assert_eq!(check["id"], "filesystem");
        assert_eq!(check["status"], "PASS", "{check}");
        assert!(check["detail"].as_str().unwrap().contains("原子替换"));
        assert!(!check.to_string().contains(&fx.root()));
        assert_eq!(std::fs::read_dir(&output).unwrap().count(), 0);
        assert!(!sync_tasks::has_records(&pool, target).await.unwrap());
        guard.unlock().await.unwrap();

        std::fs::remove_dir(&output).unwrap();
        let (code, failed) = request(Some(TOKEN), &output).await;
        assert_eq!(code, 200);
        assert_eq!(failed["status"], "FAIL");
        assert!(failed["detail"].as_str().unwrap().contains("打开"));
        assert!(!failed.to_string().contains(&fx.root()));
        assert!(!std::path::Path::new(&output).exists());
    })
    .await;
}
