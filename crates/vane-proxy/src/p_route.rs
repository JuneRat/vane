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

use crate::{
    ClientIp, ResolveError, ResolveRequest, SharedState,
    access::{self, Action, note},
};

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
        return note(res, Action::Reject, "method_not_allowed", None);
    }
    let Some(pref) = strm::parse_p_path(req.uri().path()).ok() else {
        return note(
            plain(StatusCode::NOT_FOUND, "not a /p/ path"),
            Action::Reject,
            "invalid_path",
            None,
        );
    };
    let client_ip = req.extensions().get::<ClientIp>().map(|c| c.0);
    let snapshot = req
        .extensions()
        .get::<std::sync::Arc<crate::ProxySnapshot>>()
        .cloned()
        .unwrap_or_else(|| state.snapshot());
    let mut server_id = None;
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
                    return note(
                        plain(StatusCode::NOT_FOUND, "not found"),
                        Action::Reject,
                        "resolver_scope",
                        None,
                    );
                }
                let host = match hosts.iter().next() {
                    Some(v) => match v.to_str() {
                        Ok(host) => Some(host),
                        Err(_) => {
                            return note(
                                plain(StatusCode::NOT_FOUND, "not found"),
                                Action::Reject,
                                "resolver_scope",
                                None,
                            );
                        }
                    },
                    None => None,
                };
                let Some(server) = snapshot.servers.resolver_route(host, client_ip) else {
                    return note(
                        plain(StatusCode::NOT_FOUND, "not found"),
                        Action::Reject,
                        "resolver_scope",
                        None,
                    );
                };
                server_id = Some(server.id);
                if server.allowed_tasks.is_empty() {
                    return access::server(
                        note(
                            plain(StatusCode::NOT_FOUND, "not found"),
                            Action::Reject,
                            "empty_scope",
                            None,
                        ),
                        server.id,
                    );
                }
                Some((*server.allowed_tasks).clone())
            }
        }
        PRouteScope::Server(id) => {
            let table = &snapshot.servers;
            let Some(server) = table.servers().iter().find(|s| s.id == id) else {
                return note(
                    plain(StatusCode::NOT_FOUND, "unknown media server scope"),
                    Action::Reject,
                    "unknown_server",
                    None,
                );
            };
            server_id = Some(server.id);
            Some((*server.allowed_tasks).clone())
        }
    };
    let task_id = allowed.as_ref().and_then(|tasks| {
        (tasks.len() == 1)
            .then(|| tasks.iter().next().copied())
            .flatten()
    });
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
            media_server_id: server_id,
            allowed_tasks: allowed.as_ref(),
            user_agent: ua,
            client_ip,
            class,
        })
        .await;
    if scope == PRouteScope::Configured
        && server_id.is_none()
        && state.cfg().resolver_isolation_mode == vane_core::config::ResolverIsolationMode::Strict
    {
        return note(
            plain(StatusCode::NOT_FOUND, "not found"),
            Action::Reject,
            "resolver_scope",
            None,
        );
    }
    let response = match result {
        Ok(link) => {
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
    };
    match server_id {
        Some(id) => access::server(response, id),
        None => response,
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
