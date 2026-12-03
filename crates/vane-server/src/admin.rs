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

use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::{
    CoreError,
    entity::{
        BudgetThresholds, DeleteBudget, MediaServer, MediaServerParams, PathPrefixMapping,
        QuotaParams, RateLimits, SyncTask, SyncTaskParams, UpstreamUrl,
    },
    enums::{AccountStatus, DriverKind, IpScope, ServerKind, SyncRunMode, SyncRunStatus},
    ids::{AccountId, FileId, MediaServerId, TaskId},
    path::{LocalRoot, validate_relative_path},
    secret::SecretString,
};
use vane_db::{
    DbError, LockDomain, PgAdvisoryLockGuard,
    repos::{accounts, media_servers, pending_deletes, sync_runs, sync_tasks},
    rows::{AccountRow, MediaServerRow, PendingDeleteRow, SyncRunRow, TaskMediaServerRow},
};
use vane_sync::{ApprovalOptions, ApprovalSelection, RunOptions, SyncError};

use crate::{
    App, ServerError,
    app::{normalize_root, remote_overlaps},
    auth_sessions::{SessionView, StartError},
};

#[path = "admin_diagnostics.rs"]
mod diagnostics;
#[path = "admin_directories.rs"]
mod directories;
#[path = "admin_events.rs"]
mod events;
#[path = "admin_files.rs"]
mod files;

/// Shared handler state.
pub struct AdminState {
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
        (
            self.status,
            Json(serde_json::json!({ "error": { "code": self.code, "message": self.message } })),
        )
            .into_response()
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
            SyncError::TaskNotFound(_) | SyncError::TaskDisabled(_) => {
                ApiError::not_found(e.to_string())
            }
            SyncError::TaskBusy(_) | SyncError::RepairSelection(_) => {
                ApiError::conflict(e.to_string())
            }
            SyncError::RecheckAborted(m) => ApiError::conflict(m),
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
            StartError::Driver(_) => {
                ApiError::new(StatusCode::BAD_GATEWAY, "upstream", e.to_string())
            }
        }
    }
}

type ApiResult<T> = Result<T, ApiError>;

/// Build the Admin API router.
pub fn router(app: Arc<App>) -> Router {
    let limiter = Arc::clone(&app.webhook_limiter);
    router_with(app, limiter)
}

/// [`router`] with an explicit webhook limiter (tests construct their own).
pub fn router_with(app: Arc<App>, webhook_limiter: Arc<crate::webhook::WebhookLimiter>) -> Router {
    let core = crate::sidecar::CoreSidecar::with_nodes(
        app.proxy.clone(),
        {
            let app = app.clone();
            Arc::new(move || app.cfg().sidecar_token.clone())
        },
        app.nodes.clone(),
    );
    let state = Arc::new(AdminState {
        diagnostics: tokio::sync::Semaphore::new(2),
        file_inspections: Arc::new(tokio::sync::Semaphore::new(2)),
        app,
        webhook_limiter,
    });
    Router::new()
        .route("/healthz", get(healthz))
        .route("/metrics", get(metrics))
        .route("/api/v1/nodes", get(nodes))
        .route("/api/v1/media-files", get(files::list))
        .route("/api/v1/media-files/{id}", get(files::detail))
        .route("/api/v1/sync-tasks/{id}/repair", post(files::repair))
        .route("/api/v1/sync/trigger-path", post(trigger_path))
        .route("/api/v1/accounts", get(accounts_list).post(accounts_create))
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
        .route(
            "/api/v1/sync-tasks/{id}/events/{job}",
            post(events::retry).delete(events::dismiss),
        )
        .route("/api/v1/accounts/115/device-code", post(device_code))
        .route("/api/v1/accounts/115/poll", post(device_poll))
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
            patch(server_patch).delete(server_delete),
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
        .route("/api/v1/pending-deletes", get(pending_list))
        .route("/api/v1/pending-deletes/approve", post(pending_approve))
        .route("/api/v1/pending-deletes/reject", post(pending_reject))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            require_bearer,
        ))
        .route("/", get(ui_index))
        .route("/assets/app.js", get(ui_js))
        .route("/assets/app.css", get(ui_css))
        .fallback(ui_fallback)
        .with_state(state)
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
async fn ui_index() -> Response {
    let mut response = static_asset(
        include_str!("../../../web/dist/index.html"),
        "text/html; charset=utf-8",
    );
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, axum::http::HeaderValue::from_static("default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"));
    response
}
async fn ui_js() -> Response {
    static_asset(
        include_str!("../../../web/dist/assets/app.js"),
        "text/javascript; charset=utf-8",
    )
}
async fn ui_css() -> Response {
    static_asset(
        include_str!("../../../web/dist/assets/app.css"),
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

/// Bearer authentication for everything but `/healthz`.
async fn require_bearer(
    State(state): State<Arc<AdminState>>,
    req: Request,
    next: Next,
) -> Response {
    if req.uri().path() == "/healthz"
        || (req.uri().path() == "/metrics" && state.app.cfg().metrics_unauthenticated)
    {
        return next.run(req).await;
    }
    if req.uri().path() == "/api/v1/sync/trigger-path" {
        // Independent secret, never the admin token (architecture.md §7.2);
        // the handler authenticates and rate-limits on its own.
        return next.run(req).await;
    }
    let expected = state.app.cfg().admin_token.expose().to_owned();
    let presented = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    if presented.is_some_and(|t| !t.is_empty() && ct_eq(t.as_bytes(), expected.as_bytes())) {
        next.run(req).await
    } else {
        ApiError::unauthorized().into_response()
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

// ---------------------------------------------------------------- accounts

/// `accounts.quota_config` as served to clients: the Phase 1 QPS pair plus the
/// Phase 2 three-channel knobs (architecture.md §5.3). Same flat snake_case
/// shape as the JSONB column.
#[derive(Serialize)]
struct LimitsOut {
    list_qps: f32,
    downurl_qps: f32,
    qpm: u32,
    qph: u32,
    p0_reserve_ratio: f32,
    p2_max_hour_utilization: f32,
    sync_cooldown_secs: u64,
    playback_cooldown_secs: u64,
}

impl From<QuotaParams> for LimitsOut {
    fn from(p: QuotaParams) -> Self {
        Self {
            list_qps: p.list_qps,
            downurl_qps: p.downurl_qps,
            qpm: p.qpm,
            qph: p.qph,
            p0_reserve_ratio: p.p0_reserve_ratio,
            p2_max_hour_utilization: p.p2_max_hour_utilization,
            sync_cooldown_secs: p.sync_cooldown_secs,
            playback_cooldown_secs: p.playback_cooldown_secs,
        }
    }
}

#[derive(Serialize)]
struct AccountOut {
    id: Uuid,
    name: String,
    driver_kind: String,
    status: String,
    ip_scope: String,
    limits: LimitsOut,
    #[serde(with = "time::serde::rfc3339")]
    refresh_token_expires_at: OffsetDateTime,
    token_version: i64,
    quota_state: serde_json::Value,
    events: serde_json::Value,
}

fn limits_of(row: &AccountRow) -> LimitsOut {
    // The stored value is echoed as-is — even one that no longer validates —
    // so an administrator can see exactly what is wrong; only a body that
    // does not even decode is shown as the documented defaults. Writes always
    // go through `RateLimits::from_params`, so this path never persists a bad
    // value.
    serde_json::from_value::<vane_db::json::QuotaConfigJson>(row.quota_config.clone())
        .ok()
        .map(|q| LimitsOut::from(q.to_params()))
        .unwrap_or_else(|| LimitsOut::from(QuotaParams::DEFAULT))
}

/// The raw stored parameters, for PATCH merging.
fn params_of(row: &AccountRow) -> QuotaParams {
    serde_json::from_value::<vane_db::json::QuotaConfigJson>(row.quota_config.clone())
        .map(|q| q.to_params())
        .unwrap_or_default()
}

async fn accounts_list(State(state): State<Arc<AdminState>>) -> ApiResult<Json<Vec<AccountOut>>> {
    let rows = accounts::list(&state.app.pool).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(account_out(&state.app, &row).await?);
    }
    Ok(Json(out))
}

async fn account_get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<AccountOut>> {
    let row = accounts::get(&state.app.pool, AccountId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    Ok(Json(account_out(&state.app, &row).await?))
}

async fn accounts_create() -> ApiResult<Json<serde_json::Value>> {
    Err(ApiError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "accounts are created only by POST /api/v1/accounts/115/device-code + poll after a successful authorization",
    ))
}

#[derive(Deserialize)]
struct AccountPatch {
    name: Option<String>,
    status: Option<String>,
    ip_scope: Option<String>,
    // `quota_config`: every key optional; absent keys keep their stored value.
    list_qps: Option<f32>,
    downurl_qps: Option<f32>,
    qpm: Option<u32>,
    qph: Option<u32>,
    p0_reserve_ratio: Option<f32>,
    p2_max_hour_utilization: Option<f32>,
    sync_cooldown_secs: Option<u64>,
    playback_cooldown_secs: Option<u64>,
    /// Anything else the client sent. Quota keys are accepted **flat** only
    /// (`{"qpm": 30}`); a body shaped like the response (`{"limits": {...}}`)
    /// must not be ignored silently — that would answer 200 and write nothing.
    #[serde(flatten)]
    unknown: serde_json::Map<String, serde_json::Value>,
}

impl AccountPatch {
    /// Reject unexpected keys before anything is validated or written.
    fn check_known(&self) -> ApiResult<()> {
        if self.unknown.is_empty() {
            return Ok(());
        }
        let mut keys: Vec<&str> = self.unknown.keys().map(String::as_str).collect();
        keys.sort_unstable();
        Err(ApiError::bad_request(format!(
            "unknown field(s) {} for an account; quota keys are sent flat ({{\"qpm\": 30}}), not nested under `limits`",
            keys.iter()
                .map(|k| format!("{k:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        )))
    }

    /// Whether the patch touches `quota_config` at all.
    fn touches_quota(&self) -> bool {
        [
            self.list_qps.is_some(),
            self.downurl_qps.is_some(),
            self.qpm.is_some(),
            self.qph.is_some(),
            self.p0_reserve_ratio.is_some(),
            self.p2_max_hour_utilization.is_some(),
            self.sync_cooldown_secs.is_some(),
            self.playback_cooldown_secs.is_some(),
        ]
        .into_iter()
        .any(|b| b)
    }

    /// Merge onto the stored parameters (absent keys keep their value).
    fn merged_quota(&self, current: QuotaParams) -> QuotaParams {
        QuotaParams {
            list_qps: self.list_qps.unwrap_or(current.list_qps),
            downurl_qps: self.downurl_qps.unwrap_or(current.downurl_qps),
            qpm: self.qpm.unwrap_or(current.qpm),
            qph: self.qph.unwrap_or(current.qph),
            p0_reserve_ratio: self.p0_reserve_ratio.unwrap_or(current.p0_reserve_ratio),
            p2_max_hour_utilization: self
                .p2_max_hour_utilization
                .unwrap_or(current.p2_max_hour_utilization),
            sync_cooldown_secs: self
                .sync_cooldown_secs
                .unwrap_or(current.sync_cooldown_secs),
            playback_cooldown_secs: self
                .playback_cooldown_secs
                .unwrap_or(current.playback_cooldown_secs),
        }
    }
}

async fn account_patch(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<AccountPatch>,
) -> ApiResult<Json<AccountOut>> {
    // A mis-shaped body (e.g. the nested `limits` of the response shape) is
    // refused loudly instead of answering 200 with nothing written.
    body.check_known()?;
    let account_id = AccountId::from_uuid(id);
    let row = accounts::get(&state.app.pool, account_id)
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    // Validate every field before the first write so a 400 never leaves a
    // partially applied patch behind.
    let name = match body.name.as_deref().map(str::trim) {
        Some("") => return Err(ApiError::bad_request("name must not be empty")),
        Some(n) if n.chars().count() > 128 || n.chars().any(char::is_control) => {
            return Err(ApiError::bad_request(
                "name must be 1..=128 characters without control characters",
            ));
        }
        Some(n) => {
            if let Some(other) = accounts::get_by_name(&state.app.pool, n).await?
                && other.id != account_id.as_uuid()
            {
                return Err(ApiError::conflict(format!(
                    "account name {n:?} is already taken"
                )));
            }
            Some(n.to_owned())
        }
        None => None,
    };
    let status = body
        .status
        .as_deref()
        .map(parse_enum::<AccountStatus>)
        .transpose()?;
    let scope = body
        .ip_scope
        .as_deref()
        .map(parse_enum::<IpScope>)
        .transpose()?;
    let limits = if body.touches_quota() {
        Some(
            RateLimits::from_params(body.merged_quota(params_of(&row)))
                .map_err(|e| ApiError::bad_request(e.to_string()))?,
        )
    } else {
        None
    };
    if let Some(n) = &name {
        accounts::set_name(&state.app.pool, account_id, n).await?;
    }
    if let Some(s) = status {
        accounts::set_status(&state.app.pool, account_id, s).await?;
    }
    if let Some(s) = scope {
        accounts::set_ip_scope(&state.app.pool, account_id, s).await?;
    }
    if let Some(l) = limits {
        accounts::set_limits(&state.app.pool, account_id, l).await?;
        // Live for the next admission — runs in flight and playback alike
        // (QPS buckets are rebuilt on a QPS change; windows and breakers stay).
        state.app.governor.configure(account_id, l);
    }
    let row = accounts::get(&state.app.pool, account_id)
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    Ok(Json(account_out(&state.app, &row).await?))
}

async fn account_out(app: &App, r: &AccountRow) -> ApiResult<AccountOut> {
    let id = AccountId::from_uuid(r.id);
    let stored = accounts::quota_state(&app.pool, id).await?;
    let date = |when: Option<OffsetDateTime>| {
        when.and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
    };
    let quota_state = serde_json::json!({
        "refresh_cooldown_until": date(stored.as_ref().and_then(|q| q.refresh_cooldown_until)),
        "sync_cooldown_until": date(stored.as_ref().and_then(|q| q.sync_cooldown_until)),
        "playback_cooldown_until": date(stored.as_ref().and_then(|q| q.playback_cooldown_until)),
        "window_snapshot": app.governor.snapshot(id).or_else(|| stored.map(|q| q.window_snapshot))
    });
    Ok(AccountOut {
        events: events::view(app, r.id).await?,
        quota_state,
        id: r.id,
        name: r.name.clone(),
        driver_kind: r.driver_kind.clone(),
        status: r.status.clone(),
        ip_scope: r.ip_scope.clone(),
        limits: limits_of(r),
        refresh_token_expires_at: r.refresh_token_expires_at,
        token_version: r.token_version,
    })
}

async fn account_delete(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let account_id = AccountId::from_uuid(id);
    if accounts::get(&state.app.pool, account_id).await?.is_none() {
        return Err(ApiError::not_found("account"));
    }
    let tasks = sync_tasks::list_for_account(&state.app.pool, account_id).await?;
    if !tasks.is_empty() {
        return Err(ApiError::conflict(format!(
            "account still owns {} task(s); delete them first",
            tasks.len()
        )));
    }
    accounts::delete(&state.app.pool, account_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------- 115 device flow

#[derive(Deserialize)]
struct DeviceCodeRequest {
    account_name: String,
    #[serde(default)]
    target_account_id: Option<Uuid>,
}

#[derive(Serialize)]
struct DeviceCodeResponse {
    session_id: String,
    qrcode_content: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

async fn device_code(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<DeviceCodeRequest>,
) -> ApiResult<Json<DeviceCodeResponse>> {
    if body.account_name.trim().is_empty() {
        return Err(ApiError::bad_request("account_name must not be empty"));
    }
    let app_id = state.app.cfg().open115_app_id;
    let view = state
        .app
        .sessions
        .start(
            Arc::clone(&state.app.open115),
            state.app.pool.clone(),
            Arc::clone(&state.app.key),
            app_id,
            body.account_name,
            body.target_account_id.map(AccountId::from_uuid),
        )
        .await?;
    Ok(Json(DeviceCodeResponse {
        session_id: view.session_id,
        qrcode_content: view
            .qrcode_content
            .ok_or_else(|| ApiError::internal("session without QR content"))?,
        expires_at: view.expires_at,
    }))
}

#[derive(Deserialize)]
struct PollRequest {
    session_id: String,
}

async fn device_poll(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<PollRequest>,
) -> ApiResult<Json<SessionView>> {
    state
        .app
        .sessions
        .get(&body.session_id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("session expired or unknown"))
}

// --------------------------------------------------------- media servers

#[derive(Serialize)]
struct PrefixMapOut {
    container: String,
    host: String,
}

#[derive(Deserialize)]
struct PrefixMapIn {
    container: String,
    host: String,
}

#[derive(Serialize)]
struct MediaServerOut {
    id: Uuid,
    name: String,
    server_kind: String,
    upstream_url: String,
    route_host: Option<String>,
    #[serde(default)]
    resolver_host: Option<String>,
    #[serde(default)]
    resolver_allow_cidrs: Vec<String>,
    listen_port: Option<u16>,
    path_prefix_map: Vec<PrefixMapOut>,
    enabled: bool,
    bound_tasks: Vec<Uuid>,
}

async fn server_out(pool: &sqlx::PgPool, row: MediaServerRow) -> ApiResult<MediaServerOut> {
    let map: Vec<PrefixMapOut> = vane_db::json::path_prefix_map_from_value(&row.path_prefix_map)
        .map_err(|e| ApiError::internal(e.to_string()))?
        .iter()
        .map(|m| PrefixMapOut {
            container: m.container().to_owned(),
            host: m.host().to_owned(),
        })
        .collect();
    let bound = media_servers::task_ids_for_server(pool, MediaServerId::from_uuid(row.id)).await?;
    Ok(MediaServerOut {
        id: row.id,
        name: row.name,
        server_kind: row.server_kind,
        upstream_url: row.upstream_url,
        route_host: row.route_host,
        resolver_host: row.resolver_host,
        resolver_allow_cidrs: serde_json::from_value::<Vec<vane_core::isolation::ResolverCidr>>(
            row.resolver_allow_cidrs,
        )
        .map_err(|_| ApiError::internal("invalid resolver CIDRs"))?
        .iter()
        .map(ToString::to_string)
        .collect(),
        listen_port: row.listen_port.and_then(|p| u16::try_from(p).ok()),
        path_prefix_map: map,
        enabled: row.enabled,
        bound_tasks: bound,
    })
}

async fn servers_list(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<Vec<MediaServerOut>>> {
    let rows = media_servers::list(&state.app.pool).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(server_out(&state.app.pool, r).await?);
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
struct MediaServerCreate {
    name: String,
    server_kind: String,
    upstream_url: String,
    api_key: String,
    #[serde(default)]
    route_host: Option<String>,
    #[serde(default)]
    resolver_host: Option<String>,
    #[serde(default)]
    resolver_allow_cidrs: Vec<String>,
    #[serde(default)]
    listen_port: Option<u16>,
    #[serde(default)]
    path_prefix_map: Vec<PrefixMapIn>,
    #[serde(default = "default_true")]
    enabled: bool,
}

fn default_true() -> bool {
    true
}

fn parse_resolver_cidrs(raw: Vec<String>) -> ApiResult<Vec<vane_core::isolation::ResolverCidr>> {
    raw.iter()
        .map(|value| {
            vane_core::isolation::ResolverCidr::new(value)
                .map_err(|e| ApiError::bad_request(e.to_string()))
        })
        .collect()
}

fn parse_prefix_map(map: Vec<PrefixMapIn>) -> ApiResult<Vec<PathPrefixMapping>> {
    map.into_iter()
        .map(|m| {
            PathPrefixMapping::new(&m.container, &m.host)
                .map_err(|e| ApiError::bad_request(e.to_string()))
        })
        .collect()
}

async fn servers_create(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<MediaServerCreate>,
) -> ApiResult<(StatusCode, Json<MediaServerOut>)> {
    let kind = parse_enum::<ServerKind>(&body.server_kind)?;
    let server = MediaServer::register(
        &body.name,
        kind,
        UpstreamUrl::new(&body.upstream_url).map_err(|e| ApiError::bad_request(e.to_string()))?,
        SecretString::new(body.api_key),
        body.route_host.as_deref(),
        body.listen_port,
        parse_prefix_map(body.path_prefix_map)?,
    )
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    // `register` always enables; honour an explicit `enabled = false`.
    let server = MediaServer::rehydrate(MediaServerParams {
        id: server.id(),
        name: server.name().to_owned(),
        server_kind: server.server_kind(),
        upstream_url: server.upstream_url().clone(),
        api_key: server.api_key().clone(),
        route_host: server.route_host().map(str::to_owned),
        resolver_host: body.resolver_host,
        resolver_allow_cidrs: parse_resolver_cidrs(body.resolver_allow_cidrs)?,
        listen_port: server.listen_port(),
        path_prefix_map: server.path_prefix_map().to_vec(),
        enabled: body.enabled,
    })
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let row = media_servers::insert(&state.app.pool, &server, &state.app.key).await?;
    state.app.reload_servers().await?;
    Ok((
        StatusCode::CREATED,
        Json(server_out(&state.app.pool, row).await?),
    ))
}

#[derive(Deserialize, Serialize)]
struct Library {
    #[serde(rename(deserialize = "Id"))]
    id: String,
    #[serde(rename(deserialize = "Name"))]
    name: String,
}

#[derive(Deserialize)]
struct LibraryList {
    #[serde(rename = "Items")]
    items: Vec<Library>,
}

async fn fetch_libraries(state: &AdminState, id: Uuid) -> ApiResult<Vec<Library>> {
    let row = media_servers::get(&state.app.pool, MediaServerId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("media server"))?;
    let server = row.into_domain(&state.app.key)?;
    let prefix = if server.server_kind() == ServerKind::Emby {
        "/emby"
    } else {
        ""
    };
    let url = format!(
        "{}{prefix}/Library/MediaFolders",
        server.upstream_url().as_str().trim_end_matches('/')
    );
    let failure = || {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "media_server_unavailable",
            "could not read the media server library list",
        )
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| failure())?;
    let mut response = client
        .get(url)
        .header("X-Emby-Token", server.api_key().expose())
        .send()
        .await
        .map_err(|_| failure())?;
    if matches!(response.status().as_u16(), 401 | 403) {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "media_server_unauthorized",
            format!(
                "media server denied library access ({}); verify the permissions of the API key issued by Auth/Keys",
                response.status().as_u16()
            ),
        ));
    }
    if !response.status().is_success() {
        return Err(failure());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
        if body.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(failure());
        }
        body.extend_from_slice(&chunk);
    }
    let data: LibraryList = serde_json::from_slice(&body).map_err(|_| failure())?;
    Ok(data.items)
}

async fn libraries(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Library>>> {
    Ok(Json(fetch_libraries(&state, id).await?))
}

async fn test_server(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    let libraries = fetch_libraries(&state, id).await?;
    Ok(Json(
        serde_json::json!({"connected":true,"libraries":libraries.len()}),
    ))
}

/// `Option<Option<T>>` PATCH semantics: absent = keep, `null` = clear.
fn double_option<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    let v = Option::<T>::deserialize(d)?;
    Ok(Some(v))
}

#[derive(Deserialize)]
struct MediaServerPatch {
    name: Option<String>,
    server_kind: Option<String>,
    upstream_url: Option<String>,
    api_key: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    route_host: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    resolver_host: Option<Option<String>>,
    resolver_allow_cidrs: Option<Vec<String>>,
    #[serde(default, deserialize_with = "double_option")]
    listen_port: Option<Option<u16>>,
    path_prefix_map: Option<Vec<PrefixMapIn>>,
    enabled: Option<bool>,
}

async fn server_patch(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<MediaServerPatch>,
) -> ApiResult<Json<MediaServerOut>> {
    let mid = MediaServerId::from_uuid(id);
    let row = media_servers::get(&state.app.pool, mid)
        .await?
        .ok_or_else(|| ApiError::not_found("media server"))?;
    let current = row.into_domain(&state.app.key)?;
    let kind = match &body.server_kind {
        Some(k) => parse_enum::<ServerKind>(k)?,
        None => current.server_kind(),
    };
    let updated = MediaServer::rehydrate(MediaServerParams {
        id: mid,
        name: body.name.unwrap_or_else(|| current.name().to_owned()),
        server_kind: kind,
        upstream_url: match &body.upstream_url {
            Some(u) => UpstreamUrl::new(u).map_err(|e| ApiError::bad_request(e.to_string()))?,
            None => current.upstream_url().clone(),
        },
        api_key: body
            .api_key
            .map(SecretString::new)
            .unwrap_or_else(|| current.api_key().clone()),
        route_host: match body.route_host {
            Some(v) => v,
            None => current.route_host().map(str::to_owned),
        },
        resolver_host: body
            .resolver_host
            .unwrap_or_else(|| current.resolver_host().map(str::to_owned)),
        resolver_allow_cidrs: match body.resolver_allow_cidrs {
            Some(raw) => parse_resolver_cidrs(raw)?,
            None => current.resolver_allow_cidrs().to_vec(),
        },
        listen_port: match body.listen_port {
            Some(v) => v,
            None => current.listen_port(),
        },
        path_prefix_map: match body.path_prefix_map {
            Some(m) => parse_prefix_map(m)?,
            None => current.path_prefix_map().to_vec(),
        },
        enabled: body.enabled.unwrap_or(current.enabled()),
    })
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    media_servers::update(&state.app.pool, &updated, &state.app.key).await?;
    state.app.reload_servers().await?;
    let row = media_servers::get(&state.app.pool, mid)
        .await?
        .ok_or_else(|| ApiError::not_found("media server"))?;
    Ok(Json(server_out(&state.app.pool, row).await?))
}

async fn server_delete(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    if !media_servers::delete(&state.app.pool, MediaServerId::from_uuid(id)).await? {
        return Err(ApiError::not_found("media server"));
    }
    state.app.reload_servers().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------------- sync tasks

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
struct ThresholdsJson {
    max_count: u32,
    min_count: u32,
    percent: u32,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
struct BudgetJson {
    #[serde(default = "default_video_thresholds")]
    video: ThresholdsJson,
    #[serde(default = "default_meta_thresholds")]
    meta: ThresholdsJson,
}

fn default_video_thresholds() -> ThresholdsJson {
    let t = BudgetThresholds::VIDEO_DEFAULT;
    ThresholdsJson {
        max_count: t.max_count(),
        min_count: t.min_count(),
        percent: t.percent(),
    }
}

fn default_meta_thresholds() -> ThresholdsJson {
    let t = BudgetThresholds::META_DEFAULT;
    ThresholdsJson {
        max_count: t.max_count(),
        min_count: t.min_count(),
        percent: t.percent(),
    }
}

fn budget_from(j: BudgetJson) -> Result<DeleteBudget, CoreError> {
    Ok(DeleteBudget {
        video: BudgetThresholds::new(j.video.max_count, j.video.min_count, j.video.percent)?,
        meta: BudgetThresholds::new(j.meta.max_count, j.meta.min_count, j.meta.percent)?,
    })
}

fn budget_to(b: DeleteBudget) -> BudgetJson {
    let f = |t: BudgetThresholds| ThresholdsJson {
        max_count: t.max_count(),
        min_count: t.min_count(),
        percent: t.percent(),
    };
    BudgetJson {
        video: f(b.video),
        meta: f(b.meta),
    }
}

#[derive(Serialize)]
struct SyncTaskOut {
    id: Uuid,
    name: String,
    account_id: Uuid,
    remote_root_id: String,
    remote_root_path: String,
    local_root: String,
    delete_budget: BudgetJson,
    soft_delete_scans: u32,
    max_component_bytes: usize,
    fsync_files: bool,
    cron_expr: Option<String>,
    /// Incremental-run schedule (P2-1.3); normalised like `cron_expr`.
    incremental_cron_expr: Option<String>,
    enabled: bool,
    last_run_seq: u64,
    /// Newest `user_utime` ingested by a finished incremental run; read-only.
    #[serde(with = "time::serde::rfc3339::option")]
    incremental_watermark: Option<OffsetDateTime>,
    has_records: bool,
}

async fn task_out(pool: &sqlx::PgPool, task: &SyncTask) -> ApiResult<SyncTaskOut> {
    let row = sync_tasks::get_row(pool, task.id())
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let watermark = row.incremental_watermark;
    let (_, seq) = sync_tasks::to_domain(row).map_err(|e| ApiError::internal(e.to_string()))?;
    let has_records = sync_tasks::has_records(pool, task.id()).await?;
    Ok(SyncTaskOut {
        id: task.id().as_uuid(),
        name: task.name().to_owned(),
        account_id: task.account_id().as_uuid(),
        remote_root_id: task.remote_root_id().as_str().to_owned(),
        remote_root_path: task.remote_root_path().as_str().to_owned(),
        local_root: task.local_root().as_str().to_owned(),
        delete_budget: budget_to(task.delete_budget()),
        soft_delete_scans: task.soft_delete_scans(),
        max_component_bytes: task.max_component_bytes(),
        fsync_files: task.fsync_files(),
        cron_expr: task.cron_expr().map(str::to_owned),
        incremental_cron_expr: task.incremental_cron_expr().map(str::to_owned),
        enabled: task.enabled(),
        last_run_seq: seq,
        incremental_watermark: watermark,
        has_records,
    })
}

/// Shared optional fields of create/patch.
#[derive(Deserialize, Clone, Default)]
struct SyncTaskFields {
    delete_budget: Option<BudgetJson>,
    soft_delete_scans: Option<u32>,
    max_component_bytes: Option<u32>,
    fsync_files: Option<bool>,
    /// Absent = keep, `null` = clear, a string = validate and store
    /// normalised (5-field expressions get the seconds field prefixed).
    #[serde(default, deserialize_with = "double_option")]
    cron_expr: Option<Option<String>>,
    /// Same semantics as `cron_expr`, same normalisation (P2-1.3 schedule).
    #[serde(default, deserialize_with = "double_option")]
    incremental_cron_expr: Option<Option<String>>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct SyncTaskCreate {
    name: String,
    account_id: Uuid,
    remote_root_id: String,
    remote_root_path: String,
    local_root: String,
    #[serde(flatten)]
    fields: SyncTaskFields,
}

#[derive(Deserialize)]
struct SyncTaskPatch {
    name: Option<String>,
    account_id: Option<Uuid>,
    remote_root_id: Option<String>,
    remote_root_path: Option<String>,
    local_root: Option<String>,
    #[serde(flatten)]
    fields: SyncTaskFields,
}

/// Reject a remote root that equals or nests another task's root of the same
/// account (database.md §2.4: same account, no overlapping directory trees).
async fn ensure_remote_disjoint(
    pool: &sqlx::PgPool,
    account: AccountId,
    remote_root_path: &str,
    exclude: Option<TaskId>,
) -> ApiResult<()> {
    for other in sync_tasks::list_for_account(pool, account).await? {
        if Some(other.id()) == exclude {
            continue;
        }
        if remote_overlaps(other.remote_root_path().as_str(), remote_root_path) {
            return Err(ApiError::conflict(format!(
                "remote root {remote_root_path:?} overlaps task {:?} ({:?}) of the same account",
                other.name(),
                other.remote_root_path().as_str()
            )));
        }
    }
    Ok(())
}

fn apply_fields(task: SyncTask, fields: &SyncTaskFields) -> ApiResult<SyncTask> {
    SyncTask::rehydrate(SyncTaskParams {
        id: task.id(),
        name: task.name().to_owned(),
        account_id: task.account_id(),
        remote_root_id: task.remote_root_id().clone(),
        remote_root_path: task.remote_root_path().clone(),
        local_root: task.local_root().clone(),
        delete_budget: match fields.delete_budget {
            Some(b) => budget_from(b).map_err(|e| ApiError::bad_request(e.to_string()))?,
            None => task.delete_budget(),
        },
        soft_delete_scans: fields.soft_delete_scans.unwrap_or(task.soft_delete_scans()),
        path_policy: match fields.max_component_bytes {
            Some(n) => vane_core::path::PathPolicy::new(n as usize)
                .map_err(|e| ApiError::bad_request(e.to_string()))?,
            None => task.path_policy(),
        },
        fsync_files: fields.fsync_files.unwrap_or(task.fsync_files()),
        cron_expr: match &fields.cron_expr {
            Some(Some(raw)) if !raw.trim().is_empty() => {
                return Err(ApiError::bad_request(
                    "全量扫描只能手动选择目录执行，不能配置 cron_expr",
                ));
            }
            _ => None,
        },
        // Identical contract for the incremental schedule (P2-1.3); errors
        // name this key, not `cron_expr`.
        incremental_cron_expr: match &fields.incremental_cron_expr {
            Some(c) => c
                .as_deref()
                .map(|raw| {
                    crate::scheduler::normalize_cron("incremental_cron_expr", raw)
                        .map_err(ApiError::bad_request)
                })
                .transpose()?
                .filter(|c| !c.is_empty()),
            None => task.incremental_cron_expr().map(str::to_owned),
        },
        enabled: fields.enabled.unwrap_or(task.enabled()),
    })
    .map_err(|e| ApiError::bad_request(e.to_string()))
}

async fn tasks_list(State(state): State<Arc<AdminState>>) -> ApiResult<Json<Vec<SyncTaskOut>>> {
    let tasks = sync_tasks::list(&state.app.pool).await?;
    let mut out = Vec::with_capacity(tasks.len());
    for t in &tasks {
        out.push(task_out(&state.app.pool, t).await?);
    }
    Ok(Json(out))
}

async fn prewarm_get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<crate::prewarm::View>> {
    let task = TaskId::from_uuid(id);
    sync_tasks::get(&state.app.pool, task)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    crate::prewarm::view(&state.app.pool, task)
        .await
        .map(Json)
        .map_err(|e| ApiError::internal(e.to_string()))
}

async fn prewarm_put(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<crate::prewarm::Settings>,
) -> ApiResult<Json<crate::prewarm::View>> {
    let policy = body.validate().map_err(ApiError::bad_request)?;
    let task = TaskId::from_uuid(id);
    let guard = PgAdvisoryLockGuard::acquire(&state.app.pool, LockDomain::SyncTask, id).await?;
    sync_tasks::get(&state.app.pool, task)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let next = if policy.enabled() {
        Some(
            crate::prewarm::next_schedule(&policy, OffsetDateTime::now_utc())
                .map_err(|e| ApiError::bad_request(e.to_string()))?,
        )
    } else {
        None
    };
    vane_db::repos::prewarm::configure(&state.app.pool, task, &policy, next).await?;
    guard.unlock().await?;
    crate::prewarm::view(&state.app.pool, task)
        .await
        .map(Json)
        .map_err(|e| ApiError::internal(e.to_string()))
}

async fn task_get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<SyncTaskOut>> {
    let task = sync_tasks::get(&state.app.pool, TaskId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    Ok(Json(task_out(&state.app.pool, &task).await?))
}

async fn tasks_create(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<SyncTaskCreate>,
) -> ApiResult<(StatusCode, Json<SyncTaskOut>)> {
    let account = accounts::get(&state.app.pool, AccountId::from_uuid(body.account_id))
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    if account.driver_kind != DriverKind::Open115.as_str() {
        return Err(ApiError::bad_request(
            "only the 115 driver is available in Phase 1",
        ));
    }
    let remote_root_id =
        FileId::new(&body.remote_root_id).map_err(|e| ApiError::bad_request(e.to_string()))?;
    ensure_remote_disjoint(
        &state.app.pool,
        AccountId::from_uuid(account.id),
        &body.remote_root_path,
        None,
    )
    .await?;
    let roots: Vec<LocalRoot> = sync_tasks::local_roots(&state.app.pool)
        .await?
        .iter()
        .map(|r| normalize_root(r).map_err(ApiError::from))
        .collect::<ApiResult<_>>()?;
    let max_bytes = body.fields.max_component_bytes.unwrap_or(240);
    // Root governance answers first: an unusable root is a 400, a root that
    // equals or nests another task's root is a 409 (database.md §2.5); every
    // other field problem is a 400 too.
    let normalized_root = parse_root(&body.local_root)?;
    SyncTask::ensure_root_disjoint(&normalized_root, &roots)
        .map_err(|e| ApiError::conflict(e.to_string()))?;
    let task = SyncTask::create(
        &body.name,
        AccountId::from_uuid(account.id),
        remote_root_id,
        &body.remote_root_path,
        &body.local_root,
        &roots,
        max_bytes,
    )
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let task = apply_fields(task, &body.fields)?;
    sync_tasks::insert(&state.app.pool, &task).await?;
    state.app.reload_servers().await?;
    Ok((
        StatusCode::CREATED,
        Json(task_out(&state.app.pool, &task).await?),
    ))
}

async fn task_patch(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<SyncTaskPatch>,
) -> ApiResult<Json<SyncTaskOut>> {
    let task_id = TaskId::from_uuid(id);
    // Shared with sync runs and delete approvals (database.md §2.4).
    let guard = PgAdvisoryLockGuard::acquire(&state.app.pool, LockDomain::SyncTask, id)
        .await
        .map_err(ApiError::from)?;
    let result = task_patch_locked(&state.app, task_id, body).await;
    if let Err(e) = guard.unlock().await {
        tracing::error!(error = %e, "advisory unlock failed after task PATCH; session detached");
    }
    result.map(Json)
}

async fn task_patch_locked(
    app: &Arc<App>,
    task_id: TaskId,
    body: SyncTaskPatch,
) -> ApiResult<SyncTaskOut> {
    let current = sync_tasks::get(&app.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let has_records = sync_tasks::has_records(&app.pool, task_id).await?;
    let ownership_changed = body
        .account_id
        .is_some_and(|a| a != current.account_id().as_uuid())
        || body
            .remote_root_id
            .as_deref()
            .is_some_and(|r| r != current.remote_root_id().as_str())
        || body
            .remote_root_path
            .as_deref()
            .is_some_and(|r| r != current.remote_root_path().as_str())
        || body
            .local_root
            .as_deref()
            .is_some_and(|l| l != current.local_root().as_str());
    if ownership_changed && has_records {
        return Err(ApiError::conflict(
            "task already has media_files/sync_runs/pending_deletes: account_id, remote_root_id, remote_root_path and local_root are immutable",
        ));
    }
    let account = match body.account_id {
        Some(a) => {
            let row = accounts::get(&app.pool, AccountId::from_uuid(a))
                .await?
                .ok_or_else(|| ApiError::not_found("account"))?;
            AccountId::from_uuid(row.id)
        }
        None => current.account_id(),
    };
    let remote_root_id = match &body.remote_root_id {
        Some(r) => FileId::new(r).map_err(|e| ApiError::bad_request(e.to_string()))?,
        None => current.remote_root_id().clone(),
    };
    let remote_root_path = body
        .remote_root_path
        .unwrap_or_else(|| current.remote_root_path().as_str().to_owned());
    let local_root = body
        .local_root
        .unwrap_or_else(|| current.local_root().as_str().to_owned());
    if ownership_changed {
        ensure_remote_disjoint(&app.pool, account, &remote_root_path, Some(task_id)).await?;
        let new_root: LocalRoot = parse_root(&local_root)?;
        let others: Vec<LocalRoot> = sync_tasks::list(&app.pool)
            .await?
            .iter()
            .filter(|t| t.id() != task_id)
            .map(|t| t.local_root().clone())
            .collect();
        SyncTask::ensure_root_disjoint(&new_root, &others)
            .map_err(|e| ApiError::conflict(e.to_string()))?;
    }
    let updated = SyncTask::rehydrate(SyncTaskParams {
        id: task_id,
        name: body.name.unwrap_or_else(|| current.name().to_owned()),
        account_id: account,
        remote_root_id,
        remote_root_path: vane_core::path::RemotePath::new(&remote_root_path)
            .map_err(|e| ApiError::bad_request(e.to_string()))?,
        local_root: parse_root(&local_root)?,
        delete_budget: current.delete_budget(),
        soft_delete_scans: current.soft_delete_scans(),
        path_policy: current.path_policy(),
        fsync_files: current.fsync_files(),
        cron_expr: current.cron_expr().map(str::to_owned),
        incremental_cron_expr: current.incremental_cron_expr().map(str::to_owned),
        enabled: current.enabled(),
    })
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let updated = apply_fields(updated, &body.fields)?;
    if ownership_changed {
        sync_tasks::update_all(&app.pool, &updated).await?;
    } else {
        sync_tasks::update(&app.pool, &updated).await?;
    }
    app.reload_servers().await?;
    task_out(&app.pool, &updated).await
}

async fn task_delete(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let guard = PgAdvisoryLockGuard::acquire(&state.app.pool, LockDomain::SyncTask, id)
        .await
        .map_err(ApiError::from)?;
    let deleted = sync_tasks::delete(&state.app.pool, TaskId::from_uuid(id)).await;
    if let Err(e) = guard.unlock().await {
        tracing::error!(error = %e, "advisory unlock failed after task DELETE; session detached");
    }
    if !deleted? {
        return Err(ApiError::not_found("sync task"));
    }
    state.app.reload_servers().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, Deserialize)]
struct BindingOut {
    task_id: Uuid,
    media_server_id: Uuid,
    library_id: Option<String>,
}

#[derive(Deserialize)]
struct BindingIn {
    media_server_id: Uuid,
    #[serde(default)]
    library_id: Option<String>,
}

#[derive(Deserialize)]
struct ConflictPage {
    after: Option<Uuid>,
    limit: Option<i64>,
}

async fn task_conflicts(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Query(page): Query<ConflictPage>,
) -> ApiResult<Json<serde_json::Value>> {
    let task = TaskId::from_uuid(id);
    sync_tasks::get(&state.app.pool, task)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let limit = page.limit.unwrap_or(50).clamp(1, 200);
    let mut rows =
        vane_db::repos::media_files::conflict_page(&state.app.pool, task, page.after, limit + 1)
            .await?;
    let next = if rows.len() > limit as usize {
        rows.pop();
        rows.last().map(|r| r.id().as_uuid())
    } else {
        None
    };
    let items: Vec<_> = rows.iter().map(|r| serde_json::json!({"id":r.id().as_uuid(),"status":r.status().as_str(),"file_id":r.file_id().as_str(),"remote_rel_path":r.remote_rel_path(),"local_rel_path":r.local_rel_path(),"pending_target_path":r.pending_target_path()})).collect();
    Ok(Json(serde_json::json!({"items":items,"next":next})))
}

async fn task_bindings(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<BindingOut>>> {
    let task = TaskId::from_uuid(id);
    if sync_tasks::get(&state.app.pool, task).await?.is_none() {
        return Err(ApiError::not_found("sync task"));
    }
    Ok(Json(
        media_servers::bindings_for_task(&state.app.pool, task)
            .await?
            .into_iter()
            .map(|b| BindingOut {
                task_id: b.task_id,
                media_server_id: b.media_server_id,
                library_id: b.library_id,
            })
            .collect(),
    ))
}

/// Replace the task's server bindings with the submitted set.
async fn task_bindings_put(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<Vec<BindingIn>>,
) -> ApiResult<Json<Vec<BindingOut>>> {
    let task = TaskId::from_uuid(id);
    if sync_tasks::get(&state.app.pool, task).await?.is_none() {
        return Err(ApiError::not_found("sync task"));
    }
    let mut bindings = Vec::with_capacity(body.len());
    for b in body {
        let server = MediaServerId::from_uuid(b.media_server_id);
        if media_servers::get(&state.app.pool, server).await?.is_none() {
            return Err(ApiError::not_found(format!(
                "media server {}",
                b.media_server_id
            )));
        }
        if let Some(lib) = &b.library_id
            && !vane_sync::notify::valid_library_id(lib)
        {
            return Err(ApiError::bad_request(
                "library_id must contain 1..=128 letters, digits, underscores or hyphens",
            ));
        }
        bindings.push((server, b.library_id));
    }
    let refs: Vec<(MediaServerId, Option<&str>)> =
        bindings.iter().map(|(s, l)| (*s, l.as_deref())).collect();
    media_servers::set_task_bindings(&state.app.pool, task, &refs).await?;
    state.app.reload_servers().await?;
    let rows: Vec<TaskMediaServerRow> =
        media_servers::bindings_for_task(&state.app.pool, task).await?;
    Ok(Json(
        rows.into_iter()
            .map(|b| BindingOut {
                task_id: b.task_id,
                media_server_id: b.media_server_id,
                library_id: b.library_id,
            })
            .collect(),
    ))
}

async fn bindings_all(State(state): State<Arc<AdminState>>) -> ApiResult<Json<Vec<BindingOut>>> {
    let mut out = Vec::new();
    for t in sync_tasks::list(&state.app.pool).await? {
        for b in media_servers::bindings_for_task(&state.app.pool, t.id()).await? {
            out.push(BindingOut {
                task_id: b.task_id,
                media_server_id: b.media_server_id,
                library_id: b.library_id,
            });
        }
    }
    Ok(Json(out))
}

#[derive(Deserialize, Default)]
struct RunRequest {
    #[serde(default)]
    force: bool,
    /// `FULL` (default, requires directory) or `INCREMENTAL`.
    /// Paused FULL requires a matching explicit directory to resume.
    #[serde(default)]
    mode: Option<String>,
    /// Explicit relative directory; "/" selects the task root.
    directory: Option<String>,
}

/// Parse a run mode a client may request; `PATH_TRIGGER` needs a target and
/// is only reachable through `POST /api/v1/sync/trigger-path`.
fn parse_run_mode(raw: Option<&str>) -> ApiResult<SyncRunMode> {
    let Some(m) = raw else {
        return Ok(SyncRunMode::Full);
    };
    match m.parse::<SyncRunMode>() {
        Ok(mode @ (SyncRunMode::Full | SyncRunMode::Incremental)) => Ok(mode),
        Ok(SyncRunMode::PathTrigger) => Err(ApiError::bad_request(
            "mode PATH_TRIGGER needs a target path: use POST /api/v1/sync/trigger-path",
        )),
        Ok(SyncRunMode::Event) => Err(ApiError::bad_request(
            "EVENT is dispatched by the event queue",
        )),
        Ok(SyncRunMode::FileRepair) => Err(ApiError::bad_request(
            "mode FILE_REPAIR needs selected files: use POST /api/v1/sync-tasks/{id}/repair",
        )),
        Err(_) => Err(ApiError::bad_request(format!(
            "mode must be FULL or INCREMENTAL, got {m:?}"
        ))),
    }
}

async fn task_run(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Option<Json<RunRequest>>,
) -> ApiResult<Json<serde_json::Value>> {
    let task_id = TaskId::from_uuid(id);
    let task = sync_tasks::get(&state.app.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let RunRequest {
        force,
        mode,
        directory,
    } = body.map(|Json(r)| r).unwrap_or_default();
    let mode = parse_run_mode(mode.as_deref())?;
    if !task.enabled() && !force {
        // Refuse here instead of spawning a run that would only fail.
        return Err(ApiError::from(SyncError::TaskDisabled(task_id)));
    }
    let opts = RunOptions {
        force,
        mode,
        ..RunOptions::default()
    };
    let target = if mode == SyncRunMode::Full {
        let raw = directory
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiError::bad_request("全量扫描必须明确指定 directory；/ 表示任务根目录")
            })?;
        if raw == "/" {
            Some("")
        } else {
            validate_relative_path(raw)
                .map_err(|_| ApiError::bad_request("directory 必须是任务内的相对目录，或 /"))?;
            Some(raw)
        }
    } else {
        if directory.is_some() {
            return Err(ApiError::bad_request("directory 只用于手动全量扫描"));
        }
        None
    };
    let run = state.app.engine.try_reserve(task_id, opts, target).await?;
    state.app.runs.spawn(async move {
        match run.run().await {
            Ok(outcome) => tracing::info!(task = %task_id, mode = %mode, status = ?outcome.report().status, "manual sync run finished"),
            Err(e) => tracing::warn!(task = %task_id, mode = %mode, error = %e, "manual sync run failed"),
        }
    });
    Ok(Json(
        serde_json::json!({ "status": "started", "task_id": id, "mode": mode.as_str() }),
    ))
}

// ------------------------------------------------------ path-trigger webhook

#[derive(Deserialize)]
struct TriggerPathRequest {
    /// Task to ingest into. Optional when `path` is absolute: the task is
    /// then the one whose `remote_root_path` contains it (exactly one).
    #[serde(default)]
    task_id: Option<Uuid>,
    /// Remote directory: relative to the task's remote root, or absolute
    /// (`/media/movies/…`) and then under the task's `remote_root_path`.
    path: String,
    #[serde(default)]
    force: bool,
}

/// Authenticate the webhook with its own secret (never the admin token).
/// The configured value is compared byte-for-byte in constant time; a blank
/// or missing header is refused. Without a configured secret the endpoint is
/// closed — a `404`, whatever the caller presents.
fn require_webhook_secret(state: &AdminState, headers: &header::HeaderMap) -> ApiResult<()> {
    let Some(secret) = state.app.cfg().webhook_secret.clone() else {
        return Err(ApiError::not_found(
            "sync trigger webhook is disabled: VANE_WEBHOOK_SECRET is not configured",
        ));
    };
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-vane-webhook-secret")
                .and_then(|v| v.to_str().ok())
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match presented {
        Some(p) if ct_eq(p.as_bytes(), secret.expose().as_bytes()) => Ok(()),
        _ => Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid webhook secret",
        )),
    }
}

/// Normalise a caller-supplied remote directory to a task-relative path.
fn resolve_target(task: &SyncTask, raw: &str) -> ApiResult<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 1024 || raw.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "path must be 1..=1024 bytes without control characters",
        ));
    }
    // Absolute paths may carry any number of trailing slashes (`/media/x/`);
    // a relative one names a directory exactly.
    let rel = if raw.starts_with('/') {
        let absolute = raw.trim_end_matches('/');
        let root = task.remote_root_path().as_str().trim_end_matches('/');
        if absolute == root {
            return Err(ApiError::bad_request(
                "path names the task root; trigger a FULL run instead",
            ));
        }
        absolute
            .strip_prefix(root)
            .and_then(|rest| rest.strip_prefix('/'))
            .ok_or_else(|| {
                ApiError::bad_request(format!(
                    "path {raw:?} is not under the task's remote root {:?}",
                    task.remote_root_path().as_str()
                ))
            })?
    } else {
        raw
    };
    validate_relative_path(rel).map_err(|e| ApiError::bad_request(format!("path {raw:?}: {e}")))?;
    if rel.split('/').count() > 64 {
        return Err(ApiError::bad_request("path exceeds 64 components"));
    }
    Ok(rel.to_owned())
}

/// `POST /api/v1/sync/trigger-path` (architecture.md §7.3): targeted
/// ingestion of one remote subtree. Authenticated with the independent
/// `VANE_WEBHOOK_SECRET`, entry-rate-limited, non-waiting: a `PATH_TRIGGER`
/// run is spawned and `202` returned. A `PAUSED_COOLDOWN` run of the task
/// is resumed first (priority rule) and the target left to the next call.
async fn trigger_path(
    State(state): State<Arc<AdminState>>,
    headers: header::HeaderMap,
    body: Option<Json<TriggerPathRequest>>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    // Entry limit first: a flooded endpoint must not even reach the secret
    // comparison, let alone spawn runs. `429` carries the wait.
    if let Err(wait) = state.webhook_limiter.admit() {
        vane_core::metrics::webhook("rate_limited");
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!(
                "too many trigger-path requests; retry in {} s",
                wait.as_secs().max(1)
            ),
        ));
    }
    require_webhook_secret(&state, &headers).inspect_err(|err| {
        if err.status == StatusCode::UNAUTHORIZED {
            vane_core::metrics::webhook("unauthorized");
        }
    })?;
    let Json(body) =
        body.ok_or_else(|| ApiError::bad_request("a JSON body with `path` is required"))?;
    let task = match body.task_id {
        Some(id) => {
            let t = TaskId::from_uuid(id);
            sync_tasks::get(&state.app.pool, t)
                .await?
                .ok_or_else(|| ApiError::not_found("sync task"))?
        }
        None => {
            if !body.path.trim_start().starts_with('/') {
                return Err(ApiError::bad_request(
                    "task_id is required unless `path` is absolute",
                ));
            }
            locate_task_by_path(&state, body.path.trim()).await?
        }
    };
    let target = resolve_target(&task, &body.path)?;
    if !task.enabled() && !body.force {
        return Err(ApiError::from(SyncError::TaskDisabled(task.id())));
    }
    let task_id = task.id();
    let opts = RunOptions {
        mode: SyncRunMode::PathTrigger,
        force: body.force,
        ..RunOptions::default()
    };
    let run = state
        .app
        .engine
        .try_reserve(task_id, opts, Some(&target))
        .await?;
    let resumed = run.is_resume();
    let mut response = serde_json::json!({ "task_id": task_id.as_uuid(), "path": target });
    response["status"] = if resumed {
        "resumed_paused_run"
    } else {
        "started"
    }
    .into();
    if !resumed {
        response["mode"] = SyncRunMode::PathTrigger.as_str().into();
    }
    state.app.runs.spawn(async move {
        match run.run().await {
            Ok(outcome) => tracing::info!(task = %task_id, path = %target, status = ?outcome.report().status, "path-trigger run finished"),
            Err(e) => tracing::warn!(task = %task_id, path = %target, error = %e, "path-trigger run failed"),
        }
    });
    Ok((StatusCode::ACCEPTED, Json(response)))
}

/// Whether a task's remote root contains the absolute remote path `abs`
/// (component-wise: `/media` covers `/media/x` but not `/media2`).
fn root_covers(root: &str, abs: &str) -> bool {
    let root = root.trim_end_matches('/');
    let root = if root.is_empty() { "/" } else { root };
    abs == root
        || abs
            .strip_prefix(root)
            .is_some_and(|r| root == "/" || r.starts_with('/'))
}

/// Among candidate roots given by their byte length, the unique longest one
/// wins: `Ok(Some(i))`. `Err(n)` when `n` roots tie for the longest (the same
/// directory on several accounts — not tellable apart), `Ok(None)` when there
/// is no candidate.
fn longest_root(lengths: &[usize]) -> std::result::Result<Option<usize>, usize> {
    let Some(&max) = lengths.iter().max() else {
        return Ok(None);
    };
    let mut best = None;
    let mut ties = 0usize;
    for (i, &len) in lengths.iter().enumerate() {
        if len != max {
            continue;
        }
        if best.is_none() {
            best = Some(i);
        } else {
            ties += 1;
        }
    }
    match (best, ties) {
        (Some(i), 0) => Ok(Some(i)),
        (Some(_), n) => Err(n + 1),
        (None, _) => Ok(None),
    }
}

/// The task an absolute remote path belongs to: every task whose remote
/// root contains it is a candidate, and the one with the **longest** root
/// wins ([`longest_root`]) — a task rooted at `/media/movies` owns
/// `/media/movies/x` more precisely than one rooted at `/media` or `/`.
/// Several tasks sharing that longest root cannot be told apart: the caller
/// must name `task_id` (`400`). No candidate is a `404`.
async fn locate_task_by_path(state: &AdminState, abs: &str) -> ApiResult<SyncTask> {
    let abs = abs.trim_end_matches('/');
    let abs = if abs.is_empty() { "/" } else { abs };
    let tasks = sync_tasks::list(&state.app.pool).await?;
    let mut candidates: Vec<SyncTask> = tasks
        .into_iter()
        .filter(|t| root_covers(t.remote_root_path().as_str(), abs))
        .collect();
    let lengths: Vec<usize> = candidates
        .iter()
        .map(|t| t.remote_root_path().as_str().trim_end_matches('/').len())
        .collect();
    match longest_root(&lengths) {
        Ok(Some(i)) => Ok(candidates.remove(i)),
        Ok(None) => Err(ApiError::not_found(format!("no sync task covers {abs:?}"))),
        Err(n) => Err(ApiError::bad_request(format!(
            "{n} sync tasks are rooted at the same directory covering {abs:?}; name one with task_id"
        ))),
    }
}

#[derive(Deserialize, Default)]
struct RunsQuery {
    task_id: Option<Uuid>,
    #[serde(default)]
    limit: Option<i64>,
    status: Option<String>,
    mode: Option<String>,
    before: Option<Uuid>,
}

#[derive(Serialize)]
struct SyncRunOut {
    scope_path: Option<String>,
    progress: Option<vane_sync::progress::RunProgress>,
    cancel_requested: bool,
    id: Uuid,
    task_id: Uuid,
    run_seq: i64,
    mode: String,
    status: String,
    failed_dirs: i32,
    baseline_video_count: i32,
    baseline_meta_count: i32,
    stats: serde_json::Value,
    error_summary: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    finished_at: Option<OffsetDateTime>,
}

fn run_out(r: SyncRunRow) -> SyncRunOut {
    SyncRunOut {
        scope_path: r.scope_path,
        progress: if r.progress.as_object().is_some_and(|v| !v.is_empty()) {
            serde_json::from_value(r.progress).ok()
        } else {
            None
        },
        cancel_requested: r.cancel_requested,
        id: r.id,
        task_id: r.task_id,
        run_seq: r.run_seq,
        mode: r.mode,
        status: r.status,
        failed_dirs: r.failed_dirs,
        baseline_video_count: r.baseline_video_count,
        baseline_meta_count: r.baseline_meta_count,
        stats: r.stats,
        error_summary: r.error_summary,
        started_at: r.started_at,
        finished_at: r.finished_at,
    }
}

async fn run_get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<SyncRunOut>> {
    let row = sync_runs::get(&state.app.pool, vane_core::ids::SyncRunId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("sync run not found"))?;
    Ok(Json(run_out(row)))
}

async fn runs_list(
    State(state): State<Arc<AdminState>>,
    Query(q): Query<RunsQuery>,
) -> ApiResult<Json<Vec<SyncRunOut>>> {
    let limit = q.limit.unwrap_or(20).clamp(1, 200);
    let status = q
        .status
        .as_deref()
        .map(parse_enum::<SyncRunStatus>)
        .transpose()?;
    let mode = q
        .mode
        .as_deref()
        .map(parse_enum::<SyncRunMode>)
        .transpose()?;
    let rows = sync_runs::list_page(
        &state.app.pool,
        q.task_id.map(TaskId::from_uuid),
        status,
        mode,
        q.before.map(vane_core::ids::SyncRunId::from_uuid),
        limit,
    )
    .await?;
    Ok(Json(rows.into_iter().map(run_out).collect()))
}

#[derive(Deserialize, Default)]
struct PendingQuery {
    task_id: Option<Uuid>,
}

#[derive(Serialize)]
struct PendingDeleteOut {
    id: Uuid,
    task_id: Uuid,
    sync_run_id: Uuid,
    sync_run_seq: i64,
    media_file_id: Uuid,
    file_id: String,
    file_category: String,
    local_rel_path: String,
    expected_row_version: i64,
    resolution: String,
}

fn pending_out(r: PendingDeleteRow) -> PendingDeleteOut {
    PendingDeleteOut {
        id: r.id,
        task_id: r.task_id,
        sync_run_id: r.sync_run_id,
        sync_run_seq: r.sync_run_seq,
        media_file_id: r.media_file_id,
        file_id: r.file_id,
        file_category: r.file_category,
        local_rel_path: r.local_rel_path,
        expected_row_version: r.expected_row_version,
        resolution: r.resolution,
    }
}

async fn pending_list(
    State(state): State<Arc<AdminState>>,
    Query(q): Query<PendingQuery>,
) -> ApiResult<Json<Vec<PendingDeleteOut>>> {
    let tasks: Vec<TaskId> = match q.task_id {
        Some(t) => vec![TaskId::from_uuid(t)],
        None => sync_tasks::list(&state.app.pool)
            .await?
            .iter()
            .map(|t| t.id())
            .collect(),
    };
    let mut out = Vec::new();
    for t in tasks {
        out.extend(
            pending_deletes::list_pending(&state.app.pool, t)
                .await?
                .into_iter()
                .map(pending_out),
        );
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
struct ApprovalRequest {
    task_id: Uuid,
    #[serde(default)]
    ids: Option<Vec<Uuid>>,
    #[serde(default)]
    skip_remote_recheck: bool,
}

fn selection(ids: Option<Vec<Uuid>>) -> ApiResult<ApprovalSelection> {
    match ids {
        None => Ok(ApprovalSelection::All),
        // An explicit empty list selects nothing. Treating it as "all" would
        // let a client whose filter matched no entry approve every frozen
        // deletion of the task; the whole batch must be asked for explicitly
        // by omitting `ids`.
        Some(ids) if ids.is_empty() => Err(ApiError::bad_request(
            "ids must name at least one pending entry; omit it to select all",
        )),
        Some(ids) => Ok(ApprovalSelection::Only(
            ids.into_iter()
                .map(vane_core::ids::PendingDeleteId::from_uuid)
                .collect(),
        )),
    }
}

async fn pending_approve(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<ApprovalRequest>,
) -> ApiResult<Json<vane_sync::ApprovalReport>> {
    let task_id = TaskId::from_uuid(body.task_id);
    let report = state
        .app
        .engine
        .approve_pending(
            task_id,
            selection(body.ids)?,
            ApprovalOptions {
                skip_remote_recheck: body.skip_remote_recheck,
            },
        )
        .await?;
    if !report.resolved.is_empty() {
        state.app.notifier.schedule(task_id);
    }
    Ok(Json(report))
}

#[derive(Deserialize)]
struct RejectRequest {
    task_id: Uuid,
    #[serde(default)]
    ids: Option<Vec<Uuid>>,
}

async fn pending_reject(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<RejectRequest>,
) -> ApiResult<Json<vane_sync::ApprovalReport>> {
    let report = state
        .app
        .engine
        .reject_pending(TaskId::from_uuid(body.task_id), selection(body.ids)?)
        .await?;
    Ok(Json(report))
}

async fn run_cancel(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let run_id = vane_core::ids::SyncRunId::from_uuid(id);
    let run = sync_runs::get(&state.app.pool, run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync run"))?;
    if !sync_runs::request_cancel(&state.app.pool, run_id).await? {
        return Err(ApiError::conflict("sync run already finished"));
    }
    // The engine observes the persisted flag at safe boundaries. This waiter
    // also settles paused runs and the race between pause and lock release.
    let pool = state.app.pool.clone();
    state.app.runs.spawn(async move {
        let result = async {
            loop {
                let Some(current) = sync_runs::get(&pool, run_id).await? else {
                    return Ok::<_, DbError>(());
                };
                if !matches!(
                    current.status()?,
                    SyncRunStatus::Running | SyncRunStatus::PausedCooldown
                ) {
                    return Ok(());
                }
                // Never pin a pool connection while waiting for a live run:
                // its executor still needs database access to finish safely.
                if let Some(lock) =
                    PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, run.task_id)
                        .await?
                {
                    sync_runs::finish_cancelled(&pool, run_id).await?;
                    lock.unlock().await?;
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        .await;
        if let Err(e) = result {
            tracing::warn!(error=%e, "could not settle cancelled sync run");
        }
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"status":"cancelling", "run_id":id})),
    ))
}

async fn prewarm_run(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<crate::prewarm::View>)> {
    let task_id = TaskId::from_uuid(id);
    let task = sync_tasks::get(&state.app.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    if !task.enabled() {
        return Err(ApiError::conflict("enable the task before prewarming"));
    }
    let account = accounts::get(&state.app.pool, task.account_id())
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    if account.status != AccountStatus::Active.as_str() {
        return Err(ApiError::conflict("account is not active"));
    }
    if media_servers::bindings_for_task(&state.app.pool, task_id)
        .await?
        .is_empty()
    {
        return Err(ApiError::conflict("bind a media server before prewarming"));
    }
    let lock = PgAdvisoryLockGuard::try_acquire(&state.app.pool, LockDomain::Prewarm, id)
        .await?
        .ok_or_else(|| ApiError::conflict("prewarm is already running"))?;
    let previous = crate::prewarm::view(&state.app.pool, task_id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let delay = if previous.state.status == crate::prewarm::Status::Error {
        previous.config.interval_secs.max(300)
    } else {
        previous.config.interval_secs
    };
    let not_before = previous
        .state
        .finished_at
        .map_or(OffsetDateTime::now_utc(), |finished| {
            finished + time::Duration::seconds(i64::from(delay))
        });
    let queued =
        vane_db::repos::prewarm::request_manual(&state.app.pool, task_id, not_before).await?;
    lock.unlock().await?;
    if !queued {
        return Err(ApiError::conflict("prewarm is already queued or running"));
    }
    let view = crate::prewarm::view(&state.app.pool, task_id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok((StatusCode::ACCEPTED, Json(view)))
}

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
