#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use axum::body::Body;

const ORIGIN: &str = "http://nas.test:19799";

fn admin() -> SecretString {
    SecretString::new("admin-test-only")
}
fn request(
    method: &str,
    path: &str,
    origin: Option<&str>,
    session: Option<&SecretString>,
    csrf: Option<&str>,
) -> Request {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "nas.test:19799");
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    if let Some(session) = session {
        builder = builder.header(
            header::COOKIE,
            format!("other=kept; {COOKIE_NAME}={}", session.expose()),
        );
    }
    if let Some(csrf) = csrf {
        builder = builder.header(CSRF_HEADER, csrf);
    }
    builder.body(Body::empty()).unwrap()
}
fn login(store: &BrowserSessions) -> (SecretString, View, bool) {
    store
        .start(
            &request("POST", SESSION_PATH, Some(ORIGIN), None, None),
            &admin(),
        )
        .unwrap()
}

#[test]
fn random_credentials_are_distinct_and_cookie_flags_match_the_origin() {
    let store = BrowserSessions::default();
    let (secret, view, secure) = login(&store);
    assert!(!secure);
    assert_eq!(secret.expose().len(), 64);
    assert_eq!(view.csrf_token.len(), 64);
    assert_ne!(secret.expose(), view.csrf_token);
    assert_ne!(login(&store).0.expose(), secret.expose());
    assert!(
        !serde_json::to_string(&view)
            .unwrap()
            .contains(secret.expose())
    );
    assert!(!format!("{secret:?}").contains(secret.expose()));
    let cookie = session_cookie(&secret, secure);
    assert!(cookie.contains("Path=/api/v1; HttpOnly; SameSite=Strict"));
    assert!(!cookie.contains("Domain="));
    assert!(!cookie.contains("Max-Age="));
    assert!(!cookie.contains("Secure"));
    let mut req = request(
        "POST",
        SESSION_PATH,
        Some("https://nas.test:19799"),
        None,
        None,
    );
    let (https, _, secure) = store.start(&req, &admin()).unwrap();
    assert!(secure);
    assert!(session_cookie(&https, secure).ends_with("; Secure"));
    req.headers_mut()
        .append(header::ORIGIN, ORIGIN.parse().unwrap());
    assert_eq!(store.start(&req, &admin()).err(), Some(Rejection::Csrf));
    assert!(clear_cookie().contains("Path=/api/v1; HttpOnly; SameSite=Strict; Max-Age=0"));
}

#[test]
fn login_rejects_missing_opaque_foreign_or_malformed_origins() {
    let store = BrowserSessions::default();
    for origin in [
        None,
        Some("null"),
        Some("file:///nas.test"),
        Some("http://other.test:19799"),
        Some("http://nas.test:8097"),
        Some("http://user@nas.test:19799"),
        Some("http://nas.test:19799/path"),
        Some("http://nas.test:19799/?x=1"),
        Some("http://nas.test:19799/#x"),
    ] {
        assert_eq!(
            store
                .start(&request("POST", SESSION_PATH, origin, None, None), &admin())
                .err(),
            Some(Rejection::Csrf)
        );
    }
    assert!(store.entries.lock().unwrap().is_empty());
}

#[test]
fn reads_restore_and_writes_require_the_bound_origin_and_one_csrf_header() {
    let store = BrowserSessions::default();
    let (secret, view, _) = login(&store);
    let read = request("GET", "/api/v1/overview", None, Some(&secret), None);
    assert_eq!(
        store.read(&read, &admin()).unwrap().csrf_token,
        view.csrf_token
    );
    for (origin, csrf, result) in [
        (Some(ORIGIN), Some(view.csrf_token.as_str()), Ok(())),
        (None, Some(view.csrf_token.as_str()), Err(Rejection::Csrf)),
        (Some(ORIGIN), None, Err(Rejection::Csrf)),
        (Some(ORIGIN), Some("wrong"), Err(Rejection::Csrf)),
        (
            Some("http://nas.test:8097"),
            Some(view.csrf_token.as_str()),
            Err(Rejection::Csrf),
        ),
    ] {
        assert_eq!(
            store.authorize(
                &request("PUT", "/api/v1/settings/115", origin, Some(&secret), csrf),
                &admin()
            ),
            result
        );
    }
    let mut duplicate = request(
        "POST",
        "/api/v1/settings/115",
        Some(ORIGIN),
        Some(&secret),
        Some(&view.csrf_token),
    );
    duplicate
        .headers_mut()
        .append(CSRF_HEADER, view.csrf_token.parse().unwrap());
    assert_eq!(store.authorize(&duplicate, &admin()), Err(Rejection::Csrf));
    assert_eq!(
        store.authorize(
            &request(
                "GET",
                "/api/v1/logs",
                Some("http://nas.test:8097"),
                Some(&secret),
                None
            ),
            &admin()
        ),
        Err(Rejection::Csrf)
    );
    let mut port = request("GET", "/api/v1/overview", None, Some(&secret), None);
    port.headers_mut()
        .insert(header::HOST, "nas.test:8097".parse().unwrap());
    assert_eq!(store.authorize(&port, &admin()), Err(Rejection::Csrf));
    for path in ["/metrics", "/internal/v1/proxy/config", "/api/v10/overview"] {
        assert_eq!(
            store.authorize(&request("GET", path, None, Some(&secret), None), &admin()),
            Err(Rejection::Unauthorized)
        );
    }
}

#[test]
fn explicit_bearer_never_falls_back_to_cookie_and_duplicate_cookies_fail_closed() {
    let store = BrowserSessions::default();
    let (secret, _, _) = login(&store);
    let mut req = request("GET", "/api/v1/overview", None, Some(&secret), None);
    req.headers_mut()
        .insert(header::AUTHORIZATION, "Bearer wrong".parse().unwrap());
    assert_eq!(
        store.authorize(&req, &admin()),
        Err(Rejection::Unauthorized)
    );
    req.headers_mut().insert(
        header::AUTHORIZATION,
        "Bearer admin-test-only".parse().unwrap(),
    );
    assert_eq!(store.authorize(&req, &admin()), Ok(()));
    req.headers_mut().append(
        header::AUTHORIZATION,
        "Bearer admin-test-only".parse().unwrap(),
    );
    assert_eq!(
        store.authorize(&req, &admin()),
        Err(Rejection::Unauthorized)
    );
    req.headers_mut().remove(header::AUTHORIZATION);
    req.headers_mut().append(
        header::COOKIE,
        format!("{COOKIE_NAME}={}", secret.expose())
            .parse()
            .unwrap(),
    );
    assert_eq!(
        store.authorize(&req, &admin()),
        Err(Rejection::Unauthorized)
    );
    for raw in [
        format!("{COOKIE_NAME}="),
        format!("{COOKIE_NAME}=short"),
        format!("{COOKIE_NAME}={}", "z".repeat(64)),
    ] {
        req.headers_mut()
            .insert(header::COOKIE, raw.parse().unwrap());
        assert_eq!(
            store.authorize(&req, &admin()),
            Err(Rejection::Unauthorized)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn absolute_expiration_cannot_be_extended_by_active_reads() {
    let store =
        BrowserSessions::with_limits(Duration::from_secs(120), Duration::from_secs(60), 2).unwrap();
    let (secret, _, _) = login(&store);
    let req = request("GET", "/api/v1/overview", None, Some(&secret), None);
    for _ in 0..3 {
        tokio::time::advance(Duration::from_secs(30)).await;
        assert_eq!(store.authorize(&req, &admin()), Ok(()));
    }
    tokio::time::advance(Duration::from_secs(29)).await;
    assert_eq!(store.authorize(&req, &admin()), Ok(()));
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(
        store.authorize(&req, &admin()),
        Err(Rejection::Unauthorized)
    );
    assert!(store.entries.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn idle_expiration_is_exact_and_rejected_writes_do_not_keep_sessions_alive() {
    let store = BrowserSessions::with_limits(Duration::from_secs(300), Duration::from_secs(120), 2)
        .unwrap();
    let (secret, _, _) = login(&store);
    tokio::time::advance(Duration::from_secs(119)).await;
    assert_eq!(
        store.authorize(
            &request(
                "PUT",
                "/api/v1/settings/115",
                Some(ORIGIN),
                Some(&secret),
                Some("wrong")
            ),
            &admin()
        ),
        Err(Rejection::Csrf)
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(
        store.authorize(
            &request("GET", "/api/v1/overview", None, Some(&secret), None),
            &admin()
        ),
        Err(Rejection::Unauthorized)
    );
}

#[test]
fn logout_relogin_and_admin_rotation_revoke_previous_credentials() {
    let store = BrowserSessions::default();
    let (old, view, _) = login(&store);
    let mut foreign = request(
        "DELETE",
        SESSION_PATH,
        Some("http://nas.test:8097"),
        Some(&old),
        Some(&view.csrf_token),
    );
    foreign
        .headers_mut()
        .insert(header::HOST, "nas.test:8097".parse().unwrap());
    assert_eq!(store.logout(&foreign, &admin()), Err(Rejection::Csrf));
    let req = request(
        "DELETE",
        SESSION_PATH,
        Some(ORIGIN),
        Some(&old),
        Some(&view.csrf_token),
    );
    assert_eq!(store.logout(&req, &admin()), Ok(()));
    assert_eq!(store.logout(&req, &admin()), Ok(()));
    assert_eq!(
        store.authorize(
            &request("GET", "/api/v1/overview", None, Some(&old), None),
            &admin()
        ),
        Err(Rejection::Unauthorized)
    );
    let (old, _, _) = login(&store);
    let (fresh, view, _) = store
        .start(
            &request("POST", SESSION_PATH, Some(ORIGIN), Some(&old), None),
            &admin(),
        )
        .unwrap();
    assert_ne!(old.expose(), fresh.expose());
    assert_eq!(
        store.authorize(
            &request("GET", "/api/v1/overview", None, Some(&old), None),
            &admin()
        ),
        Err(Rejection::Unauthorized)
    );
    assert_eq!(
        store.authorize(
            &request("GET", "/api/v1/overview", None, Some(&fresh), None),
            &SecretString::new("rotated")
        ),
        Err(Rejection::Unauthorized)
    );
    assert_eq!(
        store.authorize(
            &request("GET", "/api/v1/overview", None, Some(&fresh), None),
            &admin()
        ),
        Err(Rejection::Unauthorized)
    );
    assert_eq!(
        store.logout(
            &request(
                "DELETE",
                SESSION_PATH,
                None,
                Some(&fresh),
                Some(&view.csrf_token)
            ),
            &admin()
        ),
        Err(Rejection::Csrf)
    );
    let (fresh, _, _) = login(&store);
    store.revoke_all();
    assert_eq!(
        store.authorize(
            &request("GET", "/api/v1/overview", None, Some(&fresh), None),
            &admin()
        ),
        Err(Rejection::Unauthorized)
    );
    let (fresh, _, _) = login(&store);
    store.close();
    assert_eq!(
        store.authorize(
            &request("GET", "/api/v1/overview", None, Some(&fresh), None),
            &admin()
        ),
        Err(Rejection::Unauthorized)
    );
    assert_eq!(
        store
            .start(
                &request("POST", SESSION_PATH, Some(ORIGIN), None, None),
                &admin()
            )
            .err(),
        Some(Rejection::Unavailable)
    );
}

#[test]
fn unauthorized_error_cookie_cleanup_requires_browser_request_proof() {
    let mut req = request("GET", SESSION_PATH, None, None, None);
    assert!(!may_clear_cookie(&req));
    req.headers_mut()
        .insert(CLIENT_HEADER, "browser".parse().unwrap());
    assert!(may_clear_cookie(&req));
    req.headers_mut()
        .insert(header::ORIGIN, "http://evil.test".parse().unwrap());
    assert!(!may_clear_cookie(&req));
    req.headers_mut().remove(header::ORIGIN);
    req.headers_mut()
        .insert(header::AUTHORIZATION, "Bearer wrong".parse().unwrap());
    assert!(!may_clear_cookie(&req));
}

#[tokio::test(start_paused = true)]
async fn capacity_is_bounded_and_expired_sessions_are_reclaimed() {
    let store =
        BrowserSessions::with_limits(Duration::from_secs(120), Duration::from_secs(60), 1).unwrap();
    let (first, _, _) = login(&store);
    assert_eq!(
        store
            .start(
                &request("POST", SESSION_PATH, Some(ORIGIN), None, None),
                &admin()
            )
            .err(),
        Some(Rejection::Capacity)
    );
    let replacement = store
        .start(
            &request("POST", SESSION_PATH, Some(ORIGIN), Some(&first), None),
            &admin(),
        )
        .unwrap()
        .0;
    tokio::time::advance(Duration::from_secs(60)).await;
    login(&store);
    assert_eq!(
        store.authorize(
            &request("GET", "/api/v1/overview", None, Some(&replacement), None),
            &admin()
        ),
        Err(Rejection::Unauthorized)
    );
    for (absolute, idle, capacity) in [
        (Duration::ZERO, IDLE_TTL, 1),
        (Duration::MAX, IDLE_TTL, 1),
        (ABSOLUTE_TTL, Duration::ZERO, 1),
        (Duration::from_secs(1), IDLE_TTL, 1),
        (ABSOLUTE_TTL, IDLE_TTL, 0),
        (ABSOLUTE_TTL, IDLE_TTL, 257),
    ] {
        assert_eq!(
            BrowserSessions::with_limits(absolute, idle, capacity).err(),
            Some(Rejection::Unavailable)
        );
    }
}
