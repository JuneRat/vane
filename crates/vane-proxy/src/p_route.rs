//! `:19798` — the internal `/p/{driver}/{segment}` resolver entry point
//! (architecture.md §2, §3.1). Shared mode (no client auth, LAN only) or scoped
//! to one media server's task set in strict mode.

use std::collections::HashSet;

use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    response::Response,
};
use vane_core::{enums::QuotaClass, ids::TaskId, strm};

use crate::{ClientIp, ResolveError, ResolveRequest, SharedState};

/// Scope a `/p/` listener serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PRouteScope {
    /// Follow the live shared/strict policy (production resolver listeners).
    Configured,
    /// Shared internal mode: no task filter (fail-closed still applies downstream).
    Shared,
    /// Strict mode: only this media server's authorised tasks.
    Server(vane_core::ids::MediaServerId),
}

/// Router for the resolver listener.
pub fn router(state: SharedState, scope: PRouteScope) -> Router {
    Router::new()
        .fallback(handle_p)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::attach_connection_info,
        ))
        .layer(axum::middleware::from_fn_with_state(
            "internal",
            crate::record_response,
        ))
        .with_state((state, scope))
}

async fn handle_p(
    State((state, scope)): State<(SharedState, PRouteScope)>,
    req: Request,
) -> Response {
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
        return res;
    }
    let Some(pref) = strm::parse_p_path(req.uri().path()).ok() else {
        return plain(StatusCode::NOT_FOUND, "not a /p/ path");
    };
    let client_ip = req.extensions().get::<ClientIp>().map(|c| c.0);
    let snapshot = req
        .extensions()
        .get::<std::sync::Arc<crate::ProxySnapshot>>()
        .cloned()
        .unwrap_or_else(|| state.snapshot());
    let allowed: Option<HashSet<TaskId>> = match scope {
        PRouteScope::Shared => None,
        PRouteScope::Configured => {
            if snapshot.cfg.resolver_isolation_mode
                == vane_core::config::ResolverIsolationMode::Shared
            {
                None
            } else {
                let hosts = req.headers().get_all(header::HOST);
                if hosts.iter().count() > 1 {
                    return plain(StatusCode::NOT_FOUND, "not found");
                }
                let host = match hosts.iter().next() {
                    Some(v) => match v.to_str() {
                        Ok(host) => Some(host),
                        Err(_) => return plain(StatusCode::NOT_FOUND, "not found"),
                    },
                    None => None,
                };
                let Some(server) = snapshot.servers.resolver_route(host, client_ip) else {
                    return plain(StatusCode::NOT_FOUND, "not found");
                };
                if server.allowed_tasks.is_empty() {
                    return plain(StatusCode::NOT_FOUND, "not found");
                }
                Some((*server.allowed_tasks).clone())
            }
        }
        PRouteScope::Server(id) => {
            let table = &snapshot.servers;
            let Some(server) = table.servers().iter().find(|s| s.id == id) else {
                return plain(StatusCode::NOT_FOUND, "unknown media server scope");
            };
            Some((*server.allowed_tasks).clone())
        }
    };
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    // P0 promotion (§5.3): the media server's ffmpeg is transcoding something
    // a client is watching right now if the key was seen on :8097 within the
    // active-playback window; otherwise this is a background probe (P2).
    let class = if state.playback().is_active(&pref.play_key) {
        if ua.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("Lavf/")) {
            vane_core::metrics::route("lavf_promoted");
        }
        QuotaClass::Playback
    } else {
        QuotaClass::Background
    };
    let result = state
        .resolver
        .resolve(ResolveRequest {
            driver: pref.driver,
            play_key: &pref.play_key,
            allowed_tasks: allowed.as_ref(),
            user_agent: ua,
            client_ip,
            class,
        })
        .await;
    match result {
        Ok(link) => super::proxy::redirect_response(&link.location),
        Err(e) => plain(resolve_status(&e), &e.to_string()),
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
