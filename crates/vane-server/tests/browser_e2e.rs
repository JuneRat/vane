#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Browser -> real HTTP listeners -> composition root -> isolated PostgreSQL 18.
//! Only the external 115/Emby/CDN services use local protocol fixtures.
use vane_library::enums::{SyncRunMode, SyncRunStatus};

mod common;

use std::{net::SocketAddr, panic::AssertUnwindSafe, path::Path, sync::Arc, time::Duration};

use futures_util::FutureExt;
use reqwest::{Client, Method};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::ConnectOptions;
use tokio::{net::TcpListener, process::Command, task::JoinHandle};
use vane_core::{
    config::StaticConfig,
    ids::{SyncRunId, TaskId},
};
use vane_db::repos::{media_files, sync_runs};
use vane_drivers::{Open115Driver, drive115::openapi::Open115Bases};
use vane_library::enums::FileStatus;
use vane_server::{App, BootstrapDeps, ReloadSource, SessionState};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string, header, method, path, query_param},
};

const ADMIN_TOKEN: &str = "test-token";
const SERVER_NAME: &str = "浏览器 Emby 夹具";
const CDN_BODY: &str = "local CDN fixture";

/// Unlike optional PG regressions, an explicitly selected browser E2E must
/// fail when its prerequisites are missing. Never migrate the supplied base DB.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL 18 with CREATEDB, Node.js and Playwright Chromium"]
async fn browser_real_backend_flows() {
    let url = std::env::var("VANE_TEST_DATABASE_URL")
        .expect("browser E2E requires VANE_TEST_DATABASE_URL (PostgreSQL 18 with CREATEDB)");
    let admin = vane_db::connect(&url)
        .await
        .expect("cannot connect to browser E2E PostgreSQL");
    vane_db::pool::assert_server_capabilities(&admin)
        .await
        .expect("browser E2E requires PostgreSQL 18");
    // Keep the STRM and its listener address across two independent installations.
    let media = tempfile::tempdir().unwrap();
    std::fs::write(
        media.path().join("UNMANAGED.txt"),
        b"keep this foreign file",
    )
    .unwrap();
    let resolver = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .into_std()
        .unwrap();
    for reinstall in [false, true] {
        let name = format!("vane_browser_{}", uuid::Uuid::now_v7().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .expect("browser E2E PostgreSQL role requires CREATEDB");
        let mut isolated_url = admin.connect_options().to_url_lossy();
        isolated_url.set_path(&format!("/{name}"));
        let outcome = AssertUnwindSafe(run_database(
            isolated_url.to_string(),
            media.path(),
            TcpListener::from_std(resolver.try_clone().unwrap()).unwrap(),
            reinstall,
        ))
        .catch_unwind()
        .await;
        // The generated name is entirely test-owned; teardown also runs on panic.
        sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
            .execute(&admin)
            .await
            .expect("cannot remove the owned browser E2E database");
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
    }
    admin.close().await;
}

/// Abort on unwind, and explicitly join before closing App/database pools.
#[derive(Default)]
struct Listeners(Vec<JoinHandle<std::io::Result<()>>>);

impl Listeners {
    fn serve(&mut self, listener: TcpListener, router: axum::Router) {
        self.0.push(tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        }));
    }

    async fn stop(&mut self) {
        for handle in self.0.drain(..) {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl Drop for Listeners {
    fn drop(&mut self) {
        for handle in &self.0 {
            handle.abort();
        }
    }
}

async fn run_database(
    url: String,
    media_root: &Path,
    resolver_listener: TcpListener,
    reinstall: bool,
) {
    let root = tempfile::tempdir().unwrap();

    // Bind before bootstrap: these endpoints are the startup fallback too.
    let admin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let admin_addr = admin_listener.local_addr().unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let resolver_addr = resolver_listener.local_addr().unwrap();
    let admin_url = format!("http://{admin_addr}");
    let internal_base = format!("http://{resolver_addr}");

    let storage = MockServer::start().await;
    let emby = MockServer::start().await;
    common::allow_playback(&emby).await;
    let cdn = MockServer::start().await;
    // Production rejects loopback Locations. Only the external CDN transport
    // is forwarded to this local fixture; redirect validation stays unchanged.
    let cdn_path = format!(
        "/BrowserMovie.mkv?t={}",
        time::OffsetDateTime::now_utc().unix_timestamp() + 7200
    );
    let cdn_url = format!("http://cdn.vane.test:{}{cdn_path}", cdn.address().port());
    let cdn_transport_url = format!("{}{cdn_path}", cdn.uri());
    mount_storage(&storage, &cdn_url).await;
    mount_emby(&emby, &internal_base).await;
    Mock::given(method("GET"))
        .and(path("/BrowserMovie.mkv"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "text/plain; charset=utf-8")
                .set_body_string(CDN_BODY),
        )
        .mount(&cdn)
        .await;

    let env = common::test_env(&root.path().join("data"), &url);
    env.set("VANE_ADMIN_LISTEN", &admin_addr.to_string());
    env.set("VANE_PROXY_LISTEN", &proxy_addr.to_string());
    env.set("VANE_RESOLVER_LISTEN", &resolver_addr.to_string());
    env.set("VANE_INTERNAL_BASE", &internal_base);
    let cfg = StaticConfig::load_with(&Default::default(), &env, &[]).unwrap();
    let open115 =
        Arc::new(Open115Driver::with_bases(Open115Bases::all(&storage.uri()), 1000).unwrap());
    let app = App::bootstrap_with(
        cfg,
        ReloadSource {
            cli: Default::default(),
            env: Box::new(env),
            default_paths: vec![],
        },
        BootstrapDeps {
            open115,
            storage_overrides: vec![],
            web115: None,
            combined_auth: None,
            browser_sessions: None,
        },
    )
    .await
    .unwrap();
    let mut listeners = Listeners::default();
    listeners.serve(admin_listener, vane_server::admin::router(app.clone()));
    listeners.serve(proxy_listener, app.proxy.proxy_router(proxy_addr.port()));
    listeners.serve(resolver_listener, app.proxy.p_router());

    let outcome = AssertUnwindSafe(async {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let account_id = create_account(&app, &client, &admin_url).await;
        admin_json(
            &client,
            &admin_url,
            Method::POST,
            "/api/v1/media-servers",
            json!({
                "name": SERVER_NAME, "upstream_url": emby.uri(),
                "server_kind": "EMBY", "api_key": "server-fixture-key",
                "listen_port": proxy_addr.port(), "route_host": null,
                "path_prefix_map": []
            }),
            201,
        )
        .await;
        let file = media_root.join("BrowserMovie.strm");
        if reinstall {
            let old = std::fs::read_to_string(&file).unwrap();
            assert!(old == format!("{internal_base}/p/115/42/browserkey1.mkv"));
            verify_playback(&client, proxy_addr, &old, &cdn_url, "reinstalled").await;
            return;
        }
        let result_path = root.path().join("result.json");
        let fixture_path = root.path().join("fixture.json");
        std::fs::write(
            &fixture_path,
            serde_json::to_vec(&json!({
                "admin_url": admin_url, "proxy_url": format!("http://{proxy_addr}"),
                "cdn_url": cdn_url, "cdn_transport_url": cdn_transport_url,
                "cdn_body": CDN_BODY, "media_root": media_root,
                "account_id": account_id, "server_name": SERVER_NAME,
                "result_path": result_path
            }))
            .unwrap(),
        )
        .unwrap();
        app.proxy.diagnostics.start();
        run_browser(&fixture_path).await;
        let traces = serde_json::to_value(app.proxy.diagnostics.snapshot()).unwrap();
        for sensitive in [
            "allowed-client",
            "browserkey1",
            "browser-item",
            "server-fixture-key",
        ] {
            assert!(!traces.to_string().contains(sensitive));
        }
        let redirects: Vec<_> = traces["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "stream" && row["status"] == 302)
            .collect();
        assert_eq!(redirects.len(), 2);
        assert!(redirects[0]["resource"].is_string());
        assert_eq!(redirects[0]["resource"], redirects[1]["resource"]);
        assert!(redirects[0]["steps"].to_string().contains("link_hit"));
        assert!(redirects[1]["steps"].to_string().contains("link_fetch"));
        app.proxy.diagnostics.clear();
        let result: BrowserResult =
            serde_json::from_slice(&std::fs::read(result_path).unwrap()).unwrap();
        verify_persistence(&app, &result, media_root, &internal_base).await;
        verify_external_calls(&storage, &emby, &cdn).await;
        let task_url = format!("{admin_url}/api/v1/sync-tasks/{}", result.task_id);
        let original = std::fs::read_to_string(&file).unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        for (stage, mutation, expected) in [
            (
                "disabled",
                client.patch(&task_url).json(&json!({"enabled":false})),
                200,
            ),
            ("deleted", client.delete(&task_url), 204),
        ] {
            let status = mutation
                .bearer_auth(ADMIN_TOKEN)
                .send()
                .await
                .unwrap()
                .status();
            assert_eq!(status.as_u16(), expected, "{stage}");
            assert!(std::fs::read_to_string(&file).unwrap() == original);
            assert_eq!(file.metadata().unwrap().modified().unwrap(), modified);
            verify_playback(&client, proxy_addr, &original, &cdn_url, stage).await;
        }
    })
    .catch_unwind()
    .await;

    if outcome.is_err() {
        eprintln!(
            "fixture request counts after failure: 115={}, Emby={}, CDN={}",
            storage.received_requests().await.unwrap().len(),
            emby.received_requests().await.unwrap().len(),
            cdn.received_requests().await.unwrap().len()
        );
    }
    listeners.stop().await;
    app.shutdown(Duration::from_secs(5)).await;
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

async fn verify_playback(
    client: &Client,
    proxy_addr: SocketAddr,
    original: &str,
    cdn_url: &str,
    stage: &str,
) {
    let direct = client
        .get(format!(
            "http://{proxy_addr}/emby/Videos/browser-item/stream"
        ))
        .query(&[("Static", "true"), ("MediaSourceId", "source-browser")])
        .header("X-Emby-Token", "allowed-client");
    for (route, request) in [("internal", client.get(original)), ("proxy", direct)] {
        // Separate each lookup from the browser's warm user-agent cache.
        let response = request
            .header("User-Agent", format!("fixture-{stage}-{route}"))
            .send()
            .await
            .map_err(|err| err.without_url())
            .unwrap();
        assert_eq!(response.status().as_u16(), 302, "{stage} {route}");
        assert!(
            response
                .headers()
                .get("location")
                .is_some_and(|v| v == cdn_url)
        );
    }
}

async fn admin_json(
    client: &Client,
    base: &str,
    method: Method,
    path: &str,
    body: Value,
    expected: u16,
) -> Value {
    let response = client
        .request(method, format!("{base}{path}"))
        .bearer_auth(ADMIN_TOKEN)
        .json(&body)
        .send()
        .await
        .expect("fixture setup could not reach the real Admin API");
    assert_eq!(response.status().as_u16(), expected, "fixture API {path}");
    response.json().await.unwrap()
}

async fn create_account(app: &Arc<App>, client: &Client, base: &str) -> String {
    admin_json(
        client,
        base,
        Method::PUT,
        "/api/v1/settings/115",
        json!({"app_id": "100197369"}),
        200,
    )
    .await;
    let code = admin_json(
        client,
        base,
        Method::POST,
        "/api/v1/accounts/115/device-code",
        json!({"account_name": "浏览器 115 夹具"}),
        200,
    )
    .await;
    let session = code["session_id"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if app
                .sessions
                .get(session)
                .is_some_and(|view| matches!(view.state, SessionState::Exchanged { .. }))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("local 115 device flow did not exchange credentials");
    admin_json(
        client,
        base,
        Method::POST,
        "/api/v1/accounts/115/poll",
        json!({"session_id": session}),
        200,
    )
    .await["account_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn mount_storage(wire: &MockServer, cdn_url: &str) {
    for (verb, endpoint, data) in [
        (
            "POST",
            "/open/authDeviceCode",
            json!({"uid":"u1","time":1,"sign":"s","qrcode":"https://115.com/s/u1"}),
        ),
        ("GET", "/get/status/", json!({"status":2})),
        ("GET", "/open/user/info", json!({"user_id":"42"})),
        (
            "POST",
            "/open/deviceCodeToToken",
            json!({"access_token":"AT-NEW","refresh_token":"RT-NEW","expires_in":7200}),
        ),
    ] {
        Mock::given(method(verb))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "state":1,"code":0,"errno":0,"error":"","data":data
            })))
            .mount(wire)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/open/ufile/files"))
        .and(header("Authorization", "Bearer AT-NEW"))
        .and(query_param("cid", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "state":true,"code":0,"count":2,
            "path":[{"cid":"0","name":""}],
            "data":[{"fid":"77","pid":"0","fn":"Inbox","fc":"0","fs":"0",
                "upt":"1700000000","aid":"1","fta":"1"},{"fid":"9","pid":"0","fn":"Movies","fc":"0","fs":"0",
                "upt":"1700000000","aid":"1","fta":"1"}]
        })))
        .mount(wire)
        .await;
    Mock::given(method("GET"))
        .and(path("/open/ufile/files"))
        .and(header("Authorization", "Bearer AT-NEW"))
        .and(query_param("cid", "9"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "state":true,"code":0,"count":1,
            "path":[{"cid":"0","name":""},{"cid":"9","name":"Movies"}],
            "data":[{"fid":"9007199254740993","pid":"9","fn":"BrowserMovie.mkv",
                "fc":"1","fs":"20971520","sha1":"a".repeat(40),"pc":"browserkey1",
                "upt":time::OffsetDateTime::now_utc().unix_timestamp().to_string(),
                "aid":"1","fta":"1"}]
        })))
        .mount(wire)
        .await;
    let files: Vec<_> = (0..100)
        .map(|i| {
            json!({
                "fid":(1000+i).to_string(),"pid":"77","fn":format!("Film{i}.2025.1080p.mkv"),
                "fc":"1","fs":"209715200","sha1":"b".repeat(40),"pc":format!("preview{i}"),
                "upt":"1700000000","aid":"1","fta":"1"
            })
        })
        .collect();
    for (offset, data) in [("0", files), ("100", vec![])] {
        Mock::given(method("GET")).and(path("/open/ufile/files"))
        .and(query_param("cid","77"))
        .and(query_param("offset", offset))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "state":true,"code":0,"count":100,"path":[{"cid":"0","name":""},{"cid":"77","name":"Inbox"}],"data":data
        }))).mount(wire).await;
    }
    Mock::given(method("POST"))
        .and(path("/open/ufile/downurl"))
        .and(header("Authorization", "Bearer AT-NEW"))
        .and(body_string("pick_code=browserkey1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "state":true,"code":0,
            "data":{"9007199254740993":{"file_name":"BrowserMovie.mkv",
                "file_size":"20971520","url":{"url":cdn_url}}}
        })))
        .mount(wire)
        .await;
}

async fn mount_emby(wire: &MockServer, internal: &str) {
    Mock::given(method("GET"))
        .and(path("/emby/Library/MediaFolders"))
        .and(header("X-Emby-Token", "server-fixture-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "Items":[{"Id":"library-browser","Name":"测试电影库"}]
        })))
        .mount(wire)
        .await;
    Mock::given(method("POST"))
        .and(path("/emby/Items/library-browser/Refresh"))
        .respond_with(ResponseTemplate::new(204))
        .mount(wire)
        .await;
    let item = json!({
        "Id":"browser-item","Path":"/media/BrowserMovie.strm",
        "MediaSources":[{"Id":"source-browser","Path":format!("{internal}/p/115/42/browserkey1.mkv")}]
    });
    for (token, status, items) in [
        ("allowed-client", 200, json!([item])),
        // A valid identity with no item access must not inherit the warm mapping.
        ("denied-client", 200, json!([])),
        ("invalid-client", 401, json!([])),
    ] {
        Mock::given(method("GET"))
            .and(path("/emby/Items"))
            .and(query_param("Ids", "browser-item"))
            .and(header("X-Emby-Token", token))
            .respond_with(ResponseTemplate::new(status).set_body_json(json!({
                "TotalRecordCount":items.as_array().unwrap().len(),"Items":items
            })))
            .mount(wire)
            .await;
    }
    // Trap: none of these direct/rejected requests may relay media bytes.
    Mock::given(path("/emby/Videos/browser-item/stream"))
        .respond_with(ResponseTemplate::new(200).set_body_string("unexpected media relay"))
        .mount(wire)
        .await;
}

async fn run_browser(fixture_path: &Path) {
    let node = std::env::var_os("VANE_TEST_NODE").unwrap_or_else(|| "node".into());
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
    let output = tokio::time::timeout(
        Duration::from_secs(120),
        Command::new(node)
            .current_dir(web)
            .args([
                "--test",
                "--test-concurrency=1",
                "tests/real-backend.e2e.mjs",
            ])
            .env("VANE_E2E_FIXTURE", fixture_path)
            .env_remove("VANE_TEST_DATABASE_URL")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("browser E2E exceeded 120 seconds")
    .expect("browser E2E requires Node.js (select a path with VANE_TEST_NODE)");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "real-backend browser tests failed:\n{stdout}\n{stderr}"
    );
    print!("{stdout}");
}

#[derive(Deserialize)]
struct BrowserResult {
    task_id: uuid::Uuid,
    run_id: uuid::Uuid,
}

async fn verify_persistence(app: &App, result: &BrowserResult, media: &Path, internal: &str) {
    let task = TaskId::from_uuid(result.task_id);
    let files = media_files::list_by_status(&app.pool, task, FileStatus::Active)
        .await
        .unwrap();
    assert_eq!(files.len(), 1, "one real managed video row");
    assert_eq!(files[0].file_id().as_str(), "9007199254740993");
    assert_eq!(files[0].play_key().unwrap().as_str(), "browserkey1");
    assert_eq!(files[0].local_rel_path(), Some("BrowserMovie.strm"));
    assert_eq!(
        std::fs::read(media.join("BrowserMovie.strm")).unwrap(),
        format!("{internal}/p/115/42/browserkey1.mkv").as_bytes()
    );
    assert_eq!(
        std::fs::read(media.join("UNMANAGED.txt")).unwrap(),
        b"keep this foreign file"
    );
    let run = sync_runs::get(&app.pool, SyncRunId::from_uuid(result.run_id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.task_id, result.task_id);
    assert_eq!(run.status().unwrap(), SyncRunStatus::Completed);
    assert_eq!(run.mode().unwrap(), SyncRunMode::Full);
    let bindings: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM task_media_servers WHERE task_id=$1")
            .bind(result.task_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(bindings, 0, "browser unbinding was committed");
}

async fn verify_external_calls(storage: &MockServer, emby: &MockServer, cdn: &MockServer) {
    let storage_calls = storage.received_requests().await.unwrap();
    assert!(
        storage_calls
            .iter()
            .any(|r| r.url.path() == "/open/ufile/files")
    );
    let downurls: Vec<_> = storage_calls
        .iter()
        .filter(|r| r.url.path() == "/open/ufile/downurl")
        .collect();
    assert_eq!(
        downurls.len(),
        1,
        "rejections must not resolve another link"
    );
    let emby_calls = emby.received_requests().await.unwrap();
    for token in ["allowed-client", "denied-client", "invalid-client"] {
        assert!(
            emby_calls.iter().any(|r| r.url.path() == "/emby/Items"
                && r.headers.get("x-emby-token").is_some_and(|v| v == token)),
            "each client identity reaches the real permission oracle"
        );
    }
    assert!(
        emby_calls
            .iter()
            .all(|r| r.url.path() != "/emby/Videos/browser-item/stream"),
        "direct play and rejections must not relay the stream"
    );
    let cdn_calls = cdn.received_requests().await.unwrap();
    let media_calls: Vec<_> = cdn_calls
        .iter()
        .filter(|r| r.url.path() == "/BrowserMovie.mkv")
        .collect();
    assert_eq!(media_calls.len(), 2, "only authorized playback reaches CDN");
    assert_eq!(
        downurls[0].headers.get("user-agent"),
        media_calls[0].headers.get("user-agent"),
        "the native driver preserves the browser UA for the CDN link"
    );
    for name in [
        "authorization",
        "cookie",
        "x-emby-token",
        "x-vane-csrf",
        "x-vane-client",
    ] {
        assert!(
            media_calls[0].headers.get(name).is_none(),
            "CDN received {name}"
        );
    }
}
