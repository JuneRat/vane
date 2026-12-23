#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `:19798` — `/p/{driver}/{user_id}/{segment}` resolver entry point.
//!
//! Test-only crate: fixtures and helpers outside `#[test]` may `unwrap()`.

mod common;

use std::{collections::HashSet, sync::Arc};

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use common::*;
use tower::ServiceExt;
use vane_core::enums::QuotaClass;
use vane_core::ids::{MediaServerId, PlayKey, TaskId};
use vane_proxy::{PRouteScope, ResolveError, ServerTable};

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
            roots: vec![],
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
            roots: vec![],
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
    let app = state.p_router(PRouteScope::Shared);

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
    assert_eq!(calls[0].allowed, None, "shared mode passes no task filter");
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
async fn server_scope_passes_the_task_set_and_rejects_unknown_servers() {
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("k1", "https://cdn/x.mkv");
    let t1 = TaskId::generate();
    let srv = server(
        1,
        ServerSpec {
            host: Some("a.media"),
            port: None,
            upstream: "http://up".to_owned(),
            scope: vec![t1],
            roots: vec![(t1, "/media")],
            prefixes: vec![],
        },
    );
    let state = state(config(), vec![srv], resolver.clone());

    let app = state.p_router(PRouteScope::Server(MediaServerId::from_uuid(
        uuid::Uuid::from_u128(1),
    )));
    let res = app.oneshot(get("/p/115/42/k1.mkv")).await.unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    let calls = resolver.calls().await;
    assert_eq!(
        calls[0].allowed,
        Some(HashSet::from([t1])),
        "strict mode scopes to the server's task set"
    );

    let unknown = MediaServerId::generate();
    let app = state.p_router(PRouteScope::Server(unknown));
    let res = app.oneshot(get("/p/115/42/k1.mkv")).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        resolver.calls().await.len(),
        1,
        "unknown scope never reaches the resolver"
    );
}

#[tokio::test]
async fn rejects_bad_paths_methods_and_unsafe_locations() {
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("loop", "http://127.0.0.1:8096/x");
    resolver.link("bad", "ftp://cdn/x");
    resolver.fail("throttled", ResolveError::RateLimited);
    resolver.fail("down", ResolveError::Upstream("boom".into()));
    let state = state(config(), vec![], resolver.clone());
    let app = state.p_router(PRouteScope::Shared);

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
    let app = state.p_router(PRouteScope::Shared);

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
    let app = state.p_router(PRouteScope::Shared);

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

    // :8097 sights the key (a PlaybackInfo, a 302 or an HLS segment) — the
    // very next /p/ lookup for it ranks as playback.
    state.playback().record(&PlayKey::new("watched").unwrap());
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
        state.playback().is_empty() || !state.playback().is_active(&PlayKey::new("idle").unwrap())
    );
}

fn isolation_request(host: Option<&str>, ip: &str) -> Request<Body> {
    let mut req = get("/p/115/42/scoped.mkv");
    if let Some(host) = host {
        req.headers_mut()
            .insert(header::HOST, host.parse().unwrap());
    }
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::new(
            ip.parse().unwrap(),
            12345,
        )));
    req
}

fn isolated_server(
    id: u8,
    host: Option<&str>,
    cidrs: &[&str],
    tasks: Vec<TaskId>,
) -> vane_proxy::MediaServerRoute {
    let mut route = server(
        id,
        ServerSpec {
            host: Some("media"),
            port: None,
            upstream: "http://up".into(),
            scope: tasks,
            roots: vec![],
            prefixes: vec![],
        },
    );
    route.resolver_host = host.map(str::to_owned);
    route.resolver_allow_cidrs = cidrs
        .iter()
        .map(|raw| vane_core::isolation::ResolverCidr::new(raw).unwrap())
        .collect::<Vec<_>>()
        .into();
    route
}

#[tokio::test]
async fn strict_resolver_matches_hosts_and_cidrs_and_refuses_forged_or_ambiguous_sources() {
    use vane_core::config::ResolverIsolationMode;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("scoped", "https://cdn/x");
    let a = TaskId::generate();
    let b = TaskId::generate();
    let routes = vec![
        isolated_server(
            1,
            Some("a.internal"),
            &["10.1.0.0/24", "2001:db8:1::/64"],
            vec![a],
        ),
        isolated_server(2, Some("b.internal"), &["10.1.0.128/25"], vec![b]),
        isolated_server(3, Some("host.only"), &[], vec![b]),
        isolated_server(4, Some("unbound.internal"), &[], vec![]),
    ];
    let mut cfg = config();
    cfg.resolver_isolation_mode = ResolverIsolationMode::Strict;
    let state = state(cfg, routes, resolver.clone());
    let app = state.p_router(PRouteScope::Configured);
    for (host, ip, expected) in [
        (Some("A.INTERNAL:19798"), "10.1.0.200", Some(a)),
        (Some("b.internal"), "10.1.0.200", Some(b)),
        (Some("a.internal"), "10.9.0.1", None),
        (Some("b.internal"), "10.1.0.1", None), // Must not fall back to A's CIDR.
        (Some("host.only"), "203.0.113.1", Some(b)),
        (Some("other.host"), "10.1.0.1", Some(a)),
        (None, "10.1.0.200", None), // Overlap is ambiguous.
        (Some("other.host"), "10.1.0.200", None),
        (None, "203.0.113.1", None),
        (None, "2001:db8:1::42", Some(a)),
        (None, "::ffff:10.1.0.1", Some(a)),
        (Some("unbound.internal"), "10.1.0.1", None),
    ] {
        let before = resolver.calls().await.len();
        let res = app
            .clone()
            .oneshot(isolation_request(host, ip))
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            if expected.is_some() {
                StatusCode::FOUND
            } else {
                StatusCode::NOT_FOUND
            },
            "{host:?} {ip}"
        );
        let calls = resolver.calls().await;
        if let Some(task) = expected {
            assert_eq!(calls.last().unwrap().allowed, Some(HashSet::from([task])));
        } else {
            assert_eq!(calls.len(), before, "denied before storage resolution");
        }
    }
    // Trusted proxy hops use the same ClientIp middleware as playback.
    let mut cfg = (*state.cfg()).clone();
    cfg.trusted_proxy_hops = 1;
    state.set_config(cfg);
    let mut req = isolation_request(None, "192.0.2.1");
    req.headers_mut()
        .insert("x-forwarded-for", "10.1.0.1".parse().unwrap());
    assert_eq!(
        app.clone().oneshot(req).await.unwrap().status(),
        StatusCode::FOUND
    );
    let mut req = isolation_request(Some("host.only"), "192.0.2.1");
    req.headers_mut()
        .append(header::HOST, "a.internal".parse().unwrap());
    assert_eq!(
        app.oneshot(req).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn configured_resolver_changes_between_shared_and_strict_without_rebuilding_router() {
    use vane_core::config::ResolverIsolationMode;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("scoped", "https://cdn/x");
    let state = state(config(), vec![], resolver.clone());
    let app = state.p_router(PRouteScope::Configured);
    assert_eq!(
        app.clone()
            .oneshot(isolation_request(None, "127.0.0.1"))
            .await
            .unwrap()
            .status(),
        StatusCode::FOUND
    );
    assert_eq!(resolver.calls().await[0].allowed, None);
    let mut cfg = (*state.cfg()).clone();
    cfg.resolver_isolation_mode = ResolverIsolationMode::Strict;
    state.set_config(cfg);
    assert_eq!(
        app.clone()
            .oneshot(isolation_request(None, "127.0.0.1"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let mut cfg = (*state.cfg()).clone();
    cfg.resolver_isolation_mode = ResolverIsolationMode::Shared;
    state.set_config(cfg);
    assert_eq!(
        app.oneshot(isolation_request(None, "127.0.0.1"))
            .await
            .unwrap()
            .status(),
        StatusCode::FOUND
    );
}

#[tokio::test]
async fn strict_resolver_auto_matches_single_zero_config_server_and_stays_fail_closed_otherwise() {
    use vane_core::config::ResolverIsolationMode;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("scoped", "https://cdn/x");
    let a = TaskId::generate();
    let b = TaskId::generate();
    let mut cfg = config();
    cfg.resolver_isolation_mode = ResolverIsolationMode::Strict;

    // 1 enabled server with neither resolver_host nor resolver_allow_cidrs -> auto-match.
    let single = state(
        cfg.clone(),
        vec![isolated_server(1, None, &[], vec![a])],
        resolver.clone(),
    );
    let res = single
        .p_router(PRouteScope::Configured)
        .oneshot(isolation_request(None, "192.168.1.50"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        resolver.calls().await.last().unwrap().allowed,
        Some(HashSet::from([a]))
    );

    // 1 server WITH explicit CIDR -> non-matching IP still fails closed.
    let cidr_only = state(
        cfg.clone(),
        vec![isolated_server(1, None, &["10.0.0.0/24"], vec![a])],
        resolver.clone(),
    );
    assert_eq!(
        cidr_only
            .p_router(PRouteScope::Configured)
            .oneshot(isolation_request(None, "10.0.0.9"))
            .await
            .unwrap()
            .status(),
        StatusCode::FOUND
    );
    assert_eq!(
        cidr_only
            .p_router(PRouteScope::Configured)
            .oneshot(isolation_request(None, "192.168.1.50"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    // 2 zero-config servers -> fail-closed (requires explicit Host or CIDR).
    let two = state(
        cfg,
        vec![
            isolated_server(1, None, &[], vec![a]),
            isolated_server(2, None, &[], vec![b]),
        ],
        resolver.clone(),
    );
    assert_eq!(
        two.p_router(PRouteScope::Configured)
            .oneshot(isolation_request(None, "192.168.1.50"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn embedded_p_routes_guard_against_public_and_untrusted_proxied_origins() {
    use vane_core::config::ResolverIsolationMode;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("scoped", "https://cdn/x");
    let a = TaskId::generate();
    let mut cfg = config();
    cfg.resolver_isolation_mode = ResolverIsolationMode::Strict;
    let app_state = state(
        cfg.clone(),
        vec![isolated_server(1, None, &[], vec![a])],
        resolver.clone(),
    );
    let app = app_state.p_routes_embedded(PRouteScope::Configured);

    // Local/private IPv4, IPv6, and IPv4-mapped private IPv6 are allowed.
    for ip in [
        "127.0.0.1",
        "10.0.0.5",
        "172.18.0.3",
        "192.168.1.50",
        "169.254.1.10",
        "::1",
        "fd00::1",
        "fe80::1",
        "::ffff:192.168.1.50",
    ] {
        let res = app
            .clone()
            .oneshot(isolation_request(None, ip))
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            StatusCode::FOUND,
            "local/private ip {ip} should be allowed on embedded /p/*"
        );
    }

    // Public IPv4, IPv6, and IPv4-mapped public IPv6 are rejected when not explicitly whitelisted.
    for ip in ["203.0.113.5", "2001:db8::1", "::ffff:203.0.113.5"] {
        let res = app
            .clone()
            .oneshot(isolation_request(None, ip))
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            StatusCode::NOT_FOUND,
            "public ip {ip} must be rejected on embedded /p/*"
        );
    }

    // Forwarding headers with trusted_proxy_hops=0 are rejected even from a private peer IP
    // (protects users who reverse-proxy :19799 without setting trusted_proxy_hops).
    for (hdr, val) in [
        ("x-forwarded-for", "203.0.113.5"),
        ("forwarded", "for=203.0.113.5"),
        ("cf-connecting-ip", "203.0.113.5"),
        ("true-client-ip", "203.0.113.5"),
    ] {
        let mut req = isolation_request(None, "172.18.0.2");
        req.headers_mut().insert(
            axum::http::HeaderName::from_static(hdr),
            val.parse().unwrap(),
        );
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            res.status(),
            StatusCode::NOT_FOUND,
            "header {hdr} must be rejected when trusted_proxy_hops=0"
        );
    }

    // Non-GET/HEAD still returns 405 Method Not Allowed on /p/*.
    let res = app
        .clone()
        .oneshot(request(axum::http::Method::POST, "/p/115/42/scoped.mkv"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(res.headers().get(header::ALLOW).unwrap(), "GET, HEAD");

    // With trusted_proxy_hops=1, forwarded private client IP succeeds while forwarded public IP fails.
    let mut proxied_cfg = cfg.clone();
    proxied_cfg.trusted_proxy_hops = 1;
    let proxied = state(
        proxied_cfg,
        vec![isolated_server(1, None, &[], vec![a])],
        resolver.clone(),
    )
    .p_routes_embedded(PRouteScope::Configured);
    let mut private_xff = isolation_request(None, "172.18.0.2");
    private_xff
        .headers_mut()
        .insert("x-forwarded-for", "192.168.1.99".parse().unwrap());
    assert_eq!(
        proxied.clone().oneshot(private_xff).await.unwrap().status(),
        StatusCode::FOUND
    );
    let mut public_xff = isolation_request(None, "172.18.0.2");
    public_xff
        .headers_mut()
        .insert("x-forwarded-for", "203.0.113.5".parse().unwrap());
    assert_eq!(
        proxied.oneshot(public_xff).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    // Explicit resolver_allow_cidrs permits a whitelisted public IP (e.g. remote/VPN peer).
    let explicit = state(
        cfg,
        vec![isolated_server(1, None, &["203.0.113.5/32"], vec![a])],
        resolver,
    )
    .p_routes_embedded(PRouteScope::Configured);
    assert_eq!(
        explicit
            .clone()
            .oneshot(isolation_request(None, "203.0.113.5"))
            .await
            .unwrap()
            .status(),
        StatusCode::FOUND
    );
    assert_eq!(
        explicit
            .oneshot(isolation_request(None, "203.0.113.6"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}
