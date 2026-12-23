//! Both internal listeners authorize only the direct peer, independently of client proxy settings.
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use std::net::IpAddr;
use vane_core::{enums::QuotaClass, strm};

use crate::{
    ResolveError, ResolveRequest, SharedState,
    access::{self, Action, note},
};

pub fn router(state: SharedState) -> Router {
    routes(state, Router::new().fallback(handle_p))
}
pub fn embedded_routes(state: SharedState) -> Router {
    routes(
        state,
        Router::new().route("/p/{*rest}", axum::routing::any(handle_p)),
    )
}
fn routes(state: SharedState, router: Router<SharedState>) -> Router {
    router
        .layer(axum::middleware::from_fn_with_state(
            ("internal", state.clone()),
            crate::record_response,
        ))
        .with_state(state)
}
fn allowed(state: &SharedState, peer: IpAddr) -> bool {
    let ip = peer.to_canonical();
    ip.is_loopback()
        || (is_local_or_private(ip)
            && state
                .cfg()
                .resolver_sources
                .iter()
                .any(|cidr| cidr.contains(ip)))
}
fn is_local_or_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                v4.is_private() || v4.is_loopback() || v4.is_link_local()
            } else {
                v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
            }
        }
    }
}

fn has_forwarding_headers(headers: &HeaderMap) -> bool {
    headers
        .keys()
        .any(|k| k.as_str().starts_with("x-forwarded-"))
        || headers.contains_key("x-real-ip")
        || headers.contains_key(header::FORWARDED)
        || headers.contains_key("cf-connecting-ip")
        || headers.contains_key("true-client-ip")
}

async fn handle_p(State(state): State<SharedState>, req: Request) -> Response {
    if !matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    ) {
        let mut res = Response::new(axum::body::Body::empty());
        *res.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
        res.headers_mut().insert(
            header::ALLOW,
            axum::http::HeaderValue::from_static("GET, HEAD"),
        );
        return note(res, Action::Reject, "method_not_allowed", None);
    }
    let Some(pref) = req
        .uri()
        .path_and_query()
        .and_then(|raw| strm::parse_p_path(raw.as_str()).ok())
    else {
        return note(
            plain(StatusCode::NOT_FOUND, "not a /p/ path"),
            Action::Reject,
            "invalid_path",
            None,
        );
    };
    crate::diagnostics::resource(&pref.user_id, &pref.play_key);
    let reject = || {
        note(
            plain(StatusCode::NOT_FOUND, "not found"),
            Action::Reject,
            "resolver_scope",
            None,
        )
    };
    let Some(peer) = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip().to_canonical())
    else {
        return reject();
    };
    if has_forwarding_headers(req.headers()) || !allowed(&state, peer) {
        return reject();
    }
    crate::diagnostics::mark("scope_allowed");
    let client_ip = Some(peer);
    let task_id = None;
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    // P0 promotion (§5.3): the media server's ffmpeg is transcoding something
    // a client is watching right now if the key was seen on :8097 within the
    // active-playback window; otherwise this is a background probe (P2).
    let class = if state
        .playback()
        .is_active(&(pref.user_id.clone(), pref.play_key.clone()))
    {
        if ua.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("Lavf/")) {
            vane_core::metrics::route("lavf_promoted");
        }
        QuotaClass::Playback
    } else {
        QuotaClass::Background
    };
    crate::diagnostics::associate(pref.clone());
    crate::diagnostics::mark("resolve");
    let result = state
        .resolver
        .resolve(ResolveRequest {
            driver: pref.driver,
            user_id: pref.user_id,
            play_key: &pref.play_key,
            media_server_id: None,
            user_agent: ua,
            client_ip,
            class,
        })
        .await;
    if !allowed(&state, peer) {
        return reject();
    }
    match result {
        Ok(link) => {
            crate::diagnostics::mark("resolved");
            let response = super::proxy::redirect_response(&link.location);
            if response.status() == StatusCode::FOUND {
                note(response, Action::Redirect, "internal_resolve", task_id)
            } else {
                note(response, Action::Reject, "invalid_redirect", task_id)
            }
        }
        Err(e) => note(
            plain(resolve_status(&e), &e.to_string()),
            Action::Resolve,
            access::resolve_reason(&e),
            task_id,
        ),
    }
}

fn resolve_status(e: &ResolveError) -> StatusCode {
    match e {
        ResolveError::NotFound | ResolveError::Ambiguous { .. } => StatusCode::NOT_FOUND,
        ResolveError::RateLimited => StatusCode::SERVICE_UNAVAILABLE,
        ResolveError::Upstream(_) => StatusCode::BAD_GATEWAY,
    }
}

/// Error body with `Cache-Control: no-store` and a sanitized `x-vane-error`
/// summary. Assembled without a builder so a message containing CR/LF or
/// non-ASCII can never turn the error into a bare `200`.
fn plain(status: StatusCode, msg: &str) -> Response {
    let mut res = Response::new(axum::body::Body::from(msg.to_owned()));
    *res.status_mut() = status;
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    let summary: String = msg
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(64)
        .collect();
    if let Ok(v) = axum::http::HeaderValue::from_str(&summary) {
        res.headers_mut().insert("x-vane-error", v);
    }
    res
}
