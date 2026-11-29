//! `:8097` — multi-instance 302 reverse proxy against wiremock upstreams.
//!
//! Test-only crate: fixtures and helpers outside `#[test]` may `unwrap()`.
#![allow(clippy::unwrap_used, clippy::expect_used)]
//!
//! The Layer-2 oracle is `GET /emby/Items?Ids={id}&Fields=Path,MediaSources`
//! with the *client's* token: `TotalRecordCount == 1` authorizes and yields the
//! managed `/p/` source; `0` is forbidden; non-2xx falls back to pass-through.

mod common;

use std::{sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use common::*;
use http_body_util::BodyExt;
use tower::ServiceExt;
use vane_core::ids::TaskId;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path, query_param},
};

const GOOD: &str = "good-token";
const MANAGED: &str = "http://vane.lan:19798/p/115/key1.mkv";
const MANAGED_B: &str = "http://vane.lan:19798/p/115/key2.mkv";

fn oracle_json(path: &str, source: &str) -> serde_json::Value {
    serde_json::json!({
        "TotalRecordCount": 1,
        "Items": [{"Id": "42", "Path": path, "MediaSources": [{"Id": "ms1", "Path": source}, {"Id": "ms-local", "Path": "/media/local.mkv"}]}]
    })
}

async fn mount_common(up: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/emby/Items"))
        .and(query_param("Ids", "42"))
        .and(header("X-Emby-Token", GOOD))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(oracle_json("/media/movies/Movie.strm", MANAGED)),
        )
        .mount(up)
        .await;
    Mock::given(method("GET"))
        .and(path("/emby/Items"))
        .and(header("X-Emby-Token", "denied"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"TotalRecordCount": 0, "Items": []})),
        )
        .mount(up)
        .await;
    Mock::given(method("GET"))
        .and(path("/emby/Items"))
        .and(header("X-Emby-Token", "bad"))
        .respond_with(
            ResponseTemplate::new(401).set_body_json(serde_json::json!({"error": "invalid token"})),
        )
        .mount(up)
        .await;
    Mock::given(method("GET"))
        .and(path("/emby/Videos/42/stream"))
        .respond_with(ResponseTemplate::new(200).set_body_string("upstream-bytes"))
        .mount(up)
        .await;
    Mock::given(method("GET"))
        .and(path("/emby/Videos/42/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string("#EXTM3U\n"))
        .mount(up)
        .await;
    for p in ["/emby/Videos/42/main.m3u8", "/emby/Videos/42/segment.ts"] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_string("segment"))
            .mount(up)
            .await;
    }
}

/// Server A (host `a.media`) may serve tasks t1 (/media) and t2 (/other); server B
/// (host `b.media`) may serve only t2 but knows both roots for inference and
/// sees the library through a `/container` prefix.
fn two_servers(up_a: &str, up_b: &str) -> (TaskId, TaskId, Vec<vane_proxy::MediaServerRoute>) {
    let t1 = TaskId::generate();
    let t2 = TaskId::generate();
    let roots = vec![(t1, "/media"), (t2, "/other")];
    let a = server(
        1,
        ServerSpec {
            host: Some("a.media"),
            port: None,
            upstream: up_a.to_owned(),
            scope: vec![t1, t2],
            roots: roots.clone(),
            prefixes: vec![],
        },
    );
    let b = server(
        2,
        ServerSpec {
            host: Some("b.media"),
            port: None,
            upstream: up_b.to_owned(),
            scope: vec![t2],
            roots,
            prefixes: vec![("/container", "/")],
        },
    );
    (t1, t2, vec![a, b])
}

fn stream(uri: &str, token: Option<&str>, ua: &str) -> Request<Body> {
    let mut req = request(Method::GET, uri);
    req.headers_mut()
        .insert(header::HOST, "a.media".parse().unwrap());
    req.headers_mut()
        .insert(header::USER_AGENT, ua.parse().unwrap());
    if let Some(t) = token {
        req.headers_mut().insert("X-Emby-Token", t.parse().unwrap());
    }
    req
}

async fn body(res: axum::response::Response) -> String {
    String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned()
}

async fn hits(server: &MockServer, p: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == p)
        .count()
}

#[tokio::test]
async fn unknown_host_is_denied_before_any_upstream_call() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let state = state(config(), servers, resolver.clone());
    let app = state.proxy_router();

    let mut req = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    req.headers_mut()
        .insert(header::HOST, "nope.media".parse().unwrap());
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(up.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn no_token_passes_through() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router();

    let res = app
        .oneshot(stream("/emby/Videos/42/stream?Static=true", None, "UA"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        body(res).await,
        "upstream-bytes",
        "no token → upstream answers, never a 302"
    );
    assert!(resolver.calls().await.is_empty());
}

#[tokio::test]
async fn invalid_or_forbidden_tokens_never_get_a_redirect() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router();

    // Token the upstream rejects → the oracle is non-2xx → fall back to pass-through.
    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true",
            Some("bad"),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body(res).await, "upstream-bytes");

    // Token valid but the user cannot see the item → 404, upstream stream never hit.
    let before = hits(&up, "/emby/Videos/42/stream").await;
    let res = app
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true",
            Some("denied"),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(hits(&up, "/emby/Videos/42/stream").await, before);
    assert!(
        resolver.calls().await.is_empty(),
        "no 302 without authorization"
    );
}

#[tokio::test]
async fn authorized_direct_play_gets_single_hop_302_with_narrowed_scope_and_cached_auth() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdnfhnfile.115cdn.net/key1.mkv?t=1&u=2");
    let (t1, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router();

    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true&MediaSourceId=ms1",
            Some(GOOD),
            "Lavf/61.7.100",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        res.headers().get(header::LOCATION).unwrap(),
        "https://cdnfhnfile.115cdn.net/key1.mkv?t=1&u=2"
    );
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "private, no-store"
    );
    assert_eq!(res.headers().get(header::VARY).unwrap(), "user-agent");
    let calls = resolver.calls().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].allowed,
        Some([t1].into()),
        "Item.Path /media/movies → narrowed to task t1"
    );
    assert_eq!(
        calls[0].ua, "Lavf/61.7.100",
        "player UA forwarded to the netdisk"
    );

    // Oracle request shape.
    let oracle = up
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.url.path() == "/emby/Items")
        .unwrap();
    assert_eq!(
        oracle.url.query().unwrap(),
        "Ids=42&Fields=Path,MediaSources"
    );
    assert_eq!(
        oracle.headers.get("x-emby-token").unwrap(),
        GOOD,
        "the oracle uses the client's token, never the admin key"
    );
    assert!(oracle.headers.get("authorization").is_none());

    // Second and third plays: auth cache hit → no further oracle calls, same 302.
    for _ in 0..2 {
        let res = app
            .clone()
            .oneshot(stream(
                "/emby/Videos/42/stream?Static=true",
                Some(GOOD),
                "Other/1.0",
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FOUND);
    }
    assert_eq!(
        hits(&up, "/emby/Items").await,
        1,
        "auth cache absorbs Range storms"
    );
    // Different UA is a different cache key at the resolver; still served.
    assert_eq!(resolver.calls().await.last().unwrap().ua, "Other/1.0");

    // Download endpoint is intercepted the same way (Jellyfin-style path).
    let res = app
        .clone()
        .oneshot(stream("/Items/42/Download", Some(GOOD), "UA"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    // HEAD is answered with 302 by default.
    let mut head = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    *head.method_mut() = Method::HEAD;
    let res = app.clone().oneshot(head).await.unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
}

#[tokio::test]
async fn auth_cache_expiry_refetches_the_oracle() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let cfg = vane_proxy::ProxyConfig {
        auth_ttl: Duration::from_millis(80),
        ..config()
    };
    let app = state(cfg, servers, resolver).proxy_router();

    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true",
            Some(GOOD),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(hits(&up, "/emby/Items").await, 1);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let res = app
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true",
            Some(GOOD),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        hits(&up, "/emby/Items").await,
        2,
        "expired authorization is re-validated upstream"
    );
}

#[tokio::test]
async fn task_outside_server_scope_is_forbidden() {
    let up = MockServer::start().await;
    // Oracle says the item lives under /media (task t1), which server B is not allowed to serve.
    Mock::given(method("GET"))
        .and(path("/emby/Items"))
        .and(header("X-Emby-Token", GOOD))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(oracle_json("/container/media/x.strm", MANAGED)),
        )
        .mount(&up)
        .await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    // B (host b.media) points at the mock oracle; A is unused here.
    let (_, _, servers) = two_servers("http://127.0.0.1:9", &up.uri());
    // Route to server B by Host.
    let app = state(config(), servers, resolver.clone()).proxy_router();
    let mut req = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    req.headers_mut()
        .insert(header::HOST, "b.media".parse().unwrap());
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(resolver.calls().await.is_empty());
}

#[tokio::test]
async fn hls_and_transcoded_requests_pass_through() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router();

    for uri in [
        "/emby/Videos/42/master.m3u8",
        "/emby/Videos/42/main.m3u8",
        "/emby/Videos/42/segment.ts",
        "/emby/Videos/42/stream?VideoCodec=aac&AudioCodec=aac",
    ] {
        let res = app
            .clone()
            .oneshot(stream(uri, Some(GOOD), "UA"))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        let b = body(res).await;
        assert!(!b.is_empty(), "{uri}");
    }
    assert!(
        resolver.calls().await.is_empty(),
        "HLS and transcode never resolve"
    );
}

#[tokio::test]
async fn options_preflight_returns_204_with_cors_without_touching_upstream() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver).proxy_router();
    let mut req = request(Method::OPTIONS, "/emby/Videos/42/stream?Static=true");
    req.headers_mut()
        .insert(header::HOST, "a.media".parse().unwrap());
    req.headers_mut()
        .insert(header::ORIGIN, "https://web.example".parse().unwrap());
    req.headers_mut().insert(
        "access-control-request-headers",
        "x-emby-token, range".parse().unwrap(),
    );
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        res.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "https://web.example"
    );
    assert_eq!(
        res.headers()
            .get(header::ACCESS_CONTROL_ALLOW_METHODS)
            .unwrap(),
        "GET, HEAD, OPTIONS"
    );
    assert_eq!(
        res.headers()
            .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
            .unwrap(),
        "x-emby-token, range"
    );
    assert!(up.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn playback_info_passes_through_and_seeds_the_mapping_cache() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    Mock::given(path("/emby/Items/42/PlaybackInfo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaSources": [{"Id": "ms1", "Path": MANAGED, "SupportsDirectPlay": true}],
            "PlaySessionId": "ps1"
        })))
        .expect(1)
        .mount(&up)
        .await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router();

    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Items/42/PlaybackInfo?UserId=u",
            Some(GOOD),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        body(res).await.contains("ps1"),
        "PlaybackInfo body is forwarded untouched"
    );

    // Now play: the mapping is cached; the oracle runs once purely for Layer 2.
    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true&MediaSourceId=ms1",
            Some(GOOD),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(hits(&up, "/emby/Items").await, 1);
    // PlaybackInfo alone never authorizes: a *denied* token still gets 404 even though the mapping exists.
    let res = app
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true",
            Some("denied"),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn multi_instance_isolation_same_item_id_resolves_per_server() {
    let up_a = MockServer::start().await;
    let up_b = MockServer::start().await;
    mount_common(&up_a).await;
    Mock::given(method("GET"))
        .and(path("/emby/Items"))
        .and(header("X-Emby-Token", GOOD))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(oracle_json("/container/other/x.strm", MANAGED_B)),
        )
        // server B and the port-bound instance both answer through this upstream
        .expect(2)
        .mount(&up_b)
        .await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    resolver.link("key2", "https://cdn.example/key2.mkv");
    let (t1, t2, servers) = two_servers(&up_a.uri(), &up_b.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router();

    // Server A: item 42 → key1 via its own upstream.
    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true",
            Some(GOOD),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(
        res.headers().get(header::LOCATION).unwrap(),
        "https://cdn.example/key1.mkv"
    );
    // Server B: the same item id 42 → key2 via B's own upstream; the container
    // path maps to /other (t2), which is inside B's scope → narrowed to {t2}.
    let mut req = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    req.headers_mut()
        .insert(header::HOST, "b.media".parse().unwrap());
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(
        res.headers().get(header::LOCATION).unwrap(),
        "https://cdn.example/key2.mkv"
    );
    let calls = resolver.calls().await;
    assert_eq!(calls[0].allowed, Some([t1].into()));
    assert_eq!(calls[1].allowed, Some([t2].into()));
    assert_eq!(hits(&up_a, "/emby/Items").await, 1);
    assert_eq!(hits(&up_b, "/emby/Items").await, 1);

    // Port-bound instance (no Host) is reachable through the local port.
    let port_server = server(
        3,
        ServerSpec {
            host: None,
            port: Some(8098),
            upstream: up_b.uri(),
            scope: vec![t2],
            roots: vec![(t1, "/media"), (t2, "/other")],
            prefixes: vec![("/container", "/")],
        },
    );
    let state = state(config(), vec![port_server], resolver).proxy_router();
    let mut req = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    // The server crate binds this instance on 8098, so the connection carries that port.
    req.extensions_mut().insert(axum::extract::ConnectInfo(
        "127.0.0.1:8098".parse::<std::net::SocketAddr>().unwrap(),
    ));
    req.headers_mut()
        .insert(header::HOST, "whatever".parse().unwrap());
    let res = state.clone().oneshot(req).await.unwrap();
    assert_eq!(
        res.status(),
        StatusCode::FOUND,
        "port fallback resolves through the port-bound instance"
    );
}

#[tokio::test]
async fn websocket_upgrade_is_piped_end_to_end() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // Fake upstream: answer the handshake with 101, then echo bytes.
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = upstream.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = upstream.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let mut n = 0;
                loop {
                    let k = sock.read(&mut buf[n..]).await.unwrap_or(0);
                    if k == 0 {
                        return;
                    }
                    n += k;
                    if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                sock.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: abc\r\n\r\n").await.unwrap();
                loop {
                    let k = sock.read(&mut buf).await.unwrap_or(0);
                    if k == 0 {
                        return;
                    }
                    sock.write_all(&buf[..k]).await.unwrap();
                }
            });
        }
    });

    let resolver = Arc::new(RecordingResolver::new());
    let srv = server(
        9,
        ServerSpec {
            host: Some("a.media"),
            port: None,
            upstream: format!("http://{up_addr}"),
            scope: vec![],
            roots: vec![],
            prefixes: vec![],
        },
    );
    let state = state(config(), vec![srv], resolver);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = listener.local_addr().unwrap();
    let app = state.proxy_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let mut client = tokio::net::TcpStream::connect(proxy_addr).await.unwrap();
    client.write_all(b"GET /embywebsocket?api_key=x HTTP/1.1\r\nHost: a.media\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").await.unwrap();
    let mut resp = vec![0u8; 1024];
    let mut n = 0;
    loop {
        let k = client.read(&mut resp[n..]).await.unwrap();
        assert!(k > 0, "proxy closed before the handshake");
        n += k;
        if resp[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&resp[..n]);
    assert!(
        head.starts_with("HTTP/1.1 101"),
        "handshake must be relayed: {head}"
    );
    assert!(head.contains("sec-websocket-accept: abc"));
    client.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    client.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping", "frames are piped bidirectionally");
}
