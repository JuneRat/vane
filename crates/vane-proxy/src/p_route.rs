//! `:19798` — the internal `/p/{driver}/{segment}` resolver entry point
//! (architecture.md §2, §3.1). Shared mode (no client auth, LAN only) or scoped
//! to one media server's task set in strict mode.

use std::collections::HashSet;

use axum::{
    Router,
    extract::{Request, State},
    http::header,
    response::Response,
};
use vane_core::{ids::TaskId, strm};

use crate::{ClientIp, ResolveError, ResolveRequest, SharedState};

/// Scope a `/p/` listener serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PRouteScope {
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
        return Response::builder()
            .status(405)
            .header(header::ALLOW, "GET, HEAD")
            .body(axum::body::Body::empty())
            .unwrap_or_else(|_| Response::new(axum::body::Body::empty()));
    }
    let Some(pref) = strm::parse_p_path(req.uri().path()).ok() else {
        return plain(404, "not a /p/ path");
    };
    let allowed: Option<HashSet<TaskId>> = match scope {
        PRouteScope::Shared => None,
        PRouteScope::Server(id) => {
            let table = state.servers();
            let Some(server) = table.servers().iter().find(|s| s.id == id) else {
                return plain(404, "unknown media server scope");
            };
            Some((*server.allowed_tasks).clone())
        }
    };
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let client_ip = req.extensions().get::<ClientIp>().map(|c| c.0);
    let result = state
        .resolver
        .resolve(ResolveRequest {
            driver: pref.driver,
            play_key: &pref.play_key,
            allowed_tasks: allowed.as_ref(),
            user_agent: ua,
            client_ip,
        })
        .await;
    match result {
        Ok(link) => super::proxy::redirect_response(&link.location),
        Err(e) => plain(resolve_status(&e), &e.to_string()),
    }
}

fn resolve_status(e: &ResolveError) -> u16 {
    match e {
        ResolveError::NotFound | ResolveError::Ambiguous { .. } => 404,
        ResolveError::RateLimited => 503,
        ResolveError::Upstream(_) => 502,
    }
}

fn plain(status: u16, msg: &str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-vane-error", msg.chars().take(64).collect::<String>())
        .body(axum::body::Body::from(msg.to_owned()))
        .unwrap_or_else(|_| Response::new(axum::body::Body::empty()))
}
