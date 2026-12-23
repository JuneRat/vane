//! Internal `/p/{driver}/{user_id}/{segment}` resolver entry point
//! (architecture.md §2, §3.1). Served directly on the `:19799` Admin listener
//! by default (guarded to local/private source IPs unless an explicit
//! `resolver_allow_cidrs` rule matches), or on a dedicated `:19798` listener
//! when explicitly enabled.

use std::{collections::HashSet, net::IpAddr};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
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

#[derive(Debug, Clone, Copy)]
struct PRouteConfig {
    scope: PRouteScope,
    require_private_origin: bool,
}

/// Router for a dedicated resolver listener (`:19798`).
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
        .with_state((
            state,
            PRouteConfig {
                scope,
                require_private_origin: false,
            },
        ))
}

/// Embedded `/p/*` routes mounted onto the `:19799` Admin listener.
///
/// Restricts callers to local/private networks (and rejects unconfigured
/// reverse-proxy forwarding headers) unless an explicit `resolver_allow_cidrs`
/// rule authorized the source IP.
pub fn embedded_routes(state: SharedState, scope: PRouteScope) -> Router {
    Router::new()
        .route("/p/{*rest}", axum::routing::any(handle_p))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::attach_connection_info,
        ))
        .layer(axum::middleware::from_fn_with_state(
            "internal",
            crate::record_response,
        ))
        .with_state((
            state,
            PRouteConfig {
                scope,
                require_private_origin: true,
            },
        ))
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
    headers.contains_key("x-forwarded-for")
        || headers.contains_key(header::FORWARDED)
        || headers.contains_key("cf-connecting-ip")
        || headers.contains_key("true-client-ip")
}

async fn handle_p(
    State((state, route_cfg)): State<(SharedState, PRouteConfig)>,
    req: Request,
) -> Response {
    let scope = route_cfg.scope;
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
    let client_ip = req.extensions().get::<ClientIp>().map(|c| c.0);
    let snapshot = req
        .extensions()
        .get::<std::sync::Arc<crate::ProxySnapshot>>()
        .cloned()
        .unwrap_or_else(|| state.snapshot());
    if route_cfg.require_private_origin
        && snapshot.cfg.trusted_proxy_hops == 0
        && has_forwarding_headers(req.headers())
    {
        return note(
            plain(StatusCode::NOT_FOUND, "not found"),
            Action::Reject,
            "resolver_scope",
            None,
        );
    }
    let mut server_id = None;
    let mut explicit_cidr_match = false;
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
                explicit_cidr_match = client_ip.is_some_and(|ip| {
                    server
                        .resolver_allow_cidrs
                        .iter()
                        .any(|cidr| cidr.contains(ip))
                });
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
            explicit_cidr_match = client_ip.is_some_and(|ip| {
                server
                    .resolver_allow_cidrs
                    .iter()
                    .any(|cidr| cidr.contains(ip))
            });
            server_id = Some(server.id);
            Some((*server.allowed_tasks).clone())
        }
    };
    if route_cfg.require_private_origin
        && !explicit_cidr_match
        && client_ip.is_some_and(|ip| !is_local_or_private(ip))
    {
        return note(
            plain(StatusCode::NOT_FOUND, "not found"),
            Action::Reject,
            "resolver_scope",
            None,
        );
    }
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
            user_id: pref.user_id,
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
