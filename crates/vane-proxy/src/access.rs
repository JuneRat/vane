//! Playback access events contain only fixed labels, status, elapsed time and
//! Vane UUIDs. Never format requests, responses or upstream error messages.

use std::time::Duration;

use axum::{http::Method, response::Response};
use vane_core::ids::{MediaServerId, TaskId};

use crate::ResolveError;

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Redirect,
    Origin,
    Transcode,
    Resolve,
    Reject,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Self::Redirect => "redirect",
            Self::Origin => "origin",
            Self::Transcode => "transcode",
            Self::Resolve => "resolve",
            Self::Reject => "reject",
        }
    }
}

/// Internal response extension; never serialized into HTTP headers or bodies.
#[derive(Clone, Copy)]
struct Details {
    action: Action,
    reason: &'static str,
    server_id: Option<MediaServerId>,
    task_id: Option<TaskId>,
}

pub(crate) fn note(
    mut response: Response,
    action: Action,
    reason: &'static str,
    task_id: Option<TaskId>,
) -> Response {
    response.extensions_mut().insert(Details {
        action,
        reason,
        server_id: None,
        task_id,
    });
    response
}

pub(crate) fn server(mut response: Response, id: MediaServerId) -> Response {
    if let Some(details) = response.extensions_mut().get_mut::<Details>() {
        details.server_id = Some(id);
    }
    response
}

pub(crate) fn resolve_reason(error: &ResolveError) -> &'static str {
    match error {
        ResolveError::NotFound => "file_not_found",
        ResolveError::Ambiguous { .. } => "ambiguous_file",
        ResolveError::RateLimited => "link_rate_limited",
        ResolveError::Upstream(_) => "resolver_upstream",
    }
}

/// Even custom HTTP methods are untrusted input, so use a fixed allowlist.
pub(crate) fn method_label(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::DELETE => "DELETE",
        Method::PATCH => "PATCH",
        Method::OPTIONS => "OPTIONS",
        _ => "OTHER",
    }
}

pub(crate) fn decision(response: &Response) -> Option<(&'static str, &'static str)> {
    response
        .extensions()
        .get::<Details>()
        .map(|d| (d.action.as_str(), d.reason))
}

pub(crate) fn record(
    response: &Response,
    listener: &'static str,
    kind: &'static str,
    method: &'static str,
    elapsed: Duration,
) {
    let Some(details) = response.extensions().get::<Details>() else {
        return;
    };
    let status = response.status().as_u16();
    let failure = match status {
        401 => "unauthorized",
        403 => "forbidden",
        404 => "not_found",
        405 => "method_not_allowed",
        429 => "rate_limited",
        502 => "bad_gateway",
        503 => "unavailable",
        504 => "gateway_timeout",
        400..=499 => "client_error",
        500..=599 => "server_error",
        _ => "none",
    };
    let server_id = details
        .server_id
        .map_or_else(|| "unknown".into(), |id| id.to_string());
    let task_id = details
        .task_id
        .map_or_else(|| "unknown".into(), |id| id.to_string());
    // Time to response headers, never video download or complete playback time.
    let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
    let trace_id = response
        .extensions()
        .get::<crate::diagnostics::TraceId>()
        .map(|id| id.0.as_str());
    let (player, cache) = crate::diagnostics::activity_labels();
    macro_rules! emit {
        ($level:expr) => {
            tracing::event!(
                target: "vane_proxy::access",
                $level,
                listener,
                kind,
                method,
                server_id = %server_id,
                task_id = %task_id,
                trace_id,
                player, cache,
                action = details.action.as_str(),
                reason = details.reason,
                status,
                failure,
                elapsed_ms,
                "playback_access"
            );
        };
    }
    if response.status().is_client_error() || response.status().is_server_error() {
        emit!(tracing::Level::WARN);
    } else {
        emit!(tracing::Level::INFO);
    }
}
