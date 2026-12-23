#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Exercise the real routers and capture formatted events, including rejection
//! paths. The subscriber follows each future without changing global logging.

mod common;

use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use common::*;
use http_body_util::BodyExt;
use tower::ServiceExt;
use tracing::instrument::WithSubscriber;
use vane_core::{ids::TaskId, playback_policy::PlaybackPolicy};
use vane_proxy::{PRouteScope, ProxyState, ResolveError};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

const TOKEN: &str = "private-token";
const ITEM: &str = "private-item";
const KEY: &str = "privatekey";
const LINK: &str = "https://cdn.example/private-file.mkv?sign=private-signature";
const STREAM: &str = "/emby/Videos/private-item/stream?api_key=private-token&Static=true";

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

async fn capture(app: Router, req: Request<Body>, filter: &str) -> (Response, String) {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_target(false)
        .without_time()
        .compact()
        .finish();
    let response = app.oneshot(req).with_subscriber(subscriber).await.unwrap();
    let log = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    (response, log)
}

fn req(method: Method, uri: &str) -> Request<Body> {
    let mut req = request(method, uri);
    for (key, value) in [
        ("host", "media.example"),
        ("user-agent", "private-ua"),
        ("cookie", "private-cookie"),
        (
            "x-emby-authorization",
            "MediaBrowser Client=\"private-client\", UserId=\"private-user\"",
        ),
        ("x-private-header", "private-header"),
    ] {
        req.headers_mut().insert(key, value.parse().unwrap());
    }
    req
}

fn assert_event(log: &str, fields: &[&str]) {
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains("playback_access"), "{log}");
    for field in fields {
        assert!(log.contains(field), "missing {field}: {log}");
    }
    for sensitive in [
        "private",
        "http://",
        "https://",
        "127.0.0.1",
        "/emby/",
        "/p/",
        "media.example",
        "Location",
        "api_key",
    ] {
        assert!(!log.contains(sensitive), "leaked {sensitive}: {log}");
    }
    let elapsed = log
        .split_whitespace()
        .find_map(|field| field.strip_prefix("elapsed_ms="))
        .unwrap();
    assert!(elapsed.parse::<f64>().unwrap() >= 0.0);
}

async fn fixture() -> (MockServer, Arc<RecordingResolver>, Arc<ProxyState>, TaskId) {
    let up = MockServer::start().await;
    let task = TaskId::generate();
    let srv = server(
        1,
        ServerSpec {
            host: Some("media.example"),
            port: None,
            upstream: up.uri(),
            scope: vec![task],
            roots: vec![(task, "/media/task")],
            prefixes: vec![],
        },
    );
    let resolver = Arc::new(RecordingResolver::new());
    let state = state(config(), vec![srv], resolver.clone());
    (up, resolver, state, task)
}

async fn oracle(up: &MockServer) {
    common::mount_policy(up).await;
    Mock::given(path("/emby/Items"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "TotalRecordCount": 1,
            "Items": [{"Id": ITEM, "Path": "/media/task/private-name.strm", "MediaSources": [
                {"Id": "private-source", "Path": format!("{BASE}/p/115/42/{KEY}.mkv")},
                {"Id": "private-local", "Path": "/media/private-local.mkv"}
            ]}]
        })).set_delay(Duration::from_millis(15)))
        .mount(up).await;
}

#[tokio::test]
async fn redirect_download_head_and_range_emit_one_safe_event_with_actual_scope() {
    let (up, resolver, state, task) = fixture().await;
    oracle(&up).await;
    resolver.link(KEY, LINK);
    let server_id = state.servers().servers()[0].id;
    for (method, uri, kind) in [
        (Method::GET, STREAM, "stream"),
        (Method::HEAD, STREAM, "stream"),
        (
            Method::GET,
            "/emby/Items/private-item/Download?api_key=private-token",
            "download",
        ),
    ] {
        let mut request = req(method.clone(), uri);
        request.headers_mut().insert(
            header::AUTHORIZATION,
            "Bearer private-authorization".parse().unwrap(),
        );
        request
            .headers_mut()
            .insert("x-emby-token", "private-header-token".parse().unwrap());
        request
            .headers_mut()
            .insert(header::RANGE, "bytes=0-1".parse().unwrap());
        let (response, log) = capture(state.proxy_router(8097), request, "info").await;
        assert_eq!(response.status(), StatusCode::FOUND);
        assert_eq!(response.headers()[header::LOCATION], LINK);
        assert_event(
            &log,
            &[
                "INFO",
                "listener=\"client\"",
                &format!("kind=\"{kind}\""),
                &format!("method=\"{method}\""),
                "action=\"redirect\"",
                "reason=\"direct_play\"",
                "status=302",
                "failure=\"none\"",
                &format!("server_id={server_id}"),
                &format!("task_id={task}"),
            ],
        );
    }
    assert_eq!(state.usage().rows()[0].redirects, "3");
}

#[tokio::test]
async fn origin_and_transcode_logs_distinguish_routing_including_upstream_302() {
    let (up, resolver, state, task) = fixture().await;
    oracle(&up).await;
    resolver.link(KEY, LINK);
    Mock::given(path("/emby/Videos/private-item/stream"))
        .respond_with(ResponseTemplate::new(206).set_body_string("private-video"))
        .mount(&up)
        .await;
    Mock::given(path("/emby/Videos/private-item/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string("private-manifest"))
        .mount(&up)
        .await;
    Mock::given(path("/emby/Videos/private-item/main.m3u8"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", LINK))
        .mount(&up)
        .await;
    capture(state.proxy_router(8097), req(Method::GET, STREAM), "info").await;
    for (uri, action, reason, status) in [
        (
            "/emby/Videos/private-item/stream?api_key=private-token&Static=false",
            "transcode",
            "progressive_transcode",
            206,
        ),
        (
            "/emby/Videos/private-item/master.m3u8?api_key=private-token",
            "transcode",
            "streaming_manifest",
            200,
        ),
        (
            "/emby/Videos/private-item/main.m3u8?api_key=private-token",
            "transcode",
            "streaming_manifest",
            302,
        ),
        (
            "/emby/Videos/private-item/stream?api_key=private-token&MediaSourceId=private-local",
            "origin",
            "unmanaged_source",
            206,
        ),
    ] {
        let (response, log) =
            capture(state.proxy_router(8097), req(Method::GET, uri), "info").await;
        assert_eq!(response.status().as_u16(), status);
        assert_event(
            &log,
            &[
                &format!("action=\"{action}\""),
                &format!("reason=\"{reason}\""),
                &format!("status={status}"),
                &format!("task_id={task}"),
            ],
        );
    }
    let mut cfg = config();
    cfg.head_passthrough = true;
    state.set_config(cfg);
    let (_, log) = capture(state.proxy_router(8097), req(Method::HEAD, STREAM), "info").await;
    assert_event(
        &log,
        &[
            "action=\"origin\"",
            "reason=\"head_passthrough\"",
            "task_id=unknown",
        ],
    );
    let mut cfg = config();
    cfg.playback_rules = PlaybackPolicy::new(
        serde_json::from_value(serde_json::json!([
            {"action":"origin", "user_agents":["private-ua"]}
        ]))
        .unwrap(),
    )
    .unwrap();
    state.set_config(cfg);
    let (response, log) = capture(state.proxy_router(8097), req(Method::GET, STREAM), "info").await;
    assert_event(
        &log,
        &[
            "action=\"origin\"",
            "reason=\"playback_policy\"",
            &format!("task_id={task}"),
        ],
    );
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        "private-video"
    );
}

#[tokio::test]
async fn rejection_logs_preserve_auth_boundaries_and_never_echo_oracle_errors() {
    let (up, resolver, state, _) = fixture().await;
    let app = state.proxy_router(8097);
    let (response, log) = capture(
        app.clone(),
        req(Method::GET, "/Videos/private-item/stream"),
        "info",
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_event(
        &log,
        &[
            "WARN",
            "action=\"reject\"",
            "reason=\"missing_token\"",
            "status=401",
        ],
    );
    assert!(up.received_requests().await.unwrap().is_empty());
    for (status, returned) in [(401, 401), (403, 403), (404, 404), (500, 502), (200, 502)] {
        up.reset().await;
        Mock::given(path("/emby/Items"))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_string("private-error https://private.example/?api_key=private-key"),
            )
            .mount(&up)
            .await;
        let (response, log) = capture(app.clone(), req(Method::GET, STREAM), "info").await;
        assert_eq!(response.status().as_u16(), returned);
        assert_event(
            &log,
            &[
                "WARN",
                "reason=\"authorization_lookup\"",
                &format!("status={returned}"),
            ],
        );
        assert_eq!(up.received_requests().await.unwrap().len(), 1);
    }
    assert!(resolver.calls().await.is_empty());
    let mut request = req(Method::GET, STREAM);
    request
        .headers_mut()
        .insert(header::HOST, "private-unknown-host".parse().unwrap());
    let (_, log) = capture(app, request, "info").await;
    assert_event(
        &log,
        &[
            "status=404",
            "reason=\"unknown_server\"",
            "server_id=unknown",
            "task_id=unknown",
        ],
    );
}

#[tokio::test]
async fn resolver_errors_and_invalid_redirects_log_only_fixed_classifications() {
    for (error, status, reason) in [
        (ResolveError::NotFound, 404, "file_not_found"),
        (
            ResolveError::Ambiguous {
                accounts: vec![uuid::Uuid::from_u128(123)],
            },
            404,
            "ambiguous_file",
        ),
        (ResolveError::RateLimited, 503, "link_rate_limited"),
        (
            ResolveError::Upstream(format!("private-error {LINK}")),
            502,
            "resolver_upstream",
        ),
    ] {
        let (up, resolver, state, _) = fixture().await;
        oracle(&up).await;
        resolver.fail(KEY, error);
        for (app, uri, listener) in [
            (state.proxy_router(8097), STREAM.to_owned(), "client"),
            (
                state.p_router(PRouteScope::Shared),
                format!("/p/115/42/{KEY}.mkv"),
                "internal",
            ),
        ] {
            let (response, log) = capture(app, req(Method::GET, &uri), "info").await;
            assert_eq!(response.status().as_u16(), status);
            assert_event(
                &log,
                &[
                    "WARN",
                    "action=\"resolve\"",
                    &format!("listener=\"{listener}\""),
                    &format!("reason=\"{reason}\""),
                    &format!("status={status}"),
                ],
            );
        }
    }
    let (up, resolver, state, _) = fixture().await;
    oracle(&up).await;
    resolver.link(KEY, "http://127.0.0.1/private-unsafe");
    let (_, log) = capture(state.proxy_router(8097), req(Method::GET, STREAM), "info").await;
    assert_event(
        &log,
        &[
            "status=502",
            "action=\"reject\"",
            "reason=\"invalid_redirect\"",
        ],
    );
}

#[tokio::test]
async fn internal_resolve_scopes_and_rejections_have_safe_context() {
    let (_, resolver, state, task) = fixture().await;
    resolver.link(KEY, LINK);
    let id = state.servers().servers()[0].id;
    let uri = format!("/p/115/42/{KEY}.mkv");
    let with_query = format!("{uri}?api_key={TOKEN}");
    for (scope, expected_server, expected_task) in [
        (
            PRouteScope::Shared,
            "unknown".to_owned(),
            "unknown".to_owned(),
        ),
        (PRouteScope::Server(id), id.to_string(), task.to_string()),
    ] {
        let (response, log) = capture(state.p_router(scope), req(Method::HEAD, &uri), "info").await;
        assert_eq!(response.status(), StatusCode::FOUND);
        assert_event(
            &log,
            &[
                "listener=\"internal\"",
                "reason=\"internal_resolve\"",
                "action=\"redirect\"",
                &format!("server_id={expected_server}"),
                &format!("task_id={expected_task}"),
            ],
        );
    }
    for (method, uri, status, reason) in [
        (Method::GET, with_query.as_str(), 404, "invalid_path"),
        (Method::POST, uri.as_str(), 405, "method_not_allowed"),
        (
            Method::from_bytes(b"private-method").unwrap(),
            uri.as_str(),
            405,
            "method_not_allowed",
        ),
        (
            Method::GET,
            "/p/115/42/private-invalid/path",
            404,
            "invalid_path",
        ),
    ] {
        let (_, log) = capture(
            state.p_router(PRouteScope::Shared),
            req(method, uri),
            "info",
        )
        .await;
        assert_event(
            &log,
            &[&format!("status={status}"), &format!("reason=\"{reason}\"")],
        );
    }
    let mut cfg = config();
    cfg.resolver_isolation_mode = vane_core::config::ResolverIsolationMode::Strict;
    state.set_config(cfg);
    // Single zero-config media server auto-matches under Strict without manual CIDR/Host rules.
    let (response, log) = capture(
        state.p_router(PRouteScope::Configured),
        req(Method::GET, &uri),
        "info",
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_event(
        &log,
        &[
            "listener=\"internal\"",
            "reason=\"internal_resolve\"",
            "action=\"redirect\"",
            &format!("server_id={id}"),
            &format!("task_id={task}"),
        ],
    );
    // Adding an explicit resolver_host makes Strict fail-closed for non-matching requests.
    let mut restricted = (*state.servers().servers()[0]).clone();
    restricted.resolver_host = Some("isolated.internal".into());
    state.set_servers(vane_proxy::ServerTable::new(vec![restricted]));
    let (_, log) = capture(
        state.p_router(PRouteScope::Configured),
        req(Method::GET, &uri),
        "info",
    )
    .await;
    assert_event(
        &log,
        &[
            "status=404",
            "reason=\"resolver_scope\"",
            "server_id=unknown",
        ],
    );
    assert_eq!(resolver.calls().await.len(), 3);
}

#[tokio::test]
async fn origin_response_is_logged_before_streaming_body_finishes() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (release_body, body_ready) = tokio::sync::oneshot::channel();
    let upstream = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(socket.read_u8().await.unwrap());
            assert!(headers.len() < 8192);
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        body_ready.await.unwrap();
        socket.write_all(b"private-video").await.unwrap();
    });
    let server = server(
        1,
        ServerSpec {
            host: Some("media.example"),
            port: None,
            upstream: format!("http://{address}"),
            scope: vec![],
            roots: vec![],
            prefixes: vec![],
        },
    );
    let resolver = Arc::new(RecordingResolver::new());
    let state = state(config(), vec![server], resolver.clone());
    let (response, log) = tokio::time::timeout(
        Duration::from_secs(3),
        capture(
            state.proxy_router(8097),
            req(
                Method::GET,
                "/emby/Videos/private-item/stream?api_key=private-token&Static=false",
            ),
            "info",
        ),
    )
    .await
    .expect("access logging must not buffer or wait for video bytes");
    assert_event(
        &log,
        &["action=\"transcode\"", "status=200", "task_id=unknown"],
    );
    assert!(resolver.calls().await.is_empty());
    release_body.send(()).unwrap();
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        "private-video"
    );
    upstream.await.unwrap();
}

#[tokio::test]
async fn non_playback_requests_do_not_flood_logs_and_target_filter_can_mute_successes() {
    let (up, resolver, state, _) = fixture().await;
    oracle(&up).await;
    resolver.link(KEY, LINK);
    Mock::given(path("/emby/System/Info"))
        .respond_with(ResponseTemplate::new(200).set_body_string("private-info"))
        .mount(&up)
        .await;
    for (method, uri) in [
        (Method::GET, "/emby/System/Info"),
        (Method::GET, "/emby/Videos/private-item/hls1/main/0.ts"),
        (Method::GET, "/emby/Videos/private-item/segment.m4s"),
        (
            Method::GET,
            "/emby/Videos/private-item/private-source/Subtitles/0/Stream.srt",
        ),
        (Method::POST, "/emby/Items/private-item/PlaybackInfo"),
        (Method::OPTIONS, STREAM),
    ] {
        let (_, log) = capture(state.proxy_router(8097), req(method, uri), "info").await;
        assert!(log.is_empty(), "{uri}: {log}");
    }
    let (_, log) = capture(
        state.proxy_router(8097),
        req(Method::GET, STREAM),
        "info,vane_proxy::access=warn",
    )
    .await;
    assert!(log.is_empty());
    let (_, log) = capture(
        state.proxy_router(8097),
        req(Method::GET, "/Videos/private-item/stream"),
        "info,vane_proxy::access=warn",
    )
    .await;
    assert_event(&log, &["WARN", "status=401"]);
    let (_, log) = capture(
        state.proxy_router(8097),
        req(Method::GET, "/Videos/private-item/stream"),
        "info,vane_proxy::access=off",
    )
    .await;
    assert!(log.is_empty());
}
