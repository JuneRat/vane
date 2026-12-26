#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `:19798` — `/p/{driver}/{user_id}/{segment}` resolver entry point.
//!
//! Test-only crate: fixtures and helpers outside `#[test]` may `unwrap()`.

mod common;

use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use common::*;
use tower::ServiceExt;
use vane_core::enums::QuotaClass;
use vane_core::ids::PlayKey;
use vane_proxy::{ResolveError, ServerTable};

#[test]
fn older_routing_revision_cannot_replace_a_newer_snapshot() {
    let resolver = Arc::new(RecordingResolver::new());
    let state = state(config(), vec![], resolver);
    assert!(state.set_snapshot_versioned(config(), ServerTable::new(vec![]), 20));
    let stale = server(
        1,
        ServerSpec {
            host: Some("stale.media"),
            port: None,
            upstream: "http://stale-upstream".to_owned(),
            scope: vec![],
            prefixes: vec![],
        },
    );
    assert!(!state.set_snapshot_versioned(config(), ServerTable::new(vec![stale]), 19));
    assert_eq!(state.snapshot().config_revision, 20);
    assert!(state.servers().servers().is_empty());
}

#[test]
fn rejected_snapshot_does_not_discard_active_usage_counters() {
    let resolver = Arc::new(RecordingResolver::new());
    let current = server(
        1,
        ServerSpec {
            host: Some("media.current"),
            port: None,
            upstream: "http://upstream.current".to_owned(),
            scope: vec![],
            prefixes: vec![],
        },
    );
    let id = current.id;
    let state = state(config(), vec![], resolver);
    assert!(state.set_snapshot_versioned(config(), ServerTable::new(vec![current]), 20));
    state
        .usage()
        .record(id, None, vane_proxy::usage::Action::Redirect);
    let before = state.usage().rows();
    assert_eq!(before.len(), 1);
    assert!(!state.set_snapshot_versioned(config(), ServerTable::new(vec![]), 19));
    let after = state.usage().rows();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].server_id, before[0].server_id);
    assert_eq!(after[0].redirects, "1");
}

fn get(uri: &str) -> Request<Body> {
    let mut req = request(axum::http::Method::GET, uri);
    req.headers_mut()
        .insert(header::USER_AGENT, "Lavf/61.7.100".parse().unwrap());
    req
}

#[tokio::test]
async fn shared_scope_resolves_with_ua_and_client_ip() {
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link(
        "dtctprlmfkl4exiok",
        "https://cdnfhnfile.115cdn.net/x.mkv?t=1",
    );
    let state = state(config(), vec![], resolver.clone());
    let app = state.p_router();

    let res = app
        .clone()
        .oneshot(get("/p/115/42/dtctprlmfkl4exiok.mkv"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        res.headers().get(header::LOCATION).unwrap(),
        "https://cdnfhnfile.115cdn.net/x.mkv?t=1"
    );
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "private, no-store"
    );
    assert_eq!(res.headers().get(header::VARY).unwrap(), "user-agent");

    let calls = resolver.calls().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].play_key, "dtctprlmfkl4exiok");
    assert_eq!(
        calls[0].ua, "Lavf/61.7.100",
        "UA is forwarded byte-for-byte"
    );
    assert_eq!(calls[0].client_ip, Some("127.0.0.1".parse().unwrap()));
    assert_eq!(
        calls[0].class,
        QuotaClass::Background,
        "an unknown key is a background probe"
    );

    // Bare keys are invalid. HEAD with a complete URL behaves like GET.
    let res = app
        .clone()
        .oneshot(get("/p/115/42/dtctprlmfkl4exiok"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = app
        .oneshot(request(
            axum::http::Method::HEAD,
            "/p/115/42/dtctprlmfkl4exiok.mkv",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
}

#[tokio::test]
async fn rejects_bad_paths_methods_and_unsafe_locations() {
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("loop", "http://127.0.0.1:8096/x");
    resolver.link("bad", "ftp://cdn/x");
    resolver.fail("throttled", ResolveError::RateLimited);
    resolver.fail("down", ResolveError::Upstream("boom".into()));
    let state = state(config(), vec![], resolver.clone());
    let app = state.p_router();

    for path in [
        "/api/115/x.mkv",
        "/p/115/abc.mkv",
        "/p/115/42/vane_0123456789abcdeffedcba9876543210.mkv",
        "/p/115/42/abc.mkv?x=1",
        "/p/115/42/a.b.mkv",
        "/p/123/x.mkv",
        "/p/115",
        "/p/115/42/",
        "/p/115/42/中文.mkv",
        "/p/115/42/abc.MKV",
    ] {
        let res = app.clone().oneshot(get(path)).await.unwrap();
        assert_eq!(
            res.status(),
            StatusCode::NOT_FOUND,
            "{path} must be rejected before the resolver"
        );
    }
    let res = app
        .clone()
        .oneshot(request(
            axum::http::Method::POST,
            "/p/115/42/dtctprlmfkl4exiok.mkv",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(res.headers().get(header::ALLOW).unwrap(), "GET, HEAD");
    assert!(resolver.calls().await.is_empty());

    let res = app
        .clone()
        .oneshot(get("/p/115/42/loop.mkv"))
        .await
        .unwrap();
    assert_eq!(
        res.status(),
        StatusCode::BAD_GATEWAY,
        "loopback Location is refused"
    );
    let res = app.clone().oneshot(get("/p/115/42/bad.mkv")).await.unwrap();
    assert_eq!(
        res.status(),
        StatusCode::BAD_GATEWAY,
        "non-http scheme is refused"
    );
    let res = app
        .clone()
        .oneshot(get("/p/115/42/throttled.mkv"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let res = app
        .clone()
        .oneshot(get("/p/115/42/down.mkv"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    let res = app.oneshot(get("/p/115/42/missing.mkv")).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(
        res.headers()
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("no-store")
    );
}

#[tokio::test]
async fn error_responses_keep_their_status_when_the_message_is_undisplayable() {
    let resolver = Arc::new(RecordingResolver::new());
    resolver.fail(
        "crlf",
        ResolveError::Upstream("boom\r\nLocation: http://127.0.0.1/\n中文".into()),
    );
    resolver.link("loop6", "http://[::ffff:127.0.0.1]/x");
    let state = state(config(), vec![], resolver);
    let app = state.p_router();

    let res = app
        .clone()
        .oneshot(get("/p/115/42/crlf.mkv"))
        .await
        .unwrap();
    assert_eq!(
        res.status(),
        StatusCode::BAD_GATEWAY,
        "a header that cannot be built must never degrade the error into 200"
    );
    let hdr = res
        .headers()
        .get("x-vane-error")
        .map(|v| v.to_str().unwrap());
    if let Some(h) = hdr {
        assert!(
            !h.contains('\r') && !h.contains('\n') && h.is_ascii(),
            "{h:?}"
        );
    }
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );

    // IPv4-mapped IPv6 literals are checked as the IPv4 address they denote.
    let res = app.oneshot(get("/p/115/42/loop6.mkv")).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn lavf_lookups_are_promoted_to_p0_only_while_the_key_is_active() {
    // §5.3: the media server's ffmpeg is P0 while :8097 has seen the key
    // recently, and a plain background probe (P2) otherwise.
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("watched", "https://cdn/w.mkv");
    resolver.link("idle", "https://cdn/i.mkv");
    let state = state(config(), vec![], resolver.clone());
    let app = state.p_router();

    let res = app
        .clone()
        .oneshot(get("/p/115/42/watched.mkv"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        resolver.calls().await[0].class,
        QuotaClass::Background,
        "nothing seen on :8097 yet"
    );

    state.playback().record(&(
        vane_core::ids::UserIdentity::parse("43").unwrap(),
        PlayKey::new("watched").unwrap(),
    ));
    assert!(!state.playback().is_active(&(
        vane_core::ids::UserIdentity::parse("42").unwrap(),
        PlayKey::new("watched").unwrap()
    )));
    // :8097 sights the key (a PlaybackInfo, a 302 or an HLS segment) — the
    // very next /p/ lookup for it ranks as playback.
    state.playback().record(&(
        vane_core::ids::UserIdentity::parse("42").unwrap(),
        PlayKey::new("watched").unwrap(),
    ));
    let res = app
        .clone()
        .oneshot(get("/p/115/42/watched.mkv"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    let res = app.oneshot(get("/p/115/42/idle.mkv")).await.unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    let calls = resolver.calls().await;
    assert_eq!(calls[1].class, QuotaClass::Playback, "active key → P0");
    assert_eq!(calls[2].class, QuotaClass::Background, "other keys stay P2");
    // A :19798 lookup never records by itself: a background probe cannot
    // promote itself into the window.
    assert!(
        state.playback().is_empty()
            || !state.playback().is_active(&(
                vane_core::ids::UserIdentity::parse("42").unwrap(),
                PlayKey::new("idle").unwrap()
            ))
    );
}

#[tokio::test]
async fn both_listeners_require_the_direct_peer_and_recheck_networks() {
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("origin", "https://cdn.example/one");
    let state = state(config(), vec![], resolver.clone());
    use vane_core::isolation::ResolverMode;
    for router in [state.p_router(), state.p_routes_embedded()] {
        state.set_config(config());
        let req = |ip: &str| {
            let mut r = get("/p/115/42/origin.mkv");
            r.extensions_mut().insert(axum::extract::ConnectInfo(
                ip.parse::<std::net::SocketAddr>().unwrap(),
            ));
            r
        };
        let peer = "192.168.1.41:12000";
        let mut unknown = req(peer);
        unknown
            .extensions_mut()
            .remove::<axum::extract::ConnectInfo<std::net::SocketAddr>>();
        assert_eq!(router.clone().oneshot(unknown).await.unwrap().status(), 404);
        for ip in [
            peer,
            "172.18.0.3:8080",
            "10.0.0.10:8096",
            "[fd00::1]:80",
            "[::ffff:10.1.1.2]:80",
        ] {
            assert_eq!(router.clone().oneshot(req(ip)).await.unwrap().status(), 302);
        }
        for ip in ["8.8.8.8:80", "[2001:db8::1]:80", "[::ffff:8.8.8.8]:80"] {
            assert_eq!(router.clone().oneshot(req(ip)).await.unwrap().status(), 404);
        }
        let mut forwarded = req(peer);
        forwarded
            .headers_mut()
            .insert("x-forwarded-host", "nas".parse().unwrap());
        assert_eq!(
            router.clone().oneshot(forwarded).await.unwrap().status(),
            404
        );
        let mut cfg = config();
        cfg.trusted_proxy_hops = 1;
        cfg.resolver_mode = ResolverMode::Allowlist;
        cfg.resolver_sources =
            vec![vane_core::isolation::ResolverCidr::new("192.168.1.41/32").unwrap()];
        state.set_config(cfg);
        for addr in [peer, "[::ffff:192.168.1.41]:1234", "[::1]:1234"] {
            assert_eq!(
                router.clone().oneshot(req(addr)).await.unwrap().status(),
                302
            );
        }
        for addr in ["192.168.1.42:22", "8.8.8.8:22"] {
            assert_eq!(
                router.clone().oneshot(req(addr)).await.unwrap().status(),
                404
            );
        }
        for header in [
            "forwarded",
            "x-real-ip",
            "x-forwarded-for",
            "cf-connecting-ip",
        ] {
            let mut forged = req(peer);
            forged
                .headers_mut()
                .insert(header, "127.0.0.1".parse().unwrap());
            assert_eq!(router.clone().oneshot(forged).await.unwrap().status(), 404);
        }
        let mut local = config();
        local.resolver_mode = ResolverMode::Loopback;
        state.set_config(local);
        assert_eq!(
            router
                .clone()
                .oneshot(req("127.0.0.1:80"))
                .await
                .unwrap()
                .status(),
            302
        );
        assert_eq!(router.oneshot(req(peer)).await.unwrap().status(), 404);
    }
    assert_eq!(resolver.calls().await.len(), 18);
}

#[tokio::test]
async fn tightening_access_while_resolving_withholds_the_redirect() {
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("origin", "https://cdn.example/one");
    let state = state(config(), vec![], resolver.clone());
    let mut request = get("/p/115/42/origin.mkv");
    request.extensions_mut().insert(axum::extract::ConnectInfo(
        "172.18.0.3:8096".parse::<std::net::SocketAddr>().unwrap(),
    ));
    // Block the resolver after the first source check, without sleeping.
    let blocked = resolver.calls.lock().await;
    let (result, ()) = tokio::join!(
        biased;
        state.p_routes_embedded().oneshot(request),
        async {
            let mut cfg = config();
            cfg.resolver_mode = vane_core::isolation::ResolverMode::Loopback;
            state.set_config(cfg);
            drop(blocked);
        }
    );
    let response = result.unwrap();
    assert_eq!(resolver.calls().await.len(), 1);
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(!response.headers().contains_key(header::LOCATION));
}
