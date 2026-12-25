#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `:8097` — multi-instance 302 reverse proxy against wiremock upstreams.
//!
//! Test-only crate: fixtures and helpers outside `#[test]` may `unwrap()`.
//!
//! The Layer-2 oracle is dialect-specific with the *client's* token: Emby's
//! `GET /emby/Items?Ids={id}&Fields=Path,MediaSources` (`TotalRecordCount == 1`
//! authorizes and yields the managed `/p/` source; `0` is forbidden) and
//! Jellyfin's permission-checked `GET /Items/{id}` (the item object authorizes;
//! `404` is forbidden). A refused token is relayed as the media server's own
//! 401/403/404, a missing token is refused on the spot, and the stream
//! request itself is never forwarded.

mod common;

use std::{sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use common::*;
use http_body_util::BodyExt;
use tower::ServiceExt;
use vane_core::{enums::QuotaClass, ids::PlayKey, ids::TaskId};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path, query_param},
};

const GOOD: &str = "good-token";
const MANAGED: &str = "http://vane.lan:19798/p/115/42/key1.mkv";
const MANAGED_B: &str = "http://vane.lan:19798/p/115/42/key2.mkv";

#[tokio::test]
async fn origin_policy_keeps_oracle_scope_and_uses_authenticated_user_instead_of_claimed_user_id() {
    use vane_core::playback_policy::PlaybackPolicy;
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let cfg = vane_proxy::ProxyConfig { playback_rules: PlaybackPolicy::new(serde_json::from_value(serde_json::json!([
        {"action":"origin","clients":["Legacy"],"user_agents":["legacy"],"user_ids":["actual-user"],"source_cidrs":["192.0.2.0/24"]}
    ])).unwrap()).unwrap(), ..config() };
    let state = state(cfg, servers, resolver.clone());
    let app = state.proxy_router(8097);
    for token in [None, Some("denied"), Some("bad")] {
        let mut req = stream("/emby/Videos/42/stream?Static=true", token, "Legacy/1");
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "192.0.2.10:1234".parse::<std::net::SocketAddr>().unwrap(),
        ));
        let status = app.clone().oneshot(req).await.unwrap().status();
        assert!(matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND
        ));
    }
    assert_eq!(hits(&up, "/emby/Videos/42/stream").await, 0);
    for claimed in ["actual-user", "somebody-else"] {
        let mut req = stream(
            &format!("/emby/Videos/42/stream?Static=true&UserId={claimed}"),
            Some(GOOD),
            "Legacy/1",
        );
        req.headers_mut().insert(
            "X-Emby-Authorization",
            "MediaBrowser Client=\"Legacy\", UserId=\"spoofed\""
                .parse()
                .unwrap(),
        );
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "192.0.2.10:1234".parse::<std::net::SocketAddr>().unwrap(),
        ));
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body(response).await, "upstream-bytes");
    }
    assert!(resolver.calls().await.is_empty());
    assert_eq!(hits(&up, "/emby/Users/actual-user").await, 1);
    let usage = state.usage().rows();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].origins, "2");
    assert_eq!(usage[0].redirects, "0");
    // Changing static policy invalidates identity/mapping caches and applies to the next request.
    resolver.link("key1", "https://cdn.example/movie.mkv");
    state.set_config(config());
    assert_eq!(
        app.oneshot(stream(
            "/emby/Videos/42/stream?Static=true",
            Some(GOOD),
            "Legacy/1"
        ))
        .await
        .unwrap()
        .status(),
        StatusCode::FOUND
    );
    assert_eq!(hits(&up, "/emby/Users/actual-user").await, 2);
}

fn oracle_json(path: &str, source: &str) -> serde_json::Value {
    serde_json::json!({
        "TotalRecordCount": 1,
        "Items": [{"Id": "42", "Path": path, "MediaSources": [{"Id": "ms1", "Path": source}, {"Id": "ms-local", "Path": "/media/local.mkv"}]}]
    })
}

/// Synthetic request variants verify Vane's protocol contract, not installed client releases.
#[tokio::test]
async fn client_protocol_matrix_preserves_versions_download_subtitles_and_signed_rewrites() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let subtitles = "/emby/Videos/42/ms1/Subtitles/0/Stream.srt";
    Mock::given(path(subtitles))
        .respond_with(ResponseTemplate::new(200).set_body_string("subtitle"))
        .mount(&up)
        .await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/a%2Fb?sign=x%2By");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let cfg = vane_proxy::ProxyConfig {
        direct_link_rewrites: vane_core::playback_policy::DirectLinkRewrites::new(vec![
            vane_core::playback_policy::DirectLinkRewrite {
                from_host: "cdn.example".into(),
                to_base: "https://relay.example/115".into(),
            },
        ])
        .unwrap(),
        ..config()
    };
    let app = state(cfg, servers, resolver.clone()).proxy_router(8097);
    for client in ["Infuse", "VidHub", "SenPlayer", "Fileball", "Emby"] {
        for variant in ["fixture-v1", "fixture-v2"] {
            let ua = format!("{client}/{variant}");
            for endpoint in [
                "/emby/Videos/42/stream?Static=true&MediaSourceId=ms1",
                "/emby/Items/42/Download?MediaSourceId=ms1",
            ] {
                for method in [Method::GET, Method::HEAD] {
                    let mut req = stream(endpoint, Some(GOOD), &ua);
                    *req.method_mut() = method;
                    let res = app.clone().oneshot(req).await.unwrap();
                    assert_eq!(res.status(), StatusCode::FOUND, "{client} {variant}");
                    assert_eq!(
                        res.headers()[header::LOCATION],
                        "https://relay.example/115/a%2Fb?sign=x%2By"
                    );
                }
            }
            assert_eq!(
                body(
                    app.clone()
                        .oneshot(stream(subtitles, Some(GOOD), &ua))
                        .await
                        .unwrap()
                )
                .await,
                "subtitle"
            );
            assert_eq!(
                body(
                    app.clone()
                        .oneshot(stream(
                            "/emby/Videos/42/stream?Static=true&MediaSourceId=ms-local",
                            Some(GOOD),
                            &ua
                        ))
                        .await
                        .unwrap()
                )
                .await,
                "upstream-bytes"
            );
            assert!(
                resolver
                    .calls()
                    .await
                    .iter()
                    .rev()
                    .take(4)
                    .all(|c| c.ua == ua)
            );
        }
    }
}

async fn mount_common(up: &MockServer) {
    mount_policy(up).await;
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

/// Different library bindings and path prefixes do not restrict playback.
fn two_servers(up_a: &str, up_b: &str) -> (TaskId, TaskId, Vec<vane_proxy::MediaServerRoute>) {
    let t1 = TaskId::generate();
    let t2 = TaskId::generate();
    let a = server(
        1,
        ServerSpec {
            host: Some("a.media"),
            port: None,
            upstream: up_a.to_owned(),
            scope: vec![t1, t2],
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
    let app = state.proxy_router(8097);

    let mut req = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    req.headers_mut()
        .insert(header::HOST, "nope.media".parse().unwrap());
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(up.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn no_token_is_refused_without_touching_upstream() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);

    // Jellyfin 10.10 relays /Videos/{id}/stream to anonymous callers, so the
    // proxy must not even ask upstream: never a 302, never a relayed byte.
    let res = app
        .oneshot(stream("/emby/Videos/42/stream?Static=true", None, "UA"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(hits(&up, "/emby/Videos/42/stream").await, 0);
    assert_eq!(
        hits(&up, "/emby/Items").await,
        0,
        "no oracle call without a token"
    );
    assert!(resolver.calls().await.is_empty());
}

#[tokio::test]
async fn anonymous_requests_never_reach_upstream_via_transcode_knobs_or_head_passthrough() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    // An authenticated HEAD probe is relayed as HEAD when `head_passthrough`
    // is on; the common fixture only covers GET.
    Mock::given(method("HEAD"))
        .and(path("/emby/Videos/42/stream"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&up)
        .await;
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    // `head_passthrough` may only widen what an *authenticated* HEAD does.
    let cfg = vane_proxy::ProxyConfig {
        head_passthrough: true,
        ..config()
    };
    let app = state(cfg, servers, resolver.clone()).proxy_router(8097);

    // The token check used to sit behind the transcode short-circuit: a bare
    // `Static=false` (or any transcode knob) let an anonymous request through
    // to upstream, where Jellyfin 10.10.7 relays — or even transcodes — for it.
    for uri in [
        "/emby/Videos/42/stream?Static=false",
        "/emby/Videos/42/stream?VideoCodec=h264&AudioCodec=aac",
    ] {
        let res = app.clone().oneshot(stream(uri, None, "UA")).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
    // Same for a HEAD probe while `head_passthrough` is enabled.
    let mut head = stream("/emby/Videos/42/stream?Static=true", None, "UA");
    *head.method_mut() = Method::HEAD;
    let res = app.clone().oneshot(head).await.unwrap();
    assert_eq!(
        res.status(),
        StatusCode::UNAUTHORIZED,
        "head_passthrough never applies to an anonymous probe"
    );
    assert!(
        up.received_requests().await.unwrap().is_empty(),
        "nothing was relayed upstream"
    );
    assert!(resolver.calls().await.is_empty());

    // With a token the same HEAD is relayed unchanged, as configured.
    let mut head = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    *head.method_mut() = Method::HEAD;
    let res = app.oneshot(head).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let relayed = up
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.url.path() == "/emby/Videos/42/stream")
        .unwrap();
    assert_eq!(relayed.method.as_str(), "HEAD");
    assert_eq!(
        hits(&up, "/emby/Items").await,
        0,
        "a pass-through never consults the oracle"
    );
}

#[tokio::test]
async fn invalid_or_forbidden_tokens_never_get_a_redirect() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);

    // Token the upstream rejects → the oracle's 401 is relayed and the stream
    // request is never forwarded (Emby's /stream does not check library rights).
    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true",
            Some("bad"),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(hits(&up, "/emby/Videos/42/stream").await, 0);

    // Token valid but the user cannot see the item → 404, upstream stream never hit.
    let res = app
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true",
            Some("denied"),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(hits(&up, "/emby/Videos/42/stream").await, 0);
    assert!(
        resolver.calls().await.is_empty(),
        "no 302 without authorization"
    );
}

#[tokio::test]
async fn token_with_control_characters_is_refused_before_any_upstream_call() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver).proxy_router(8097);
    // `%0d%0a` decodes to CR LF, which no header can carry.
    let res = app
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true&api_key=a%0d%0ab",
            None,
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(up.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn authorized_direct_play_gets_single_hop_302_with_cached_auth() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdnfhnfile.115cdn.net/key1.mkv?t=1&u=2");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);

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
    let app = state(cfg, servers, resolver).proxy_router(8097);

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
async fn visible_item_is_playable_outside_sync_bindings() {
    let up = MockServer::start().await;
    mount_policy(&up).await;
    // Item.Path is unrelated to playback permissions.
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
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);
    let mut req = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    req.headers_mut()
        .insert(header::HOST, "b.media".parse().unwrap());
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(resolver.calls().await.len(), 1);
}

#[tokio::test]
async fn hls_and_transcoded_requests_pass_through() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let state = state(config(), servers, resolver.clone());
    let app = state.proxy_router(8097);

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
    let rows = state.usage().rows();
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0].task_id.is_none(),
        "uncached mappings stay in the unknown-task bucket"
    );
    assert_eq!(
        rows[0].transcodes, "3",
        "count two manifests and one stream, excluding segments"
    );
    assert_eq!(rows[0].redirects, "0");
    up.reset().await;
    Mock::given(path("/emby/Videos/42/stream"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&up)
        .await;
    assert_eq!(
        app.oneshot(stream(
            "/emby/Videos/42/stream?VideoCodec=aac",
            Some(GOOD),
            "UA"
        ))
        .await
        .unwrap()
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        state.usage().rows()[0].transcodes,
        "3",
        "failed streams do not enter the success ratios"
    );
}

#[tokio::test]
async fn options_preflight_returns_204_with_cors_without_touching_upstream() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver).proxy_router(8097);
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
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);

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
async fn emby_and_jellyfin_share_one_strm_by_host_or_by_port() {
    let emby = MockServer::start().await;
    let jellyfin = MockServer::start().await;
    mount_common(&emby).await;
    mount_policy(&jellyfin).await;
    let item = oracle_json("/media/movies/Movie.strm", MANAGED);
    Mock::given(path("/Items/42"))
        .and(header(
            "Authorization",
            format!("MediaBrowser Token=\"{GOOD}\""),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(&item["Items"][0]))
        .mount(&jellyfin)
        .await;
    Mock::given(path("/Videos/42/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string("#EXTM3U\n#Jellyfin\n"))
        .mount(&jellyfin)
        .await;

    for by_port in [false, true] {
        let (_, _, mut servers) = two_servers(&emby.uri(), &jellyfin.uri());
        servers[1].kind = vane_media::ServerKind::Jellyfin;
        for (server, port) in servers.iter_mut().zip([8097, 8098]) {
            if by_port {
                server.route_host = None;
                server.listen_port = Some(port);
            }
        }
        let resolver = Arc::new(RecordingResolver::new());
        resolver.link("key1", "https://cdn.example/key1.mkv");
        let state = state(config(), servers, resolver.clone());
        for (host, port, prefix, playlist) in [
            ("a.media", 8097, "/emby", "#EXTM3U\n"),
            ("b.media", 8098, "", "#EXTM3U\n#Jellyfin\n"),
        ] {
            let app = state.proxy_router(if by_port { port } else { 8097 });
            let request = |suffix: &str| {
                let mut req = stream(&format!("{prefix}/Videos/42/{suffix}"), Some(GOOD), "UA");
                let host = if by_port { "127.0.0.1" } else { host };
                req.headers_mut()
                    .insert(header::HOST, host.parse().unwrap());
                req
            };
            let play = app
                .clone()
                .oneshot(request("stream?Static=true"))
                .await
                .unwrap();
            assert_eq!(play.status(), StatusCode::FOUND);
            assert_eq!(
                play.headers()[header::LOCATION],
                "https://cdn.example/key1.mkv"
            );
            let hls = app.oneshot(request("master.m3u8")).await.unwrap();
            assert_eq!(hls.status(), StatusCode::OK);
            assert_eq!(body(hls).await, playlist);
        }
        assert_eq!(resolver.calls().await.len(), 2);
    }
    assert_eq!(hits(&emby, "/emby/Items").await, 2);
    assert_eq!(hits(&jellyfin, "/Items/42").await, 2);
}

#[tokio::test]
async fn multi_instance_isolation_same_item_id_resolves_per_server() {
    let up_a = MockServer::start().await;
    let up_b = MockServer::start().await;
    mount_policy(&up_b).await;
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
    let (_, t2, servers) = two_servers(&up_a.uri(), &up_b.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);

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
    // The same item ID on server B has a different authorized source.
    let mut req = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    req.headers_mut()
        .insert(header::HOST, "b.media".parse().unwrap());
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(
        res.headers().get(header::LOCATION).unwrap(),
        "https://cdn.example/key2.mkv"
    );
    assert_eq!(resolver.calls().await.len(), 2);
    assert_eq!(hits(&up_a, "/emby/Items").await, 1);
    assert_eq!(hits(&up_b, "/emby/Items").await, 1);

    // Port-bound instance (no Host) is reachable through its own listener:
    // the router built for the 8098 listener carries that port, and the
    // client's ephemeral peer port (54321) plays no role in routing.
    let port_server = server(
        3,
        ServerSpec {
            host: None,
            port: Some(8098),
            upstream: up_b.uri(),
            scope: vec![t2],
            prefixes: vec![("/container", "/")],
        },
    );
    let router_8098 = state(config(), vec![port_server], resolver).proxy_router(8098);
    let req = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    let res = router_8098.clone().oneshot(req).await.unwrap();
    assert_eq!(
        res.status(),
        StatusCode::FOUND,
        "port fallback resolves through the port-bound instance"
    );

    // The same request on the 8097 listener has no port-bound instance → deny.
    let router_8097 = state(
        config(),
        vec![server(
            3,
            ServerSpec {
                host: None,
                port: Some(8098),
                upstream: up_b.uri(),
                scope: vec![t2],
                prefixes: vec![],
            },
        )],
        Arc::new(RecordingResolver::new()),
    )
    .proxy_router(8097);
    let mut req = stream("/emby/Videos/42/stream?Static=true", Some(GOOD), "UA");
    req.headers_mut()
        .insert(header::HOST, "whatever:8098".parse().unwrap());
    let res = router_8097.oneshot(req).await.unwrap();
    assert_eq!(
        res.status(),
        StatusCode::NOT_FOUND,
        "the listener port is authoritative: a Host port cannot reach another listener's instance"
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
            prefixes: vec![],
        },
    );
    let state = state(config(), vec![srv], resolver);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = listener.local_addr().unwrap();
    let app = state.proxy_router(8097);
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

#[tokio::test]
async fn jellyfin_dialect_queries_the_unprefixed_oracle_path() {
    let up = MockServer::start().await;
    mount_policy(&up).await;
    // Only the Jellyfin-shaped oracle exists — the permission-checked single
    // item `GET /Items/{id}` (P2-0.2: Jellyfin's `Items?Ids=` leaks the item to
    // every authenticated user and must never be consulted). `/emby/Items`
    // and `/Items?Ids=` would 404 / lie respectively.
    Mock::given(method("GET"))
        .and(path("/Items/42"))
        .and(header(
            "Authorization",
            format!("MediaBrowser Token=\"{GOOD}\""),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "Id": "42", "Path": "/media/movies/Movie.strm",
            "MediaSources": [{"Id": "ms1", "Path": MANAGED}]
        })))
        .expect(1)
        .mount(&up)
        .await;
    // A user without library access gets the server's own 404 on that path.
    Mock::given(method("GET"))
        .and(path("/Items/42"))
        .and(header("Authorization", "MediaBrowser Token=\"denied\""))
        .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
        .expect(1)
        .mount(&up)
        .await;
    Mock::given(method("GET"))
        .and(path("/Videos/42/stream"))
        .respond_with(ResponseTemplate::new(200).set_body_string("upstream-bytes"))
        .mount(&up)
        .await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let t1 = TaskId::generate();
    let jf = server_with_kind(
        5,
        ServerSpec {
            host: Some("jf.media"),
            port: None,
            upstream: up.uri(),
            scope: vec![t1],
            prefixes: vec![],
        },
        vane_media::ServerKind::Jellyfin,
    );
    let app = state(config(), vec![jf], resolver.clone()).proxy_router(8097);

    let mut req = stream("/Videos/42/stream?Static=true", Some(GOOD), "UA");
    req.headers_mut()
        .insert(header::HOST, "jf.media".parse().unwrap());
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(
        res.status(),
        StatusCode::FOUND,
        "Jellyfin playback must resolve"
    );
    assert_eq!(
        hits(&up, "/Items/42").await,
        1,
        "single-item oracle, hit once (then cached)"
    );
    assert_eq!(hits(&up, "/emby/Items").await, 0);
    assert_eq!(hits(&up, "/Videos/42/stream").await, 0);

    // Jellyfin answers 404 on the single-item oracle for a user without
    // library access: refused, no link fetched, nothing relayed.
    let mut req = stream("/Videos/42/stream?Static=true", Some("denied"), "UA");
    req.headers_mut()
        .insert(header::HOST, "jf.media".parse().unwrap());
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        resolver.calls().await.len(),
        1,
        "no second link for the denied user"
    );
    assert_eq!(hits(&up, "/Videos/42/stream").await, 0);
}

#[tokio::test]
async fn dialects_keep_multisource_playback_info_and_head_downloads_consistent() {
    use vane_media::ServerKind;
    for kind in [ServerKind::Emby, ServerKind::Jellyfin] {
        let up = MockServer::start().await;
        mount_policy(&up).await;
        let envelope = oracle_json("/media/movies/Movie.strm", MANAGED);
        let item = &envelope["Items"][0];
        let prefix = if kind == ServerKind::Emby {
            "/emby"
        } else {
            ""
        };
        let oracle = if kind == ServerKind::Emby {
            "/emby/Items"
        } else {
            "/Items/42"
        };
        let (auth_name, auth_value) = vane_media::http::auth_header(kind, GOOD).unwrap();
        Mock::given(method("GET"))
            .and(path(oracle))
            .and(header(auth_name, auth_value.as_str()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(if kind == ServerKind::Emby {
                    &envelope
                } else {
                    item
                }),
            )
            .mount(&up)
            .await;
        let playback = format!("{prefix}/Items/42/PlaybackInfo");
        Mock::given(method("POST"))
            .and(path(&playback))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"MediaSources":item["MediaSources"]})),
            )
            .mount(&up)
            .await;
        let originals = format!("{prefix}/Videos/42/original.mkv");
        Mock::given(method("GET"))
            .and(path(&originals))
            .respond_with(ResponseTemplate::new(200).set_body_string("local"))
            .mount(&up)
            .await;
        let resolver = Arc::new(RecordingResolver::new());
        resolver.link("key1", "https://cdn.example/direct");
        let task = TaskId::generate();
        let route = server_with_kind(
            1,
            ServerSpec {
                host: Some("a.media"),
                port: None,
                upstream: up.uri(),
                scope: vec![task],
                prefixes: vec![],
            },
            kind,
        );
        let app = state(config(), vec![route], resolver).proxy_router(8097);
        let mut req = stream(&playback, Some(GOOD), "UA");
        *req.method_mut() = Method::POST;
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(body(res).await.contains("ms-local"));
        for endpoint in [&originals, &format!("{prefix}/Items/42/Download")] {
            for method in [Method::GET, Method::HEAD] {
                let mut req = stream(&format!("{endpoint}?MediaSourceId=ms1"), Some(GOOD), "UA");
                *req.method_mut() = method;
                assert_eq!(
                    app.clone().oneshot(req).await.unwrap().status(),
                    StatusCode::FOUND
                );
            }
        }
        let req = stream(
            &format!("{originals}?MediaSourceId=ms-local"),
            Some(GOOD),
            "UA",
        );
        assert_eq!(body(app.oneshot(req).await.unwrap()).await, "local");
    }
}

#[tokio::test]
async fn expired_mapping_is_refetched_through_the_oracle_instead_of_relaying() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let cfg = vane_proxy::ProxyConfig {
        mapping_ttl: Duration::from_millis(80),
        auth_ttl: Duration::from_secs(10),
        ..config()
    };
    let app = state(cfg, servers, resolver.clone()).proxy_router(8097);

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

    // Mapping expires long before the authorization does.
    tokio::time::sleep(Duration::from_millis(200)).await;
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
        res.status(),
        StatusCode::FOUND,
        "a managed item must not degrade to NAS relay when its mapping expired"
    );
    assert_eq!(
        hits(&up, "/emby/Items").await,
        2,
        "mapping refetched via the oracle"
    );
    assert_eq!(hits(&up, "/emby/Videos/42/stream").await, 0);
    assert_eq!(resolver.calls().await.len(), 2);
}

#[tokio::test]
async fn explicit_local_media_source_never_falls_back_to_the_managed_version() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);

    // The client names the local-file version: pass through, never redirect to
    // the managed version just because the item also has one.
    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true&MediaSourceId=ms-local",
            Some(GOOD),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body(res).await, "upstream-bytes");
    assert!(resolver.calls().await.is_empty());
    assert_eq!(hits(&up, "/emby/Items").await, 1);

    // A second play of the local version hits the negative cache entry: no
    // further oracle calls, still pass-through.
    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=true&MediaSourceId=ms-local",
            Some(GOOD),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        hits(&up, "/emby/Items").await,
        1,
        "negative entry absorbs repeats"
    );

    // Without MediaSourceId the default managed source is used; by id it matches exactly.
    for uri in [
        "/emby/Videos/42/stream?Static=true",
        "/emby/Videos/42/stream?Static=true&MediaSourceId=ms1",
        "/emby/Videos/42/stream?static=true&mediasourceid=ms1",
    ] {
        let res = app
            .clone()
            .oneshot(stream(uri, Some(GOOD), "UA"))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FOUND, "{uri}");
    }
    assert_eq!(resolver.calls().await.len(), 3);
}

#[tokio::test]
async fn local_only_items_pass_through_without_oracle_storms() {
    let up = MockServer::start().await;
    mount_policy(&up).await;
    Mock::given(method("GET"))
        .and(path("/emby/Items"))
        .and(header("X-Emby-Token", GOOD))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "TotalRecordCount": 1,
            "Items": [{"Id": "7", "Path": "/media/local/Movie.mkv",
                       "MediaSources": [{"Id": "ms-local", "Path": "/media/local/Movie.mkv"}]}]
        })))
        .expect(1)
        .mount(&up)
        .await;
    for p in ["/emby/Videos/7/stream", "/Items/7/Download"] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_string("local-bytes"))
            .mount(&up)
            .await;
    }
    let resolver = Arc::new(RecordingResolver::new());
    let t1 = TaskId::generate();
    let srv = server(
        6,
        ServerSpec {
            host: Some("a.media"),
            port: None,
            upstream: up.uri(),
            scope: vec![t1],
            prefixes: vec![],
        },
    );
    let app = state(config(), vec![srv], resolver.clone()).proxy_router(8097);
    for uri in [
        "/emby/Videos/7/stream?Static=true",
        "/emby/Videos/7/stream?Static=true",
        "/Items/7/Download",
    ] {
        let res = app
            .clone()
            .oneshot(stream(uri, Some(GOOD), "UA"))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        assert_eq!(body(res).await, "local-bytes");
    }
    assert!(
        resolver.calls().await.is_empty(),
        "a local file is never a 302"
    );
    assert_eq!(
        hits(&up, "/emby/Items").await,
        1,
        "the negative default entry absorbs Range storms on local items"
    );
}

#[tokio::test]
async fn playback_info_is_fetched_uncompressed_and_lowercase_parameters_work() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    // The upstream only answers PlaybackInfo when asked for identity encoding:
    // a proxy that forwards `Accept-Encoding: gzip` would get compressed bytes
    // and fail to parse the body (reqwest never decompresses).
    Mock::given(path("/emby/Items/42/PlaybackInfo"))
        .and(header("Accept-Encoding", "identity"))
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
    let app = state(config(), servers, resolver).proxy_router(8097);

    let payload = serde_json::json!({
        "MediaSources": [{"Id": "ms1", "Path": MANAGED, "SupportsDirectPlay": true}],
        "PlaySessionId": "ps1"
    });
    let mut info = stream("/emby/Items/42/PlaybackInfo?UserId=u", Some(GOOD), "UA");
    info.headers_mut().insert(
        header::ACCEPT_ENCODING,
        "gzip, deflate, br".parse().unwrap(),
    );
    let res = app.clone().oneshot(info).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let len = res
        .headers()
        .get(header::CONTENT_LENGTH)
        .map(|v| v.to_str().unwrap().to_owned());
    assert!(body(res).await.contains("ps1"));
    assert_eq!(
        len.as_deref(),
        Some(
            serde_json::to_string(&payload)
                .unwrap()
                .len()
                .to_string()
                .as_str()
        ),
        "buffered responses recompute content-length"
    );

    // Lower-case parameter names, token via `api_key` query instead of a header.
    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?static=TRUE&mediasourceid=ms1&api_key=good-token",
            None,
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    // Explicit Static=false is a transcode request → transparent pass-through.
    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=false",
            Some(GOOD),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body(res).await, "upstream-bytes");
    assert_eq!(
        hits(&up, "/emby/Items").await,
        1,
        "transcode requests never query the oracle"
    );
}

#[tokio::test]
async fn passthrough_keeps_content_length_and_multi_valued_headers() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver).proxy_router(8097);

    let mut req = stream("/emby/Videos/42/stream?Static=false", Some(GOOD), "UA");
    req.headers_mut()
        .append(header::COOKIE, "a=1".parse().unwrap());
    req.headers_mut()
        .append(header::COOKIE, "b=2".parse().unwrap());
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let len = res
        .headers()
        .get(header::CONTENT_LENGTH)
        .map(|v| v.to_str().unwrap().to_owned());
    assert_eq!(body(res).await, "upstream-bytes");
    assert_eq!(
        len.as_deref(),
        Some("14"),
        "declared upstream length is preserved for HEAD/progress display"
    );
    let sent = up
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.url.path() == "/emby/Videos/42/stream")
        .unwrap();
    assert_eq!(
        sent.headers.get_all("cookie").iter().count(),
        2,
        "both Cookie values travel upstream"
    );
}

#[tokio::test]
async fn buffered_and_streaming_media_transport_strip_only_management_credentials() {
    let up = MockServer::start().await;
    for path in ["/emby/System/Info/Public", "/emby/Items/42/PlaybackInfo"] {
        Mock::given(wiremock::matchers::path(path))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"MediaSources":[]}))
                    .append_header("set-cookie", "media=one; Path=/")
                    .append_header(
                        "set-cookie",
                        "vane_admin_session=upstream-forgery; Path=/api/v1",
                    )
                    .append_header("set-cookie", "other=two; Path=/"),
            )
            .expect(1)
            .mount(&up)
            .await;
    }
    let resolver = Arc::new(RecordingResolver::new());
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver).proxy_router(8097);
    for path in ["/emby/System/Info/Public", "/emby/Items/42/PlaybackInfo"] {
        let mut req = stream(path, Some(GOOD), "UA");
        for cookie in [
            "a=1; vane_admin_session=browser-only; b=2",
            "vane_admin_session=duplicate",
            "c=3",
        ] {
            req.headers_mut()
                .append(header::COOKIE, cookie.parse().unwrap());
        }
        req.headers_mut()
            .insert("x-vane-csrf", "csrf-only".parse().unwrap());
        req.headers_mut()
            .insert("x-vane-client", "browser".parse().unwrap());
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookies: Vec<_> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect();
        assert_eq!(cookies, ["media=one; Path=/", "other=two; Path=/"]);
        assert!(!body(response).await.contains("browser-only"));
    }
    for sent in up.received_requests().await.unwrap() {
        let cookies: Vec<_> = sent
            .headers
            .get_all(header::COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect();
        assert_eq!(cookies, ["a=1; b=2", "c=3"]);
        assert!(!sent.headers.contains_key("x-vane-csrf"));
        assert!(!sent.headers.contains_key("x-vane-client"));
        assert_eq!(sent.headers["x-emby-token"], GOOD);
    }
    up.verify().await;
}

/// §5.3: every `:8097` request that names a managed item keeps its `play_key`
/// in the active-playback window, so the media server's follow-up `:19798`
/// transcode fetch ranks as P0; `:8097` lookups themselves are always P0.
#[tokio::test]
async fn playback_signals_on_8097_keep_managed_keys_active() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    Mock::given(path("/emby/Items/42/PlaybackInfo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaSources": [{"Id": "ms1", "Path": MANAGED, "SupportsDirectPlay": true}],
            "PlaySessionId": "ps1"
        })))
        .mount(&up)
        .await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mkv");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let state = state(config(), servers, resolver.clone());
    let app = state.proxy_router(8097);
    let key1 = (
        vane_core::ids::UserIdentity::parse("42").unwrap(),
        PlayKey::new("key1").unwrap(),
    );
    let key2 = (
        vane_core::ids::UserIdentity::parse("42").unwrap(),
        PlayKey::new("key2").unwrap(),
    );
    assert!(state.playback().is_empty());

    // PlaybackInfo listing a managed /p/ source.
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
        state.playback().is_active(&key1),
        "PlaybackInfo records the listed key"
    );
    assert!(!state.playback().is_active(&key2));

    // HLS manifest for the same item (mapping cached by PlaybackInfo).
    let res = app
        .clone()
        .oneshot(stream("/emby/Videos/42/master.m3u8", Some(GOOD), "UA"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(state.playback().is_active(&key1));

    // Direct Play 302.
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
    assert!(state.playback().is_active(&key1));

    // Progressive transcode of a known item.
    let res = app
        .clone()
        .oneshot(stream(
            "/emby/Videos/42/stream?Static=false",
            Some(GOOD),
            "UA",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(state.playback().is_active(&key1));

    // Unknown items record nothing (upstream 404 is passed through).
    let res = app
        .clone()
        .oneshot(stream("/emby/Videos/7/master.m3u8", Some(GOOD), "UA"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(!state.playback().is_active(&key2));
    assert_eq!(state.playback().len(), 1);

    // Every :8097 resolution is P0 by construction…
    assert!(
        resolver
            .calls()
            .await
            .iter()
            .all(|c| c.class == QuotaClass::Playback),
        ":8097 playbacks are always P0"
    );
    // …and the :19798 route now promotes the active key end to end.
    let p_app = state.p_router();
    let mut req = request(Method::GET, "/p/115/42/key1.mkv");
    req.headers_mut()
        .insert(header::USER_AGENT, "Lavf/61.7.100".parse().unwrap());
    let res = p_app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        resolver.calls().await.last().unwrap().class,
        QuotaClass::Playback
    );
    // A key never seen on :8097 stays a background probe.
    resolver.link("key2", "https://cdn.example/key2.mkv");
    let res = p_app
        .oneshot(request(Method::GET, "/p/115/42/key2.mkv"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        resolver.calls().await.last().unwrap().class,
        QuotaClass::Background
    );
}
const DEFAULT_STREAM: &str = "/Videos/42/stream?Static=true";
const MISSING_STREAM: &str = "/Videos/42/stream?Static=true&MediaSourceId=missing";

async fn play_status(app: &axum::Router, uri: &str, token: &str) -> StatusCode {
    app.clone()
        .oneshot(stream(uri, Some(token), "UA"))
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn explicit_oracle_refusals_revoke_only_this_users_warm_grant() {
    use vane_media::ServerKind;
    for kind in [ServerKind::Emby, ServerKind::Jellyfin] {
        let oracle = if kind == ServerKind::Emby {
            "/emby/Items"
        } else {
            "/Items/42"
        };
        for status in [401, 403, 404, 200, 503] {
            let up = MockServer::start().await;
            mount_policy(&up).await;
            let (_, _, mut servers) = two_servers(&up.uri(), &up.uri());
            servers[0].kind = kind;
            let resolver = Arc::new(RecordingResolver::new());
            resolver.link("key1", "https://cdn.example/one");
            let app = state(config(), servers, resolver.clone()).proxy_router(8097);
            let envelope = oracle_json("/media/movie.strm", MANAGED);
            Mock::given(path(oracle))
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    if kind == ServerKind::Emby {
                        &envelope
                    } else {
                        &envelope["Items"][0]
                    },
                ))
                .up_to_n_times(2)
                .mount(&up)
                .await;
            for token in [GOOD, "other"] {
                assert_eq!(
                    play_status(&app, DEFAULT_STREAM, token).await,
                    StatusCode::FOUND
                );
            }
            let (auth_name, auth_value) = vane_media::http::auth_header(kind, GOOD).unwrap();
            Mock::given(path(oracle))
                .and(header(auth_name, auth_value.as_str()))
                .respond_with(
                    ResponseTemplate::new(status)
                        .set_body_json(serde_json::json!({"Items":[],"TotalRecordCount":0})),
                )
                .mount(&up)
                .await;
            let expected = match status {
                200 => StatusCode::NOT_FOUND,
                503 => StatusCode::BAD_GATEWAY,
                _ => StatusCode::from_u16(status).unwrap(),
            };
            assert_eq!(play_status(&app, MISSING_STREAM, GOOD).await, expected);
            let transient = status == 503;
            assert_eq!(
                play_status(&app, DEFAULT_STREAM, GOOD).await,
                if transient {
                    StatusCode::FOUND
                } else {
                    expected
                }
            );
            assert_eq!(
                play_status(&app, DEFAULT_STREAM, "other").await,
                StatusCode::FOUND
            );
            assert_eq!(resolver.calls().await.len(), if transient { 4 } else { 3 });
            assert_eq!(hits(&up, oracle).await, if transient { 3 } else { 4 });
            assert_eq!(hits(&up, "/Videos/42/stream").await, 0);
        }
    }
}

#[tokio::test]
async fn late_permission_success_cannot_restore_a_revoked_grant() {
    let up = MockServer::start().await;
    mount_policy(&up).await;
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/one");
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);
    Mock::given(path("/emby/Items"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(oracle_json("/media/movie.strm", MANAGED))
                .set_delay(Duration::from_millis(250)),
        )
        .up_to_n_times(1)
        .mount(&up)
        .await;
    Mock::given(path("/emby/Items"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&up)
        .await;
    let old = tokio::spawn(
        app.clone()
            .oneshot(stream(DEFAULT_STREAM, Some(GOOD), "UA")),
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while hits(&up, "/emby/Items").await == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        play_status(&app, MISSING_STREAM, GOOD).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(old.await.unwrap().unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        play_status(&app, DEFAULT_STREAM, GOOD).await,
        StatusCode::FORBIDDEN
    );
    assert!(resolver.calls().await.is_empty());
    assert_eq!(hits(&up, "/emby/Items").await, 3);
}

#[tokio::test]
async fn refreshed_grant_replaces_default_and_explicit_sources_together() {
    let explicit = "/Videos/42/stream?Static=true&MediaSourceId=ms1";
    for requested in [DEFAULT_STREAM, explicit] {
        let up = MockServer::start().await;
        mount_policy(&up).await;
        let (_, _, servers) = two_servers(&up.uri(), &up.uri());
        let resolver = Arc::new(RecordingResolver::new());
        resolver.link("key1", "https://cdn.example/one");
        resolver.link("key2", "https://cdn.example/two");
        let app = state(
            vane_proxy::ProxyConfig {
                auth_ttl: Duration::from_millis(80),
                ..config()
            },
            servers,
            resolver.clone(),
        )
        .proxy_router(8097);
        for source in [MANAGED, MANAGED_B] {
            Mock::given(path("/emby/Items"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(oracle_json("/media/movie.strm", source)),
                )
                .up_to_n_times(1)
                .mount(&up)
                .await;
        }
        let mut removed = oracle_json("/media/movie.strm", MANAGED);
        removed["Items"][0]["MediaSources"][0]["Id"] = "ms-new".into();
        Mock::given(path("/emby/Items"))
            .respond_with(ResponseTemplate::new(200).set_body_json(removed))
            .mount(&up)
            .await;
        assert_eq!(play_status(&app, requested, GOOD).await, StatusCode::FOUND);
        tokio::time::sleep(Duration::from_millis(120)).await;
        for uri in [requested, DEFAULT_STREAM, explicit] {
            assert_eq!(play_status(&app, uri, GOOD).await, StatusCode::FOUND);
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        for _ in 0..2 {
            assert_eq!(
                play_status(&app, explicit, GOOD).await,
                StatusCode::NOT_FOUND
            );
        }
        assert_eq!(hits(&up, "/Videos/42/stream").await, 0);
        assert_eq!(
            resolver
                .calls()
                .await
                .iter()
                .map(|c| c.play_key.as_str())
                .collect::<Vec<_>>(),
            ["key1", "key2", "key2", "key2"]
        );
    }
}

#[tokio::test]
async fn playback_hints_and_other_users_never_replace_authorized_sources() {
    let up = MockServer::start().await;
    mount_policy(&up).await;
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/one");
    resolver.link("key2", "https://cdn.example/two");
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);
    for (token, source) in [(GOOD, MANAGED), ("other", MANAGED_B)] {
        Mock::given(path("/emby/Items"))
            .and(header("X-Emby-Token", token))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(oracle_json("/media/movie.strm", source)),
            )
            .expect(1)
            .mount(&up)
            .await;
        assert_eq!(
            play_status(&app, DEFAULT_STREAM, token).await,
            StatusCode::FOUND
        );
    }
    Mock::given(path("/Items/42/PlaybackInfo"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"MediaSources":[{"Id":"ms1","Path":MANAGED_B}]})),
        )
        .mount(&up)
        .await;
    assert_eq!(
        play_status(&app, "/Items/42/PlaybackInfo", GOOD).await,
        StatusCode::OK
    );
    for token in [GOOD, "other"] {
        for uri in [
            DEFAULT_STREAM,
            "/Videos/42/stream?Static=true&MediaSourceId=ms1",
        ] {
            assert_eq!(play_status(&app, uri, token).await, StatusCode::FOUND);
        }
    }
    assert_eq!(
        resolver
            .calls()
            .await
            .iter()
            .map(|c| c.play_key.as_str())
            .collect::<Vec<_>>(),
        ["key1", "key2", "key1", "key1", "key2", "key2"]
    );
}

#[tokio::test]
async fn older_lookup_cannot_replace_a_newer_source_snapshot() {
    let up = MockServer::start().await;
    mount_policy(&up).await;
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/one");
    resolver.link("key2", "https://cdn.example/two");
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);
    for (source, delay) in [(MANAGED, 250), (MANAGED_B, 0)] {
        Mock::given(path("/emby/Items"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(oracle_json("/media/movie.strm", source))
                    .set_delay(Duration::from_millis(delay)),
            )
            .up_to_n_times(1)
            .mount(&up)
            .await;
    }
    let old = tokio::spawn(
        app.clone()
            .oneshot(stream(DEFAULT_STREAM, Some(GOOD), "UA")),
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while hits(&up, "/emby/Items").await == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        play_status(&app, DEFAULT_STREAM, GOOD).await,
        StatusCode::FOUND
    );
    assert_eq!(old.await.unwrap().unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        play_status(&app, DEFAULT_STREAM, GOOD).await,
        StatusCode::FOUND
    );
    assert_eq!(
        resolver
            .calls()
            .await
            .iter()
            .map(|c| c.play_key.as_str())
            .collect::<Vec<_>>(),
        ["key2", "key2"]
    );
}

fn with_upgrade(mut req: Request<Body>, complete: bool) -> Request<Body> {
    let headers = req.headers_mut();
    headers.insert(header::SEC_WEBSOCKET_VERSION, "13".parse().unwrap());
    if complete {
        headers.insert(header::UPGRADE, "websocket".parse().unwrap());
        headers.insert(header::CONNECTION, "Upgrade".parse().unwrap());
        headers.insert(
            header::SEC_WEBSOCKET_KEY,
            "dGhlIHNhbXBsZSBub25jZQ==".parse().unwrap(),
        );
    }
    req
}

#[tokio::test]
async fn websocket_headers_cannot_change_stream_download_or_preflight_authorization() {
    let up = MockServer::start().await;
    mount_common(&up).await;
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let resolver = Arc::new(RecordingResolver::new());
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);
    for uri in [
        DEFAULT_STREAM,
        "/emby/Videos/42/original.mkv",
        "/Items/42/Download",
    ] {
        for complete in [false, true] {
            for method in [Method::GET, Method::HEAD, Method::OPTIONS] {
                for token in [None, Some("denied")] {
                    let mut req = with_upgrade(stream(uri, token, "UA"), complete);
                    *req.method_mut() = method.clone();
                    let res = app.clone().oneshot(req).await.unwrap();
                    let expected = if method == Method::OPTIONS {
                        StatusCode::NO_CONTENT
                    } else if token.is_none() {
                        StatusCode::UNAUTHORIZED
                    } else {
                        StatusCode::NOT_FOUND
                    };
                    assert_eq!(res.status(), expected);
                    assert!(!body(res).await.contains("upstream-bytes"));
                }
            }
        }
    }
    assert!(resolver.calls().await.is_empty());
    assert!(
        up.received_requests().await.unwrap().iter().all(
            |req| req.url.path() == "/emby/Items" && !req.headers.contains_key(header::UPGRADE)
        )
    );
    for uri in [
        "/emby/Videos/42/stream?Static=false",
        "/emby/Videos/42/master.m3u8",
    ] {
        let res = app
            .clone()
            .oneshot(with_upgrade(stream(uri, Some(GOOD), "UA"), true))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }
    assert!(
        up.received_requests()
            .await
            .unwrap()
            .iter()
            .all(|req| !req.headers.contains_key(header::UPGRADE))
    );
}

#[tokio::test]
async fn websocket_handshake_does_not_relay_unexpected_success_bodies() {
    let up = MockServer::start().await;
    Mock::given(path("/socket"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ordinary bytes"))
        .expect(1)
        .mount(&up)
        .await;
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, Arc::new(RecordingResolver::new())).proxy_router(8097);
    let res = app
        .oneshot(with_upgrade(stream("/socket", None, "UA"), true))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    assert!(!body(res).await.contains("ordinary bytes"));
}

#[tokio::test]
async fn oversized_valid_json_cannot_authorize_or_seed_playback_activity() {
    let up = MockServer::start().await;
    mount_policy(&up).await;
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/one");
    let state = state(config(), servers, resolver.clone());
    let app = state.proxy_router(8097);
    let envelope = oracle_json("/media/movie.strm", MANAGED);
    let mut oversized = serde_json::to_vec(&envelope["Items"][0]).unwrap();
    oversized.resize(8 * 1024 * 1024 + 1, b' ');
    Mock::given(path("/Items/42/PlaybackInfo"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(oversized))
        .mount(&up)
        .await;
    assert_eq!(
        play_status(&app, "/Items/42/PlaybackInfo", GOOD).await,
        StatusCode::BAD_GATEWAY
    );
    assert!(state.playback().is_empty());
    for extra in [1, 0] {
        let mut response = serde_json::to_vec(&envelope).unwrap();
        response.resize(4 * 1024 * 1024 + extra, b' ');
        Mock::given(path("/emby/Items"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(response))
            .up_to_n_times(1)
            .mount(&up)
            .await;
    }
    assert_eq!(
        play_status(&app, DEFAULT_STREAM, GOOD).await,
        StatusCode::BAD_GATEWAY
    );
    assert!(resolver.calls().await.is_empty());
    assert!(state.playback().is_empty());
    assert_eq!(
        play_status(&app, DEFAULT_STREAM, GOOD).await,
        StatusCode::FOUND
    );
    assert_eq!(hits(&up, "/emby/Items").await, 2);
    assert_eq!(resolver.calls().await.len(), 1);
}

#[tokio::test]
async fn action_policy_enforces_play_and_download_matrix_and_respects_short_cache_ttl() {
    use serde_json::json;
    use vane_media::ServerKind;
    for kind in [ServerKind::Emby, ServerKind::Jellyfin] {
        let up = MockServer::start().await;
        let (item, user) = if kind == ServerKind::Emby {
            mount_emby_session(&up, Some("client")).await;
            ("/emby/Items", "/emby/Users/client")
        } else {
            ("/Items/42", "/Users/Me")
        };
        let envelope = oracle_json("/media/movies/Movie.strm", MANAGED);
        let (auth_name, auth_value) = vane_media::http::auth_header(kind, GOOD).unwrap();
        Mock::given(path(item))
            .and(header(auth_name, auth_value.as_str()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(if kind == ServerKind::Emby {
                    &envelope
                } else {
                    &envelope["Items"][0]
                }),
            )
            .mount(&up)
            .await;
        let resolver = Arc::new(RecordingResolver::new());
        resolver.link("key1", "https://cdn.example/signed");
        let states = [0, 1].map(|_| {
            let (_, _, mut servers) = two_servers(&up.uri(), &up.uri());
            servers[0].kind = kind;
            state(config(), servers, resolver.clone())
        });
        let nodes = states.each_ref().map(|s| s.proxy_router(8097));
        let download = "/Items/42/Download?UserId=administrator";
        let mut successful = 0;
        for (policy, play_status, download_status, cacheable) in [
            (
                json!({"IsDisabled":false,"EnableMediaPlayback":false,"EnableContentDownloading":true}),
                403,
                302,
                true,
            ),
            (
                json!({"IsDisabled":false,"EnableMediaPlayback":true,"EnableContentDownloading":false}),
                302,
                403,
                true,
            ),
            (
                json!({"IsDisabled":false,"EnableMediaPlayback":true,"EnableContentDownloading":true}),
                302,
                302,
                true,
            ),
            (
                json!({"IsDisabled":true,"EnableMediaPlayback":true,"EnableContentDownloading":true}),
                403,
                403,
                false,
            ),
            (json!({"IsDisabled":false}), 403, 403, false),
            (json!(null), 403, 403, false),
            (
                json!({"IsDisabled":false,"EnableMediaPlayback":"true"}),
                502,
                502,
                false,
            ),
        ] {
            for s in &states {
                s.set_config(config());
            }
            let expected_hits = if cacheable { 2 } else { 8 };
            let (auth_name, auth_value) = vane_media::http::auth_header(kind, GOOD).unwrap();
            Mock::given(method("GET"))
                .and(path(user))
                .and(header(auth_name, auth_value.as_str()))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"Id":"client","Policy":policy})),
                )
                .up_to_n_times(expected_hits)
                .mount(&up)
                .await;
            let before_user_hits = hits(&up, user).await;
            for app in &nodes {
                for (url, expected) in [(DEFAULT_STREAM, play_status), (download, download_status)]
                {
                    for method in [Method::GET, Method::HEAD] {
                        let mut req = stream(url, Some(GOOD), "UA");
                        *req.method_mut() = method;
                        let response = app.clone().oneshot(req).await.unwrap();
                        assert_eq!(response.status().as_u16(), expected, "{url} {policy}");
                        assert_eq!(
                            response.headers().contains_key(header::LOCATION),
                            expected == 302
                        );
                        successful += usize::from(expected == 302);
                        assert_eq!(resolver.calls().await.len(), successful);
                    }
                }
            }
            assert_eq!(
                hits(&up, user).await - before_user_hits,
                expected_hits as usize,
                "active policies hit cache once per node; disabled/invalid policies are never cached"
            );
        }
        for sent in up
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == user)
        {
            assert!(sent.url.query().is_none());
            if kind == ServerKind::Jellyfin {
                assert_eq!(
                    sent.headers.get(header::AUTHORIZATION).unwrap(),
                    &format!("MediaBrowser Token=\"{GOOD}\"")
                );
                assert!(!sent.headers.contains_key("x-emby-token"));
            } else {
                assert_eq!(sent.headers.get("x-emby-token").unwrap(), GOOD);
                assert!(!sent.headers.contains_key(header::AUTHORIZATION));
            }
        }
    }
}

#[tokio::test]
async fn jellyfin_rejects_tokens_with_quote_injection_before_upstream() {
    let up = MockServer::start().await;
    let resolver = Arc::new(RecordingResolver::new());
    let t1 = TaskId::generate();
    let jf = server_with_kind(
        9,
        ServerSpec {
            host: Some("jf.media"),
            port: None,
            upstream: up.uri(),
            scope: vec![t1],
            prefixes: vec![],
        },
        vane_media::ServerKind::Jellyfin,
    );
    let app = state(config(), vec![jf], resolver.clone()).proxy_router(8097);
    let mut req = stream(
        "/Videos/42/stream?Static=true&api_key=good%22%2C%20UserId%3D%22admin",
        None,
        "UA",
    );
    req.headers_mut()
        .insert(header::HOST, "jf.media".parse().unwrap());
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(up.received_requests().await.unwrap().is_empty());
    assert!(resolver.calls().await.is_empty());
}

#[tokio::test]
async fn user_policy_cache_expires_after_ttl_and_never_caches_revocation() {
    let up = MockServer::start().await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/signed");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let mut cfg = config();
    cfg.auth_ttl = Duration::from_millis(80);
    let app = state(cfg, servers, resolver.clone()).proxy_router(8097);
    Mock::given(path("/emby/Items"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(oracle_json("/media/movies/Movie.strm", MANAGED)),
        )
        .mount(&up)
        .await;
    mount_emby_session(&up, Some("client")).await;
    Mock::given(path("/emby/Users/client"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "Id": "client",
            "Policy": {"IsDisabled": false, "EnableMediaPlayback": true, "EnableContentDownloading": false}
        })))
        .up_to_n_times(1)
        .mount(&up)
        .await;
    Mock::given(path("/emby/Users/client"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&up)
        .await;
    // Repeated Play and Download within TTL reuse the cached user policy result.
    assert_eq!(
        play_status(&app, DEFAULT_STREAM, GOOD).await,
        StatusCode::FOUND
    );
    assert_eq!(
        play_status(&app, DEFAULT_STREAM, GOOD).await,
        StatusCode::FOUND
    );
    assert_eq!(
        play_status(&app, "/Items/42/Download", GOOD).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(hits(&up, "/emby/Users/client").await, 1);
    // After TTL expires, upstream revocation takes effect immediately.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        play_status(&app, DEFAULT_STREAM, GOOD).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(hits(&up, "/emby/Users/client").await, 2);
}

#[tokio::test]
async fn emby_api_key_session_without_user_id_is_refused() {
    let up = MockServer::start().await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/signed");
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let app = state(config(), servers, resolver.clone()).proxy_router(8097);
    Mock::given(path("/emby/Items"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(oracle_json("/media/movies/Movie.strm", MANAGED)),
        )
        .mount(&up)
        .await;
    mount_emby_session(&up, None).await;
    assert_eq!(
        play_status(&app, DEFAULT_STREAM, GOOD).await,
        StatusCode::FORBIDDEN
    );
    assert!(resolver.calls().await.is_empty());
}

#[tokio::test]
async fn slow_action_success_cannot_issue_a_link_after_newer_refusal() {
    for during_resolution in [false, true] {
        let up = MockServer::start().await;
        let resolver = Arc::new(RecordingResolver::new());
        resolver.link("key1", "https://cdn.example/old");
        let (_, _, servers) = two_servers(&up.uri(), &up.uri());
        let mut cfg = config();
        if during_resolution {
            cfg.auth_ttl = Duration::from_millis(40);
        }
        let app = state(cfg, servers, resolver.clone()).proxy_router(8097);
        Mock::given(path("/emby/Items"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(oracle_json("/media/movies/Movie.strm", MANAGED)),
            )
            .mount(&up)
            .await;
        mount_emby_session(&up, Some("client")).await;
        let policy = "/emby/Users/client";
        Mock::given(path(policy)).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"Id":"client","Policy":{"IsDisabled":false,"EnableMediaPlayback":true}})).set_delay(if during_resolution { Duration::ZERO } else { Duration::from_millis(300) })).up_to_n_times(1).mount(&up).await;
        Mock::given(path(policy))
            .respond_with(ResponseTemplate::new(403))
            .mount(&up)
            .await;
        let gate = resolver.calls.lock().await;
        let slow = tokio::spawn(
            app.clone()
                .oneshot(stream(DEFAULT_STREAM, Some(GOOD), "UA")),
        );
        tokio::time::timeout(Duration::from_secs(2), async {
            while hits(&up, policy).await == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        if during_resolution {
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        assert_eq!(
            play_status(&app, DEFAULT_STREAM, GOOD).await,
            StatusCode::FORBIDDEN
        );
        drop(gate);
        assert_eq!(slow.await.unwrap().unwrap().status(), StatusCode::FORBIDDEN);
        if !during_resolution {
            assert!(resolver.calls().await.is_empty());
        }
    }
}

#[tokio::test]
async fn invalid_managed_sources_never_resolve_or_fall_back_to_the_origin() {
    for (source, expected) in [
        (
            "http://vane.lan:19798/p/115/key1.mkv",
            StatusCode::NOT_FOUND,
        ),
        (
            "http://vane.lan:19798/p/115/42/vane_0123456789abcdef0123456789abcdef.mkv",
            StatusCode::NOT_FOUND,
        ),
        (MANAGED, StatusCode::FOUND),
    ] {
        let up = MockServer::start().await;
        mount_policy(&up).await;
        Mock::given(path("/emby/Items"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(oracle_json("/media/movies/Movie.strm", source)),
            )
            .mount(&up)
            .await;
        let resolver = Arc::new(RecordingResolver::new());
        resolver.link("key1", "https://cdn.example/movie.mkv");
        let (_, _, servers) = two_servers(&up.uri(), &up.uri());
        let app = state(config(), servers, resolver.clone()).proxy_router(8097);
        let res = app
            .oneshot(stream(
                "/emby/Videos/42/stream?Static=true",
                Some(GOOD),
                "Player",
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), expected);
        assert_eq!(
            resolver.calls().await.len(),
            usize::from(expected == StatusCode::FOUND)
        );
        assert_eq!(hits(&up, "/emby/Videos/42/stream").await, 0);
    }
}

#[tokio::test]
async fn accepted_reports_renew_only_known_items_without_diagnostics() {
    let up = MockServer::start().await;
    Mock::given(path("/emby/Items/42/PlaybackInfo"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"MediaSources":[{"Id":"ms1","Path":MANAGED}]})),
        )
        .mount(&up)
        .await;
    for (endpoint, code) in [
        ("Playing", 204),
        ("Playing/Progress", 204),
        ("Playing/Stopped", 204),
    ] {
        Mock::given(path(format!("/emby/Sessions/{endpoint}")))
            .and(method("POST"))
            .and(header("X-Emby-Token", GOOD))
            .respond_with(ResponseTemplate::new(code))
            .mount(&up)
            .await;
    }
    let (_, _, servers) = two_servers(&up.uri(), &up.uri());
    let id = servers[0].id;
    let state = state(config(), servers, Arc::new(RecordingResolver::new()));
    let app = state.proxy_router(8097);
    let key = (
        vane_core::ids::UserIdentity::parse("42").unwrap(),
        PlayKey::new("key1").unwrap(),
    );
    let res = app
        .clone()
        .oneshot(stream("/emby/Items/42/PlaybackInfo", Some(GOOD), "UA"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(state.playback().is_active(&key));
    for (endpoint, item, token, expected) in [
        ("Playing/Stopped", "42", GOOD, false),
        ("Playing/Progress", "99", GOOD, false),
        ("Playing/Progress", "42", "bad", false),
        ("Playing", "42", GOOD, true),
        ("Playing/Progress", "42", GOOD, true),
    ] {
        // Expire activity deterministically, retaining the separately cached mapping.
        assert!(
            !state
                .playback()
                .is_active_at(&key, std::time::Instant::now() + Duration::from_secs(3600))
        );
        let data =
            serde_json::json!({"ItemId":item,"PositionTicks":123,"Path":MANAGED_B}).to_string();
        let req = Request::post(format!("/emby/Sessions/{endpoint}"))
            .header("Host", "a.media")
            .header("X-Emby-Token", token)
            .header("Content-Length", data.len())
            .body(Body::from(data.clone()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status().is_success(), token == GOOD);
        assert_eq!(
            up.received_requests().await.unwrap().last().unwrap().body,
            data.as_bytes()
        );
        assert_eq!(state.playback().is_active(&key), expected);
        assert_eq!(state.playback().busy(id, "42", &key), expected);
    }
}
