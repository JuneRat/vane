//! `:19799` Admin API (architecture.md §7.3). Bearer-authenticated on every
//! route except `GET /healthz`; the token is read from the **live** static
//! configuration, so a `SIGHUP` rotation takes effect immediately.
//!
//! Invariants enforced here, not just documented:
//! - accounts are only created by the 115 device flow after a successful token
//!   exchange (`POST /api/v1/accounts` answers 405);
//! - `PATCH`/`DELETE /api/v1/sync-tasks/{id}` hold the task-level advisory
//!   lock; ownership fields are frozen once the task has records (409);
//! - task roots are disjoint locally and per account remotely (409);
//! - every entity write swaps the proxy routing table lock-free.
use vane_media::{MediaServer, MediaServerParams, PathPrefixMapping, ServerKind};

use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::{
    CoreError,
    entity::{
        BudgetThresholds, DeleteBudget, QuotaParams, RateLimits, SyncTask, SyncTaskParams,
        UpstreamUrl,
    },
    enums::{AccountStatus, DriverKind, IpScope, SyncRunMode, SyncRunStatus},
    ids::{AccountId, FileId, MediaServerId, TaskId},
    path::{LocalRoot, RemotePath, validate_relative_path},
    secret::SecretString,
};
use vane_db::{
    DbError, LockDomain, lock_key,
    repos::{accounts as account_repo, media_servers, sync_runs, sync_tasks},
    rows::{AccountRow, MediaServerRow, PendingDeleteRow, SyncRunRow, TaskMediaServerRow},
};
use vane_drivers::DriverError;
use vane_sync::{ApprovalOptions, ApprovalSelection, RunOptions, SyncError};

use crate::{
    App, OrchestrationError, ServerError,
    app::{normalize_root, remote_overlaps},
    auth_sessions::{SessionView, StartError},
};

mod combined_auth;
mod diagnostics;
mod directories;
mod events;
mod files;
mod library;
pub(crate) mod offline_quota;
pub(crate) mod offline_tasks;
mod organizer;
mod proxy_grants;
mod recovery;
pub(crate) use organizer::check_execution_roots;
#[cfg(feature = "organizer-probe")]
mod organizer_probe;
mod policies;
mod previews;
pub(crate) mod profiles;
mod session;
mod settings;

/// Shared handler state.
pub struct AdminState {
    http: reqwest::Client,
    diagnostics: tokio::sync::Semaphore,
    file_inspections: Arc<tokio::sync::Semaphore>,
    /// The running application.
    pub app: Arc<App>,
    /// Entry rate limit of the webhook (process-wide; see [`App::webhook_limiter`]).
    pub webhook_limiter: Arc<crate::webhook::WebhookLimiter>,
}

/// Default webhook entry limit: requests per window (architecture.md §7.3).
pub const WEBHOOK_RATE_LIMIT: u32 = 30;
/// Default webhook entry window.
pub const WEBHOOK_RATE_WINDOW: Duration = Duration::from_secs(60);

/// Error envelope: `{"error": {"code": "...", "message": "..."}}`.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
    fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }
    fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid bearer token",
        )
    }
    fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (
            self.status,
            Json(serde_json::json!({ "error": { "code": self.code, "message": self.message } })),
        )
            .into_response();
        if matches!(
            self.code,
            "background_capacity" | "organizer_capacity" | "organizer_wait_timeout"
        ) {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, header::HeaderValue::from_static("2"));
        }
        response
    }
}

impl From<ServerError> for ApiError {
    fn from(e: ServerError) -> Self {
        match e {
            ServerError::Db(d) => d.into(),
            ServerError::Credentials(_) | ServerError::Driver(_) | ServerError::Inconsistent(_) => {
                ApiError::internal(e.to_string())
            }
        }
    }
}

impl From<DbError> for ApiError {
    fn from(e: DbError) -> Self {
        match &e {
            DbError::OrganizerCapacity => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "organizer_backlog_full",
                "未结束整理记录已达上限，请先核对、恢复或显式终止已有执行",
            ),
            DbError::RecoveryHeld => ApiError::new(
                StatusCode::CONFLICT,
                "recovery_held",
                "旧备份恢复保护中，请先核验并开放后台写入",
            ),
            DbError::UniqueViolation(constraint) => {
                ApiError::conflict(format!("duplicate value (violates {constraint})"))
            }
            _ => ApiError::internal(e.to_string()),
        }
    }
}

impl From<SyncError> for ApiError {
    fn from(e: SyncError) -> Self {
        match e {
            SyncError::Db(DbError::RecoveryHeld) => DbError::RecoveryHeld.into(),
            SyncError::TaskNotFound(_) => ApiError::not_found(e.to_string()),
            SyncError::TaskRetired(_) => {
                ApiError::new(StatusCode::CONFLICT, "task_retired", e.to_string())
            }
            SyncError::TaskDisabled(_) => {
                ApiError::new(StatusCode::CONFLICT, "task_disabled", e.to_string())
            }
            SyncError::Capacity(vane_jobs::capacity::AdmissionError::Closed) => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "shutting_down",
                "服务正在停止，未受理同步请求",
            ),
            SyncError::Capacity(_) => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "background_capacity",
                "同步容量已满，请稍后重试",
            ),
            SyncError::TaskBusy(_) => {
                ApiError::new(StatusCode::CONFLICT, "task_busy", e.to_string())
            }
            SyncError::RepairSelection(_) => {
                ApiError::new(StatusCode::CONFLICT, "stale_selection", e.to_string())
            }
            SyncError::RecheckAborted(m) => ApiError::conflict(m),
            SyncError::LocalOwnershipConflict(_) => ApiError::new(
                StatusCode::CONFLICT,
                "local_ownership_conflict",
                "local file ownership cannot be verified; file preserved",
            ),
            SyncError::PathNotFound(m) => ApiError::not_found(m),
            SyncError::Unsupported(m) => ApiError::new(StatusCode::BAD_REQUEST, "unsupported", m),
            SyncError::Path(e) => ApiError::bad_request(e.to_string()),
            other => ApiError::internal(other.to_string()),
        }
    }
}

impl From<CoreError> for ApiError {
    fn from(e: CoreError) -> Self {
        ApiError::bad_request(e.to_string())
    }
}

impl From<StartError> for ApiError {
    fn from(e: StartError) -> Self {
        match e {
            StartError::AccountNotFound(_) => ApiError::not_found(e.to_string()),
            StartError::NameTaken(_) => ApiError::conflict(e.to_string()),
            StartError::Db(_) => ApiError::internal(e.to_string()),
            StartError::Driver(_) => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "upstream_unavailable",
                e.to_string(),
            ),
        }
    }
}

type ApiResult<T> = Result<T, ApiError>;

/// Report post-commit routing failures as saved-but-not-yet-applied. App
/// schedules an automatic retry before returning the error.
pub(super) async fn reload_after_save(app: &Arc<App>) -> ApiResult<usize> {
    app.reload_servers().await.map_err(|e| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "routes_pending",
            format!("configuration saved; runtime route application is pending: {e}"),
        )
    })
}

pub(super) fn upstream_call_error(error: OrchestrationError) -> ApiError {
    match error {
        OrchestrationError::AdmissionDenied => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "quota",
            "上游配额不足或处于冷却，请稍后重试",
        ),
        OrchestrationError::Driver(DriverError::Upstream {
            kind: vane_drivers::ErrorKind::RateLimited,
            ..
        }) => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "upstream_quota",
            "网盘限流，已进入同步冷却",
        ),
        OrchestrationError::InCooldown { .. } => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "cooldown",
            "账号授权正在冷却，请稍后重试",
        ),
        OrchestrationError::AccountUnavailable(_) => {
            ApiError::conflict("账号不可用，请检查授权或启用状态")
        }
        _ => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "upstream",
            "网盘请求失败，请稍后重试或检查账号授权",
        ),
    }
}

/// Management mutations never wait behind a long-running worker. Always confirm
/// unlock on ordinary success/error; cancellation still uses the guard's detach.
async fn with_try_lock<T>(
    locks: &vane_db::PgLockManager,
    domain: LockDomain,
    id: Uuid,
    work: impl std::future::Future<Output = ApiResult<T>>,
) -> ApiResult<T> {
    let guard = locks.try_acquire(domain, id).await?.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "task_busy",
            "资源正在处理，请稍后重试",
        )
    })?;
    let result = work.await;
    guard.unlock().await?;
    result
}

/// Build the Admin API router.
pub fn router(app: Arc<App>) -> Router {
    let limiter = Arc::clone(&app.webhook_limiter);
    router_with(app, limiter)
}

/// [`router`] with an explicit webhook limiter (tests construct their own).
pub fn router_with(app: Arc<App>, webhook_limiter: Arc<crate::webhook::WebhookLimiter>) -> Router {
    let core = crate::sidecar::CoreSidecar::with_grants(
        app.proxy.clone(),
        app.pool.clone(),
        app.nodes.clone(),
        app.logs.clone(),
    );
    let logs_router = crate::logs::router_with_authorization(app.logs.clone(), {
        let app = app.clone();
        Arc::new(move |req| {
            app.browser_sessions
                .authorize(req, &app.cfg().admin_token)
                .map_err(|error| Box::new(session::reject_request(req, error)))
        })
    });
    let state = Arc::new(AdminState {
        http: app.admin_http.clone(),
        diagnostics: tokio::sync::Semaphore::new(2),
        file_inspections: Arc::new(tokio::sync::Semaphore::new(2)),
        app,
        webhook_limiter,
    });
    let router = Router::new();
    #[cfg(feature = "organizer-probe")]
    let router = router
        .route(
            "/api/v1/accounts/{id}/organizer-probe",
            post(organizer_probe::probe).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/v1/accounts/{id}/organizer-probe/inventory",
            get(organizer_probe::inventory),
        )
        .route(
            "/api/v1/accounts/{id}/organizer-probe/files",
            post(organizer_probe::file_probe).layer(axum::extract::DefaultBodyLimit::max(4096)),
        );
    router
        .route("/healthz", get(healthz))
        .route("/metrics", get(metrics))
        .route(
            crate::browser_sessions::SESSION_PATH,
            get(session::get)
                .post(session::start)
                .delete(session::logout),
        )
        .route("/api/v1/nodes", get(nodes))
        .route("/api/v1/playback-stats", get(playback_stats))
        .route("/api/v1/overview", get(overview))
        .route(
            "/api/v1/previews/sync-filter",
            post(previews::sync_filter).layer(axum::extract::DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/api/v1/previews/organizer-rule",
            post(organizer::preview).layer(axum::extract::DefaultBodyLimit::max(256 * 1024)),
        )
        .route(
            "/api/v1/organizer/rules",
            get(organizer::list).post(organizer::create),
        )
        .route(
            "/api/v1/organizer/rules/{id}",
            axum::routing::patch(organizer::patch).delete(organizer::delete),
        )
        .route("/api/v1/organizer/rules/{id}/plan", post(organizer::plan))
        .route("/api/v1/organizer/runs/{id}", get(organizer::run))
        .route(
            "/api/v1/organizer/runs/{id}/execute",
            post(organizer::execute),
        )
        .route(
            "/api/v1/organizer/executions",
            get(organizer::execution_list),
        )
        .route(
            "/api/v1/organizer/executions/{id}",
            get(organizer::execution),
        )
        .route(
            "/api/v1/organizer/executions/{id}/audit",
            get(organizer::execution_audit),
        )
        .route(
            "/api/v1/organizer/executions/{id}/sync",
            get(organizer::execution_sync),
        )
        .route(
            "/api/v1/organizer/executions/{id}/cancel",
            post(organizer::cancel_execution),
        )
        .route(
            "/api/v1/organizer/executions/{id}/resume",
            post(organizer::resume_execution),
        )
        .route(
            "/api/v1/organizer/executions/{id}/disposition",
            post(organizer::disposition),
        )
        .route(
            "/api/v1/organizer/executions/{id}/review",
            post(organizer::review_execution),
        )
        .route(
            "/api/v1/previews/playback-rules",
            post(previews::playback_rules)
                .layer(axum::extract::DefaultBodyLimit::max(2 * 1024 * 1024)),
        )
        .route("/api/v1/settings/policies", get(policies::get))
        .route(
            "/api/v1/settings/policies/{kind}",
            axum::routing::put(policies::put).delete(policies::reset),
        )
        .route(
            "/api/v1/settings/notifications/test",
            post(policies::test_notification),
        )
        .route(
            "/api/v1/settings/115",
            get(settings::get)
                .put(settings::put)
                .delete(settings::reset),
        )
        .route("/api/v1/media-files", get(files::list))
        .route("/api/v1/media-files/{id}", get(files::detail))
        .route("/api/v1/sync-tasks/{id}/repair", post(files::repair))
        .route("/api/v1/sync/trigger-path", post(trigger_path))
        .route("/api/v1/sync-tasks/{id}/coverage", get(library::coverage))
        .route(
            "/api/v1/sync-tasks/{id}/library-requests",
            get(library::admin_list),
        )
        .route(
            "/api/v1/sync-tasks/{id}/library-requests/{request}",
            get(library::admin_get),
        )
        .route(
            "/api/v1/sync-tasks/{id}/library-requests/{request}/cancel",
            post(library::admin_cancel),
        )
        .route("/api/v1/library/requests", post(library::submit))
        .route("/api/v1/library/requests/{id}", get(library::get))
        .route(
            "/api/v1/library/requests/{id}/cancel",
            post(library::cancel),
        )
        .route(
            "/api/v1/sync-tasks/{id}/webhook-clients",
            get(library::clients).post(library::create_client),
        )
        .route(
            "/api/v1/webhook-clients/{id}",
            axum::routing::delete(library::revoke),
        )
        .route(
            "/api/v1/proxy-grants",
            get(proxy_grants::list).post(proxy_grants::create),
        )
        .route(
            "/api/v1/proxy-grants/{node}",
            axum::routing::put(proxy_grants::replace),
        )
        .route(
            "/api/v1/proxy-grants/{node}/rotate",
            post(proxy_grants::rotate),
        )
        .route("/api/v1/accounts", get(accounts_list).post(accounts_create))
        .route(
            "/api/v1/accounts/{id}/profile",
            get(profiles::get).post(profiles::refresh),
        )
        .route(
            "/api/v1/accounts/{id}/offline-quota",
            get(offline_quota::get).post(offline_quota::refresh),
        )
        .route(
            "/api/v1/accounts/{id}/offline-tasks",
            get(offline_tasks::list).post(offline_tasks::add),
        )
        .route(
            "/api/v1/accounts/{id}/offline-tasks/clear",
            post(offline_tasks::clear),
        )
        .route(
            "/api/v1/accounts/{id}/offline-tasks/{hash}",
            axum::routing::delete(offline_tasks::delete),
        )
        .route(
            "/api/v1/accounts/{id}/directories",
            get(directories::browse),
        )
        .route(
            "/api/v1/accounts/{id}/events",
            get(events::status)
                .put(events::configure)
                .patch(events::enabled),
        )
        .route("/api/v1/accounts/{id}/events/qr", post(events::qr_start))
        .route(
            "/api/v1/accounts/{id}/events/qr/{session}",
            post(events::qr_poll),
        )
        .route("/api/v1/sync-tasks/{id}/events", get(events::jobs))
        .route("/api/v1/sync-tasks/{id}/events/batch", post(events::batch))
        .route(
            "/api/v1/sync-tasks/{id}/events/{job}/directory",
            get(events::directory),
        )
        .route(
            "/api/v1/sync-tasks/{id}/events/{job}",
            post(events::retry).delete(events::dismiss),
        )
        .route("/api/v1/accounts/115/device-code", post(device_code))
        .route("/api/v1/accounts/115/poll", post(device_poll))
        .route(
            "/api/v1/accounts/115/combined-auth",
            post(combined_auth::start),
        )
        .route(
            "/api/v1/accounts/115/combined-auth/{session}",
            get(combined_auth::get).delete(combined_auth::cancel),
        )
        .route(
            "/api/v1/accounts/115/combined-auth/{session}/retry",
            post(combined_auth::retry),
        )
        .route(
            "/api/v1/accounts/{id}",
            get(account_get).patch(account_patch).delete(account_delete),
        )
        .route(
            "/api/v1/media-servers",
            get(servers_list).post(servers_create),
        )
        .route(
            "/api/v1/media-servers/{id}",
            get(server_get).patch(server_patch).delete(server_delete),
        )
        .route("/api/v1/media-servers/{id}/libraries", get(libraries))
        .route("/api/v1/media-servers/{id}/test", post(test_server))
        .route("/api/v1/sync-tasks", get(tasks_list).post(tasks_create))
        .route(
            "/api/v1/sync-tasks/{id}",
            get(task_get).patch(task_patch).delete(task_delete),
        )
        .route(
            "/api/v1/sync-tasks/{id}/servers",
            get(task_bindings).put(task_bindings_put),
        )
        .route("/api/v1/sync-tasks/{id}/conflicts", get(task_conflicts))
        .route(
            "/api/v1/sync-tasks/{id}/diagnostics",
            post(diagnostics::run),
        )
        .route(
            "/api/v1/sync-tasks/{id}/diagnostic-samples",
            get(diagnostics::samples),
        )
        .route("/api/v1/sync-tasks/{id}/run", post(task_run))
        .route(
            "/api/v1/sync-tasks/{id}/prewarm",
            get(prewarm_get).put(prewarm_put),
        )
        .route("/api/v1/task-media-servers", get(bindings_all))
        .route("/api/v1/sync-runs", get(runs_list))
        .route("/api/v1/sync-runs/{id}/cancel", post(run_cancel))
        .route("/api/v1/sync-runs/{id}", get(run_get))
        .route("/api/v1/sync-tasks/{id}/prewarm/run", post(prewarm_run))
        .route("/api/v1/recovery", get(recovery::status))
        .route("/api/v1/recovery/review", post(recovery::review))
        .route("/api/v1/recovery/admit", post(recovery::admit))
        .route("/api/v1/pending-deletes", get(pending_list))
        .route("/api/v1/pending-deletes/approve", post(pending_approve))
        .route("/api/v1/pending-deletes/reject", post(pending_reject))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            recovery::gate,
        ))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            require_admin,
        ))
        .route("/", get(ui_index))
        .route("/assets/app.js", get(ui_js))
        .route("/assets/app.css", get(ui_css))
        .fallback(ui_fallback)
        .with_state(state)
        .merge(logs_router)
        .merge(core.router())
}

fn static_asset(content: &'static str, content_type: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        content,
    )
        .into_response()
}

async fn nodes(State(state): State<Arc<AdminState>>) -> Json<Vec<crate::nodes::NodePresence>> {
    Json(state.app.nodes.active())
}
async fn playback_stats(State(state): State<Arc<AdminState>>) -> Json<serde_json::Value> {
    #[derive(serde::Serialize)]
    struct ObservedRow {
        node_id: vane_core::node::NodeId,
        #[serde(flatten)]
        row: vane_proxy::usage::Row,
    }
    let node_id = state.app.cfg().node_id.clone();
    let mut rows: Vec<_> = state
        .app
        .proxy
        .usage()
        .rows()
        .into_iter()
        .map(|row| ObservedRow {
            node_id: node_id.clone(),
            row,
        })
        .collect();
    let servers = state.app.proxy.servers();
    for (node, usage) in state.app.nodes.usage() {
        rows.extend(
            usage
                .into_iter()
                .filter(|row| {
                    servers.servers().iter().any(|s| {
                        s.id.to_string() == row.server_id
                            && row.task_id.as_ref().is_none_or(|id| {
                                s.allowed_tasks.iter().any(|task| task.to_string() == *id)
                            })
                    })
                })
                .map(|row| ObservedRow {
                    node_id: node.clone(),
                    row,
                }),
        );
    }
    Json(serde_json::json!({"items":rows,"scope":"process_lifetime"}))
}
async fn ui_index() -> Response {
    let mut response = static_asset(
        include_str!("../../../../web/dist/index.html"),
        "text/html; charset=utf-8",
    );
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, axum::http::HeaderValue::from_static("default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"));
    response
}
async fn ui_js() -> Response {
    static_asset(
        include_str!("../../../../web/dist/assets/app.js"),
        "text/javascript; charset=utf-8",
    )
}
async fn ui_css() -> Response {
    static_asset(
        include_str!("../../../../web/dist/assets/app.css"),
        "text/css; charset=utf-8",
    )
}
async fn ui_fallback(req: Request) -> Response {
    let p = req.uri().path();
    if p == "/internal"
        || p.starts_with("/internal/")
        || p == "/api"
        || p.starts_with("/api/")
        || p.starts_with("/assets/")
        || req.method() != axum::http::Method::GET
        || !req
            .headers()
            .get(header::ACCEPT)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|v| v.contains("text/html"))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    ui_index().await
}

/// Parse a `str_enum!` wire value into a 400 on failure.
fn parse_enum<T: std::str::FromStr>(s: &str) -> ApiResult<T>
where
    T::Err: std::fmt::Display,
{
    s.parse()
        .map_err(|e: T::Err| ApiError::bad_request(e.to_string()))
}

/// A local root from user input: an unusable value is a 400 (not a 500).
fn parse_root(raw: &str) -> ApiResult<vane_core::path::LocalRoot> {
    vane_core::path::normalize_local_root(raw).map_err(|e| ApiError::bad_request(e.to_string()))
}

/// Constant-time comparison for the bearer token.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Live Admin Bearer or browser-session authentication for management routes.
async fn require_admin(State(state): State<Arc<AdminState>>, req: Request, next: Next) -> Response {
    if req.uri().path() == "/healthz"
        || (req.uri().path() == "/metrics" && state.app.cfg().metrics_unauthenticated)
        || req.uri().path() == crate::browser_sessions::SESSION_PATH
    {
        return next.run(req).await;
    }
    if req.uri().path() == "/api/v1/sync/trigger-path"
        || req.uri().path() == "/api/v1/library/requests"
        || req.uri().path().starts_with("/api/v1/library/requests/")
    {
        // Independent secret, never the admin token (architecture.md §7.2);
        // the handler authenticates and rate-limits on its own.
        return next.run(req).await;
    }
    match state
        .app
        .browser_sessions
        .authorize(&req, &state.app.cfg().admin_token)
    {
        Ok(()) => {
            let mut response = next.run(req).await;
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-store"),
            );
            response
        }
        Err(error) => session::reject_request(&req, error),
    }
}

// ---------------------------------------------------------------- healthz

async fn metrics(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    let text = crate::metrics::scrape(&state.app)
        .await
        .map_err(|_| ApiError::internal("metrics collection failed"))?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        text,
    )
        .into_response())
}

async fn healthz(State(state): State<Arc<AdminState>>) -> Response {
    let db = sqlx::query("SELECT 1").execute(&state.app.pool).await;
    let healthy = db.is_ok();
    let body = serde_json::json!({
        "status": if healthy { "ok" } else { "degraded" },
        "database": if healthy { "up" } else { "down" },
        "version": env!("CARGO_PKG_VERSION"),
        "revision": crate::BUILD_REVISION,
        "uptime_secs": (OffsetDateTime::now_utc() - state.app.started_at).whole_seconds(),
    });
    (
        if healthy {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(body),
    )
        .into_response()
}

mod accounts;
use accounts::*;

mod servers;
use servers::*;

mod prewarm;
use prewarm::*;

mod runs;
use runs::*;

mod webhook;
use webhook::*;

mod overview;
use overview::*;

mod approvals;
use approvals::*;

mod tasks;
use tasks::*;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_comparison_is_constant_time_and_strict() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert!(
            ct_eq(b"", b""),
            "length is not secret; the middleware rejects empty tokens before comparing"
        );
        assert!(!ct_eq(b"token ", b"token"));
    }

    #[test]
    fn absolute_paths_resolve_to_the_most_specific_task_root() {
        assert!(root_covers("/", "/anything/deep"));
        assert!(root_covers("/media", "/media"));
        assert!(root_covers("/media/", "/media/movies/x"));
        assert!(!root_covers("/media", "/media2"));
        assert!(!root_covers("/media/movies", "/media"));
        assert_eq!(longest_root(&[]), Ok(None));
        assert_eq!(longest_root(&[1, 7, 3]), Ok(Some(1)));
        assert_eq!(longest_root(&[7, 1, 7]), Err(2), "two tasks, same root");
        assert_eq!(longest_root(&[7, 7, 7]), Err(3));
    }

    #[test]
    fn webhook_paths_normalise_to_task_relative_directories() {
        let task = |root: &str| {
            SyncTask::rehydrate(SyncTaskParams {
                id: TaskId::generate(),
                name: "t".into(),
                account_id: AccountId::generate(),
                remote_root_id: FileId::new("0").unwrap(),
                remote_root_path: vane_core::path::RemotePath::new(root).unwrap(),
                local_root: vane_core::path::normalize_local_root("/tmp/vane-webhook-paths")
                    .unwrap(),
                delete_budget: DeleteBudget::DEFAULT,
                soft_delete_scans: 2,
                path_policy: vane_core::path::PathPolicy::default(),
                fsync_files: false,
                sync_options: Default::default(),
                cron_expr: None,
                incremental_cron_expr: None,
                enabled: true,
            })
            .unwrap()
        };
        let media = task("/media");
        assert_eq!(
            resolve_target(&media, "/media/movies/x/").unwrap(),
            "movies/x"
        );
        assert!(
            resolve_target(&media, "/media").is_err(),
            "the root itself is refused"
        );
        assert!(
            resolve_target(&media, "/elsewhere/x").is_err(),
            "outside the root"
        );
        assert_eq!(resolve_target(&media, " movies/x ").unwrap(), "movies/x");
        for bad in [
            "",
            "/",
            "/media/",
            "movies/",
            "../x",
            "movies//x",
            "/media//movies",
            "/media///movies",
            "a/./b",
        ] {
            assert!(resolve_target(&media, bad).is_err(), "{bad:?}");
        }
        // A task rooted at `/` owns every absolute path.
        let everything = task("/");
        assert_eq!(
            resolve_target(&everything, "/anything/deep").unwrap(),
            "anything/deep"
        );
        assert!(resolve_target(&everything, "/").is_err());
        assert!(resolve_target(&everything, "//movies").is_err());
    }

    #[test]
    fn selection_requires_explicit_ids_and_refuses_an_empty_list() {
        assert_eq!(selection(None).unwrap(), ApprovalSelection::All);
        let err = selection(Some(vec![])).unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        let id = uuid::Uuid::now_v7();
        assert_eq!(
            selection(Some(vec![id])).unwrap(),
            ApprovalSelection::Only(vec![vane_core::ids::PendingDeleteId::from_uuid(id)])
        );
    }

    #[test]
    fn task_fields_distinguish_absent_null_and_value_for_cron() {
        #[derive(Deserialize, Default)]
        struct Only {
            #[serde(flatten)]
            fields: SyncTaskFields,
        }
        let absent: Only = serde_json::from_str("{}").unwrap();
        assert_eq!(
            absent.fields.cron_expr, None,
            "absent keeps the current value"
        );
        let cleared: Only = serde_json::from_str(r#"{"cron_expr": null}"#).unwrap();
        assert_eq!(cleared.fields.cron_expr, Some(None), "null clears");
        let set: Only = serde_json::from_str(r#"{"cron_expr": "0 5 * * * *"}"#).unwrap();
        assert_eq!(set.fields.cron_expr, Some(Some("0 5 * * * *".to_owned())));
        // The incremental schedule follows the same three-state contract and
        // is independent of the full-scan schedule.
        let absent: Only = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.fields.incremental_cron_expr, None);
        let only_full: Only = serde_json::from_str(r#"{"cron_expr": null}"#).unwrap();
        assert_eq!(only_full.fields.incremental_cron_expr, None, "independent");
        let cleared: Only = serde_json::from_str(r#"{"incremental_cron_expr": null}"#).unwrap();
        assert_eq!(
            cleared.fields.incremental_cron_expr,
            Some(None),
            "null clears"
        );
        let set: Only =
            serde_json::from_str(r#"{"incremental_cron_expr": "*/10 * * * *"}"#).unwrap();
        assert_eq!(
            set.fields.incremental_cron_expr,
            Some(Some("*/10 * * * *".to_owned()))
        );
        assert_eq!(set.fields.cron_expr, None, "independent");
    }

    #[test]
    fn account_patch_merges_quota_keys_onto_stored_values() {
        let base = QuotaParams::phase1(0.5, 7.25);
        // Only the named key changes; every other knob keeps its value.
        let patch: AccountPatch = serde_json::from_str(r#"{"qpm": 30}"#).unwrap();
        assert!(patch.touches_quota());
        let merged = patch.merged_quota(base);
        assert_eq!(merged.qpm, 30);
        assert_eq!((merged.list_qps, merged.downurl_qps), (0.5, 7.25));
        assert_eq!(merged.qph, QuotaParams::DEFAULT.qph);
        assert_eq!(
            merged.playback_cooldown_secs,
            QuotaParams::DEFAULT.playback_cooldown_secs
        );
        // A patch without quota keys leaves the column alone.
        let patch: AccountPatch = serde_json::from_str(r#"{"name": "x"}"#).unwrap();
        assert!(!patch.touches_quota());
        assert_eq!(patch.merged_quota(base), base);
        assert!(patch.check_known().is_ok());
        // The request shape is flat: a body modelled on the *response*
        // (`{"limits": {...}}`) carries only unknown keys and is refused
        // loudly — never a silent 200 with nothing written.
        let nested: AccountPatch = serde_json::from_str(r#"{"limits": {"qpm": 30}}"#).unwrap();
        assert!(!nested.touches_quota(), "nested quota keys never count");
        let err = nested.check_known().unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert!(err.message.contains("\"limits\""), "{}", err.message);
        assert!(err.message.contains("flat"), "{}", err.message);
        let mixed: AccountPatch =
            serde_json::from_str(r#"{"qpm": 30,"bogus": 1,"zeta": 2}"#).unwrap();
        assert!(mixed.touches_quota(), "known keys are still parsed");
        let err = mixed.check_known().unwrap_err();
        assert!(
            err.message.contains("\"bogus\", \"zeta\""),
            "sorted, all named: {}",
            err.message
        );
        // Every Phase 2 key round-trips through the merge, and an out-of-range
        // value is caught by the domain validation afterwards.
        let patch: AccountPatch = serde_json::from_str(
            r#"{"qph":300,"p0_reserve_ratio":0.5,"p2_max_hour_utilization":0.8,"sync_cooldown_secs":3600,"playback_cooldown_secs":5}"#,
        )
        .unwrap();
        let merged = patch.merged_quota(base);
        assert_eq!(
            (merged.qpm, merged.qph, merged.p0_reserve_ratio),
            (base.qpm, 300, 0.5)
        );
        assert_eq!(
            (
                merged.p2_max_hour_utilization,
                merged.sync_cooldown_secs,
                merged.playback_cooldown_secs
            ),
            (0.8, 3_600, 5)
        );
        assert!(RateLimits::from_params(merged).is_ok());
        let bad: AccountPatch = serde_json::from_str(r#"{"p0_reserve_ratio": 0.1}"#).unwrap();
        assert!(RateLimits::from_params(bad.merged_quota(base)).is_err());
        // Output shape mirrors the column (flat, all eight keys).
        let out = limits_of(&AccountRow {
            quota_config: vane_db::json::QuotaConfigJson::from_params(merged).to_value(),
            ..sample_account_row()
        });
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["qpm"], base.qpm);
        assert_eq!(v["qph"], 300);
        assert_eq!(v["playback_cooldown_secs"], 5);
        assert_eq!(v.as_object().unwrap().len(), 8);
    }

    #[test]
    fn write_contracts_reject_unknown_fields_without_losing_flattened_task_fields() {
        fn strict<T: serde::de::DeserializeOwned>(value: serde_json::Value) {
            assert!(
                serde_json::from_value::<T>(value.clone()).is_ok(),
                "{value}"
            );
            let mut typo = value;
            typo["enabeld"] = serde_json::json!(true);
            assert!(serde_json::from_value::<T>(typo).is_err());
        }
        let id = Uuid::nil();
        strict::<MediaServerCreate>(
            serde_json::json!({"name":"s","server_kind":"EMBY","upstream_url":"http://localhost","api_key":"test"}),
        );
        strict::<MediaServerPatch>(serde_json::json!({"resolver_host":null,"enabled":false}));
        strict::<SyncTaskCreate>(
            serde_json::json!({"name":"t","account_id":id,"remote_root_id":"9223372036854775800","remote_root_path":"/Movies","local_root":"/media","enabled":false,"incremental_cron_expr":null,"soft_delete_scans":2}),
        );
        strict::<SyncTaskPatch>(
            serde_json::json!({"name":"changed","enabled":false,"incremental_cron_expr":"0 0 * * * *","max_component_bytes":240}),
        );
        strict::<RunRequest>(serde_json::json!({"mode":"FULL","directory":"/","force":true}));
        strict::<TriggerPathRequest>(serde_json::json!({"task_id":id,"path":"Movies"}));
        strict::<ApprovalRequest>(
            serde_json::json!({"task_id":id,"ids":[id],"skip_remote_recheck":false}),
        );
        strict::<RejectRequest>(serde_json::json!({"task_id":id,"ids":[id]}));
        strict::<BindingIn>(
            serde_json::json!({"media_server_id":id,"library_id":"9223372036854775800"}),
        );
    }

    /// Minimal row for `limits_of` — only `quota_config` is read.
    fn sample_account_row() -> AccountRow {
        AccountRow {
            id: Uuid::nil(),
            created_at: OffsetDateTime::UNIX_EPOCH,
            updated_at: OffsetDateTime::UNIX_EPOCH,
            name: "a".into(),
            driver_kind: "115".into(),
            status: "ACTIVE".into(),
            credentials_enc: Vec::new(),
            token_version: 1,
            refresh_token_expires_at: OffsetDateTime::UNIX_EPOCH,
            ip_scope: "GLOBAL".into(),
            quota_config: serde_json::Value::Null,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ResourcePage {
    #[serde(default)]
    retired: bool,
    after: Option<Uuid>,
}
