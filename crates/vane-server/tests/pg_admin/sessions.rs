use super::*;
use axum::body::{Body, to_bytes};
use http::{HeaderMap, Request, header};
use tower::ServiceExt;
use vane_core::admin_session::{CLIENT_HEADER, COOKIE_NAME, CSRF_HEADER};
use vane_server::browser_sessions::{BrowserSessions, SESSION_PATH};

const ORIGIN: &str = "http://nas.test:19799";

#[tokio::test]
#[ignore]
async fn recovery_pause_and_admission_require_browser_csrf() {
    event_cases::with_event_database(|pool| async move {
        vane_db::repos::recovery::prepare(&pool).await.unwrap();
        let fx = browser_fixture(&pool, None).await;
        let (cookie, csrf) = login(&fx.app, TOKEN).await;
        for path in [
            "/api/v1/recovery/pause",
            "/api/v1/recovery/resume",
            "/api/v1/recovery/admit",
        ] {
            assert_eq!(
                call(
                    &fx.app,
                    "POST",
                    path,
                    Some(&cookie),
                    None,
                    Some(ORIGIN),
                    None,
                    None
                )
                .await
                .0,
                403
            );
            assert_eq!(
                call(
                    &fx.app,
                    "POST",
                    path,
                    Some(&cookie),
                    Some(&csrf),
                    Some("http://other.test"),
                    None,
                    None
                )
                .await
                .0,
                403
            );
        }
        let body = serde_json::json!({"acknowledge_current_state": true});
        assert_eq!(
            call(
                &fx.app,
                "POST",
                "/api/v1/recovery/admit",
                Some(&cookie),
                Some(&csrf),
                Some(ORIGIN),
                None,
                Some(body)
            )
            .await
            .0,
            204
        );
        assert_eq!(
            call(
                &fx.app,
                "POST",
                "/api/v1/recovery/pause",
                Some(&cookie),
                Some(&csrf),
                Some(ORIGIN),
                None,
                None
            )
            .await
            .0,
            200
        );
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

struct BrowserFixture {
    app: Arc<vane_server::App>,
    env: MapEnv,
    _dir: tempfile::TempDir,
    _wire: MockServer,
}

async fn browser_fixture(pool: &PgPool, sessions: Option<Arc<BrowserSessions>>) -> BrowserFixture {
    let dir = tempfile::tempdir().unwrap();
    let wire = MockServer::start().await;
    let env = test_env(dir.path(), pool.connect_options().to_url_lossy().as_str());
    env.set("VANE_SIDECAR_TOKEN", "sidecar-test-only");
    let app = bootstrap(&env, &wire, sessions).await;
    BrowserFixture {
        app,
        env,
        _dir: dir,
        _wire: wire,
    }
}

async fn bootstrap(
    env: &MapEnv,
    wire: &MockServer,
    sessions: Option<Arc<BrowserSessions>>,
) -> Arc<vane_server::App> {
    let cfg = vane_core::config::StaticConfig::load_with(&Default::default(), env, &[]).unwrap();
    vane_server::App::bootstrap_with(
        cfg,
        vane_server::ReloadSource {
            cli: Default::default(),
            env: Box::new(env.clone()),
            default_paths: vec![],
        },
        vane_server::BootstrapDeps {
            open115: Arc::new(
                Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 1000).unwrap(),
            ),
            storage_overrides: vec![],
            events: None,
            combined_auth: None,
            browser_sessions: sessions,
        },
    )
    .await
    .unwrap()
}

#[allow(clippy::too_many_arguments)]
async fn call(
    app: &Arc<vane_server::App>,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    csrf: Option<&str>,
    origin: Option<&str>,
    bearer: Option<&str>,
    body: Option<serde_json::Value>,
) -> (u16, HeaderMap, serde_json::Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "nas.test:19799");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if let Some(csrf) = csrf {
        builder = builder.header(CSRF_HEADER, csrf);
    }
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    if let Some(token) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if cookie.is_some() || path == SESSION_PATH {
        builder = builder.header(CLIENT_HEADER, "browser");
    }
    let request = if let Some(body) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
    } else {
        builder.body(Body::empty())
    }
    .unwrap();
    let response = vane_server::admin::router(app.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, headers, value)
}

async fn login(app: &Arc<vane_server::App>, token: &str) -> (String, String) {
    let (status, headers, view) = call(
        app,
        "POST",
        SESSION_PATH,
        None,
        None,
        Some(ORIGIN),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let cookie = headers[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains("Path=/api/v1; HttpOnly; SameSite=Strict"));
    assert!(!cookie.contains("Max-Age="));
    let cookie = cookie.split(';').next().unwrap().to_owned();
    assert!(cookie.starts_with(&format!("{COOKIE_NAME}=")));
    let csrf = view["csrf_token"].as_str().unwrap().to_owned();
    assert!(!view.to_string().contains(cookie.split('=').nth(1).unwrap()));
    (cookie, csrf)
}

#[tokio::test]
#[ignore]
async fn rule_previews_require_admin_and_csrf_and_leave_business_state_unchanged() {
    use serde_json::json;
    event_cases::with_event_database(|pool| async move {
        let fx = browser_fixture(&pool, None).await;
        let (cookie, csrf) = login(&fx.app, TOKEN).await;
        let before = business_preview_snapshot(&pool).await;
        let rules = fx.app.cfg().playback_rules.clone();
        let requests = fx._wire.received_requests().await.unwrap().len();
        for (path, body, expected) in [
            ("/api/v1/previews/sync-filter", json!({"sync_options":{"exclude_dirs":["Extras"]},"sample":{"kind":"file","directory":"Movie/Extras","name":"movie.mkv","size_bytes":"9007199254740993"}}), json!({"included":false,"category":"VIDEO","decision":{"reason":"excluded_directory","pattern":"Extras","component":"Extras"}})),
            ("/api/v1/previews/playback-rules", json!({"rules":[{"action":"origin","user_ids":["9007199254740993"],"source_cidrs":["2001:db8::/32"]}],"sample":{"client":"","user_agent":"","user_id":"9007199254740993","source_ip":"2001:db8::1"}}), json!({"action":"origin","matched_rule_index":0})),
        ] {
            assert_eq!(call(&fx.app, "POST", path, None, None, None, None, Some(body.clone())).await.0, 401);
            assert_eq!(call(&fx.app, "POST", path, Some(&cookie), None, Some(ORIGIN), None, Some(body.clone())).await.0, 403);
            assert_eq!(call(&fx.app, "POST", path, Some(&cookie), Some(&csrf), Some("http://other.test"), None, Some(body.clone())).await.0, 403);
            let (status, headers, result) = call(&fx.app, "POST", path, Some(&cookie), Some(&csrf), Some(ORIGIN), None, Some(body.clone())).await;
            assert_eq!(status, 200, "{result}");
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert_eq!(result, expected);
            assert_eq!(call(&fx.app, "POST", path, None, None, None, Some(TOKEN), Some(body)).await.2, expected);
            let (status, _, error) = call(&fx.app, "POST", path, None, None, None, Some(TOKEN), Some(json!({"secret":"must-not-echo"}))).await;
            assert_eq!(status, 400);
            assert!(!error.to_string().contains("must-not-echo"));
            let oversized = if path.ends_with("sync-filter") { 65536 } else { 2 * 1024 * 1024 };
            let (status, _, error) = call(&fx.app, "POST", path, None, None, None, Some(TOKEN), Some(json!({"sample":"x".repeat(oversized)}))).await;
            assert_eq!(status, 400);
            assert_eq!(error["error"]["code"], "bad_request");
        }
        assert_eq!(business_preview_snapshot(&pool).await, before);
        assert_eq!(fx.app.cfg().playback_rules, rules);
        assert_eq!(fx._wire.received_requests().await.unwrap().len(), requests);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

async fn business_preview_snapshot(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar("SELECT jsonb_build_object('settings', (SELECT count(*) FROM application_settings), 'tasks', (SELECT count(*) FROM sync_tasks), 'runs', (SELECT count(*) FROM sync_runs), 'files', (SELECT count(*) FROM media_files), 'pending', (SELECT count(*) FROM pending_deletes), 'revision', (SELECT to_jsonb(r) FROM route_config_state r))")
        .fetch_one(pool).await.unwrap()
}

#[tokio::test]
#[ignore]
async fn organizer_preview_obeys_csrf_without_upstream_or_db_writes() {
    use serde_json::json;
    event_cases::with_event_database(|pool| async move {
        let fx=browser_fixture(&pool,None).await;
        let (cookie,csrf)=login(&fx.app,TOKEN).await;
        let body=json!({"config":{},"entries":[{"file_id":"9007199254740993","parent_id":"99","name":"ABP-123-ch.mp4","relative_path":"ABP-123-ch.mp4","is_dir":false,"size_bytes":"9007199254740993","sha1":null,"mtime":null}]});
        let path="/api/v1/previews/organizer-rule";
        let before=business_preview_snapshot(&pool).await;
        let requests=fx._wire.received_requests().await.unwrap().len();
        assert_eq!(call(&fx.app,"POST",path,None,None,None,None,Some(body.clone())).await.0,401);
        assert_eq!(call(&fx.app,"POST",path,Some(&cookie),None,Some(ORIGIN),None,Some(body.clone())).await.0,403);
        let (status,headers,result)=call(&fx.app,"POST",path,Some(&cookie),Some(&csrf),Some(ORIGIN),None,Some(body)).await;
        assert_eq!(status,200,"{result}");assert_eq!(headers[header::CACHE_CONTROL],"no-store");
        assert_eq!(result["items"][0]["files"][0]["target_name"],"ABP-123-C.mp4");
        assert_eq!(result["traces"][0]["target"],"FOLDER");assert_eq!(result["traces"][1]["target"],"FILENAME");assert_eq!(result["traces"][1]["steps"][0]["status"],"NO_MATCH");
        assert_eq!(business_preview_snapshot(&pool).await,before);
        assert_eq!(fx._wire.received_requests().await.unwrap().len(),requests);
        assert_eq!(call(&fx.app,"POST",path,None,None,None,Some(TOKEN),Some(json!({"secret":"never-echo"}))).await.0,400);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn browser_session_restores_admin_endpoints_and_keeps_other_credentials_separate() {
    event_cases::with_event_database(|pool| async move {
        let fx = browser_fixture(&pool, None).await;
        let denied_login = call(
            &fx.app,
            "POST",
            SESSION_PATH,
            None,
            None,
            Some(ORIGIN),
            Some("wrong"),
            None,
        )
        .await;
        assert_eq!(denied_login.0, 401);
        assert!(!denied_login.1.contains_key(header::SET_COOKIE));
        let navigation = call(
            &fx.app,
            "GET",
            "/api/v1/overview",
            None,
            None,
            None,
            None,
            None,
        )
        .await;
        assert_eq!(navigation.0, 401);
        assert!(!navigation.1.contains_key(header::SET_COOKIE));
        assert_eq!(
            call(
                &fx.app,
                "POST",
                SESSION_PATH,
                None,
                None,
                None,
                Some(TOKEN),
                None
            )
            .await
            .0,
            403
        );
        let missing_marker = Request::builder()
            .method("POST")
            .uri(SESSION_PATH)
            .header(header::HOST, "nas.test:19799")
            .header(header::ORIGIN, ORIGIN)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            vane_server::admin::router(fx.app.clone())
                .oneshot(missing_marker)
                .await
                .unwrap()
                .status(),
            403
        );
        let (cookie, csrf) = login(&fx.app, TOKEN).await;
        let failed_relogin = call(
            &fx.app,
            "POST",
            SESSION_PATH,
            Some(&cookie),
            None,
            Some(ORIGIN),
            Some("wrong"),
            None,
        )
        .await;
        assert_eq!(failed_relogin.0, 401);
        assert!(!failed_relogin.1.contains_key(header::SET_COOKIE));
        let restored = call(
            &fx.app,
            "GET",
            SESSION_PATH,
            Some(&cookie),
            None,
            None,
            None,
            None,
        )
        .await;
        assert_eq!(restored.0, 200);
        assert!(restored.1.contains_key("x-vane-login"));
        for path in [
            SESSION_PATH,
            "/api/v1/overview",
            "/api/v1/logs",
            "/api/v1/playback-failures",
            "/api/v1/settings/policies",
            "/api/v1/sync-tasks",
            "/api/v1/media-files",
        ] {
            let (status, headers, _) =
                call(&fx.app, "GET", path, Some(&cookie), None, None, None, None).await;
            assert_eq!(status, 200, "{path}");
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        }
        let uri = "/api/v1/settings/115";
        let body = Some(serde_json::json!({"app_id":"18446744073709551615"}));
        for (origin, csrf) in [
            (Some(ORIGIN), None),
            (None, Some(csrf.as_str())),
            (Some("http://nas.test:8097"), Some(csrf.as_str())),
        ] {
            assert_eq!(
                call(
                    &fx.app,
                    "PUT",
                    uri,
                    Some(&cookie),
                    csrf,
                    origin,
                    None,
                    body.clone()
                )
                .await
                .0,
                403
            );
        }
        assert!(
            vane_db::repos::settings::open115_app_id(&pool)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            call(
                &fx.app,
                "PUT",
                uri,
                Some(&cookie),
                Some(&csrf),
                Some(ORIGIN),
                None,
                body
            )
            .await
            .0,
            200
        );
        assert_eq!(
            call(
                &fx.app,
                "GET",
                uri,
                Some(&cookie),
                None,
                None,
                Some("wrong"),
                None
            )
            .await
            .0,
            401
        );
        assert_eq!(
            admin_call(fx.app.clone(), "GET", uri, Some(TOKEN), None)
                .await
                .0,
            200
        );
        assert_eq!(
            call(
                &fx.app,
                "GET",
                "/api/v1/logs",
                Some(&cookie),
                None,
                Some("http://nas.test:8097"),
                None,
                None
            )
            .await
            .0,
            403
        );
        {
            let path = "/metrics";
            assert_eq!(
                call(
                    &fx.app,
                    "GET",
                    path,
                    Some(&cookie),
                    Some(&csrf),
                    Some(ORIGIN),
                    None,
                    None
                )
                .await
                .0,
                401
            );
        }
        assert_eq!(
            call(
                &fx.app,
                "POST",
                "/api/v1/sync/trigger-path",
                Some(&cookie),
                Some(&csrf),
                Some(ORIGIN),
                None,
                Some(serde_json::json!({"path":"/Movies/New"}))
            )
            .await
            .0,
            404
        );
        for (method, path) in [
            ("GET", "/api/v1/proxy-grants"),
            ("GET", "/internal/v1/proxy/snapshot"),
            ("POST", "/internal/v1/proxy/resolve"),
            ("POST", "/internal/v1/proxy/logs"),
            ("POST", "/internal/v1/proxy/usage"),
        ] {
            assert_eq!(
                call(
                    &fx.app,
                    method,
                    path,
                    Some(&cookie),
                    Some(&csrf),
                    Some(ORIGIN),
                    None,
                    None
                )
                .await
                .0,
                404,
                "{method} {path}"
            );
        }
        assert!(fx._wire.received_requests().await.unwrap().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn browser_logout_rejects_cross_origin_and_revokes_cookie_replay() {
    event_cases::with_event_database(|pool| async move {
        let fx = browser_fixture(&pool, None).await;
        let (cookie, csrf) = login(&fx.app, TOKEN).await;
        let foreign = Request::builder()
            .method("DELETE")
            .uri(SESSION_PATH)
            .header(header::HOST, "nas.test:8097")
            .header(header::ORIGIN, "http://nas.test:8097")
            .header(header::COOKIE, &cookie)
            .header(CSRF_HEADER, &csrf)
            .body(Body::empty())
            .unwrap();
        let rejected = vane_server::admin::router(fx.app.clone())
            .oneshot(foreign)
            .await
            .unwrap();
        assert_eq!(rejected.status(), 403);
        assert!(!rejected.headers().contains_key(header::SET_COOKIE));
        assert_eq!(
            call(
                &fx.app,
                "DELETE",
                SESSION_PATH,
                Some(&cookie),
                Some(&csrf),
                Some("http://nas.test:8097"),
                None,
                None
            )
            .await
            .0,
            403
        );
        assert_eq!(
            call(
                &fx.app,
                "DELETE",
                SESSION_PATH,
                Some(&cookie),
                None,
                Some(ORIGIN),
                None,
                None
            )
            .await
            .0,
            403
        );
        assert_eq!(
            call(
                &fx.app,
                "GET",
                SESSION_PATH,
                Some(&cookie),
                None,
                None,
                None,
                None
            )
            .await
            .0,
            200
        );
        let (status, headers, _) = call(
            &fx.app,
            "DELETE",
            SESSION_PATH,
            Some(&cookie),
            Some(&csrf),
            Some(ORIGIN),
            None,
            None,
        )
        .await;
        assert_eq!(status, 204);
        assert!(
            headers[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );
        for path in [SESSION_PATH, "/api/v1/overview", "/api/v1/logs"] {
            let (status, headers, _) =
                call(&fx.app, "GET", path, Some(&cookie), None, None, None, None).await;
            assert_eq!(status, 401);
            assert!(
                headers[header::SET_COOKIE]
                    .to_str()
                    .unwrap()
                    .contains("Max-Age=0")
            );
        }
        assert_eq!(
            call(
                &fx.app,
                "DELETE",
                SESSION_PATH,
                Some(&cookie),
                None,
                Some(ORIGIN),
                None,
                None
            )
            .await
            .0,
            204
        );
        login(&fx.app, TOKEN).await;
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn browser_sessions_expire_rotate_and_are_lost_on_core_restart() {
    event_cases::with_event_database(|pool| async move {
        let store = Arc::new(
            BrowserSessions::with_limits(Duration::from_secs(2), Duration::from_millis(200), 8)
                .unwrap(),
        );
        let fx = browser_fixture(&pool, Some(store)).await;
        let (cookie, _) = login(&fx.app, TOKEN).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(
            call(
                &fx.app,
                "GET",
                SESSION_PATH,
                Some(&cookie),
                None,
                None,
                None,
                None
            )
            .await
            .0,
            401
        );
        let (cookie, _) = login(&fx.app, TOKEN).await;
        fx.env.set("VANE_METRICS_UNAUTHENTICATED", "true");
        assert!(fx.app.reload_config().unwrap().metrics_unauthenticated);
        assert_eq!(
            call(
                &fx.app,
                "GET",
                SESSION_PATH,
                Some(&cookie),
                None,
                None,
                None,
                None
            )
            .await
            .0,
            200
        );
        fx.env.set("VANE_LOG_LEVEL", "invalid");
        assert!(fx.app.reload_config().is_err());
        assert_eq!(
            call(
                &fx.app,
                "GET",
                SESSION_PATH,
                Some(&cookie),
                None,
                None,
                None,
                None
            )
            .await
            .0,
            200
        );
        fx.env.set("VANE_LOG_LEVEL", "info");
        fx.env.set("VANE_ADMIN_TOKEN", "rotated-test-only");
        fx.app.reload_config().unwrap();
        assert_eq!(
            call(
                &fx.app,
                "GET",
                SESSION_PATH,
                Some(&cookie),
                None,
                None,
                None,
                None
            )
            .await
            .0,
            401
        );
        assert_eq!(
            admin_call(fx.app.clone(), "GET", "/api/v1/overview", Some(TOKEN), None)
                .await
                .0,
            401
        );
        let (new_cookie, _) = login(&fx.app, "rotated-test-only").await;
        fx.app.shutdown(Duration::from_secs(1)).await;
        drop(fx.app);
        let restarted = bootstrap(&fx.env, &fx._wire, None).await;
        assert_eq!(
            call(
                &restarted,
                "GET",
                SESSION_PATH,
                Some(&new_cookie),
                None,
                None,
                None,
                None
            )
            .await
            .0,
            401
        );
        login(&restarted, "rotated-test-only").await;
        restarted.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_disposition_requires_admin_session_csrf_and_same_origin_before_lookup() {
    event_cases::with_event_database(|pool| async move {
        let fx = browser_fixture(&pool, None).await;
        let (cookie, csrf) = login(&fx.app, TOKEN).await;
        let path = format!("/api/v1/organizer/executions/{}/disposition", uuid::Uuid::now_v7());
        let body = serde_json::json!({"kind":"abandon_remaining","expected_revision":0,"expected_journal_hash":"a".repeat(64)});
        assert_eq!(call(&fx.app,"POST",&path,None,None,None,None,Some(body.clone())).await.0,401);
        for (token, origin) in [(None,Some(ORIGIN)),(Some("wrong"),Some(ORIGIN)),(Some(csrf.as_str()),Some("http://other.test")),(Some(csrf.as_str()),None)] {
            assert_eq!(call(&fx.app,"POST",&path,Some(&cookie),token,origin,None,Some(body.clone())).await.0,403);
        }
        assert_eq!(call(&fx.app,"POST",&path,Some(&cookie),Some(&csrf),Some(ORIGIN),None,Some(body)).await.0,404);
        let writes:i64=sqlx::query_scalar("SELECT count(*) FROM organizer_execution_dispositions").fetch_one(&pool).await.unwrap();assert_eq!(writes,0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn password_change_requires_csrf_and_rejects_token_only_mode() {
    event_cases::with_event_database(|pool| async move {
        let fx = browser_fixture(&pool, None).await;
        let (cookie, csrf) = login(&fx.app, TOKEN).await;
        let body = serde_json::json!({
            "current_password": "fixture-password-1",
            "new_password": "rotated-password-2"
        });
        assert_eq!(
            call(
                &fx.app,
                "POST",
                "/api/v1/session/password",
                None,
                None,
                None,
                None,
                Some(body.clone()),
            )
            .await
            .0,
            401
        );
        assert_eq!(
            call(
                &fx.app,
                "POST",
                "/api/v1/session/password",
                Some(&cookie),
                None,
                Some(ORIGIN),
                None,
                Some(body.clone()),
            )
            .await
            .0,
            403
        );
        assert_eq!(
            call(
                &fx.app,
                "POST",
                "/api/v1/session/password",
                Some(&cookie),
                Some(&csrf),
                Some("http://other.test"),
                None,
                Some(body.clone()),
            )
            .await
            .0,
            403
        );
        let (status, _, payload) = call(
            &fx.app,
            "POST",
            "/api/v1/session/password",
            Some(&cookie),
            Some(&csrf),
            Some(ORIGIN),
            None,
            Some(body),
        )
        .await;
        assert_eq!(status, 409, "{payload}");
        assert_eq!(payload["error"]["code"], "password_mode_disabled");
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn playback_diagnostics_require_admin_and_browser_csrf() {
    event_cases::with_event_database(|pool| async move {
        let fx = browser_fixture(&pool, None).await;
        let path = "/api/v1/playback-diagnostics";
        assert_eq!(
            call(&fx.app, "GET", path, None, None, None, None, None)
                .await
                .0,
            401
        );
        let (cookie, csrf) = login(&fx.app, TOKEN).await;
        for (proof, enabled, expected) in [
            (None, true, 403),
            (Some(csrf.as_str()), true, 204),
            (Some(csrf.as_str()), false, 204),
        ] {
            assert_eq!(
                call(
                    &fx.app,
                    "PUT",
                    path,
                    Some(&cookie),
                    proof,
                    Some(ORIGIN),
                    None,
                    Some(serde_json::json!({"enabled":enabled}))
                )
                .await
                .0,
                expected
            );
            let (status, headers, snapshot) =
                call(&fx.app, "GET", path, Some(&cookie), None, None, None, None).await;
            assert_eq!(status, 200);
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert_eq!(
                snapshot["remaining_secs"].as_u64().unwrap() > 0,
                expected == 204 && enabled
            );
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
