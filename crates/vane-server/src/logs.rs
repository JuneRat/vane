//! Bounded, credential-free operational logs. This is not sync-run audit storage.
//! Only reviewed messages and typed/allowlisted fields cross the Web boundary.
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    fmt::{self, Write},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tracing::{
    Event, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{Layer, layer::Context};
use uuid::Uuid;
use vane_core::node::NodeId;

mod messages;
mod playback;

pub const LOCAL_CAPACITY: usize = 2000;
pub const REPORT_CAPACITY: usize = 200;
const MAX_NODES: usize = 64;
const REMOTE_TTL: Duration = Duration::from_secs(3600);
const OMITTED: &str = "service event (unreviewed message omitted)";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Service,
    Playback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub level: Level,
    pub kind: Kind,
    pub target: String,
    pub message: String,
    pub fields: BTreeMap<String, String>,
    pub omitted_fields: u16,
}

impl Entry {
    fn valid(&self) -> bool {
        self.id.get_version_num() == 7
            && valid_target(&self.target)
            && self.fields.len() <= 24
            && self.fields.iter().all(|(k, v)| safe_field(k, v))
            && match self.kind {
                Kind::Playback => {
                    self.target == "vane_proxy::access" && self.message == "playback_access"
                }
                Kind::Service => {
                    self.target != "vane_proxy::access"
                        && (self.message == OMITTED
                            || messages::MESSAGES.contains(&self.message.as_str()))
                }
            }
    }
}

#[derive(Serialize)]
pub struct Item {
    pub node_id: NodeId,
    #[serde(flatten)]
    pub entry: Entry,
}

#[derive(Serialize)]
pub struct Source {
    pub node_id: NodeId,
    pub local: bool,
    pub stale: bool,
    pub capacity: usize,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_report_at: Option<OffsetDateTime>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub level: Option<Level>,
    pub kind: Option<Kind>,
    pub node_id: Option<NodeId>,
    pub q: Option<String>,
    pub before: Option<Uuid>,
    pub limit: Option<usize>,
}
impl Query {
    pub fn valid(&self) -> bool {
        (1..=200).contains(&self.limit.unwrap_or(100))
            && self
                .q
                .as_ref()
                .is_none_or(|q| q.chars().count() <= 128 && !q.chars().any(char::is_control))
    }
}

#[derive(Serialize)]
pub struct Page {
    pub items: Vec<Item>,
    pub next_before: Option<Uuid>,
    pub sources: Vec<Source>,
    pub scope: &'static str,
}

struct Remote {
    seen: Instant,
    wall: OffsetDateTime,
    items: Vec<Entry>,
}

pub struct LogStore {
    node: NodeId,
    local: Mutex<VecDeque<Entry>>,
    remote: Mutex<BTreeMap<NodeId, Remote>>,
}

impl LogStore {
    pub fn new(node: NodeId) -> Arc<Self> {
        Arc::new(Self {
            node,
            local: Mutex::new(VecDeque::new()),
            remote: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn layer(self: &Arc<Self>) -> Capture {
        Capture(self.clone())
    }

    fn push(&self, entry: Entry) {
        let mut rows = self.local.lock().unwrap_or_else(|e| e.into_inner());
        if rows.len() == LOCAL_CAPACITY {
            rows.pop_front();
        }
        rows.push_back(entry);
    }

    /// A replacement snapshot: repeated reports do not duplicate events.
    pub fn report(&self) -> Report {
        let rows = self.local.lock().unwrap_or_else(|e| e.into_inner());
        Report {
            node_id: self.node.clone(),
            items: rows.iter().rev().take(REPORT_CAPACITY).cloned().collect(),
        }
    }

    pub fn receive(&self, report: Report) -> bool {
        self.receive_at(report, Instant::now())
    }

    fn receive_at(&self, report: Report, now: Instant) -> bool {
        let mut ids = HashSet::new();
        if report.node_id == self.node
            || report.items.len() > REPORT_CAPACITY
            || report.items.iter().any(|e| !e.valid() || !ids.insert(e.id))
        {
            return false;
        }
        let mut nodes = self.remote.lock().unwrap_or_else(|e| e.into_inner());
        nodes.retain(|_, r| now.saturating_duration_since(r.seen) < REMOTE_TTL);
        if nodes.len() >= MAX_NODES && !nodes.contains_key(&report.node_id) {
            return false;
        }
        nodes.insert(
            report.node_id,
            Remote {
                seen: now,
                wall: OffsetDateTime::now_utc(),
                items: report.items,
            },
        );
        true
    }

    pub fn page(&self, query: &Query) -> Page {
        self.page_at(query, Instant::now())
    }

    fn page_at(&self, query: &Query, now: Instant) -> Page {
        let needle = query.q.as_deref().unwrap_or("").to_lowercase();
        let matches = |node: &NodeId, entry: &Entry| {
            query.node_id.as_ref().is_none_or(|n| n == node)
                && query.level.is_none_or(|v| entry.level >= v)
                && query.kind.is_none_or(|v| entry.kind == v)
                && query.before.is_none_or(|v| entry.id < v)
                && (needle.is_empty()
                    || entry.message.to_lowercase().contains(&needle)
                    || entry.target.to_lowercase().contains(&needle)
                    || entry
                        .fields
                        .iter()
                        .any(|(k, v)| format!("{k}={v}").to_lowercase().contains(&needle)))
        };
        let mut items: Vec<_> = self
            .local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|e| matches(&self.node, e))
            .map(|e| Item {
                node_id: self.node.clone(),
                entry: e.clone(),
            })
            .collect();
        let mut sources = vec![Source {
            node_id: self.node.clone(),
            local: true,
            stale: false,
            capacity: LOCAL_CAPACITY,
            last_report_at: None,
        }];
        let mut nodes = self.remote.lock().unwrap_or_else(|e| e.into_inner());
        nodes.retain(|_, r| now.saturating_duration_since(r.seen) < REMOTE_TTL);
        for (node, remote) in nodes.iter() {
            sources.push(Source {
                node_id: node.clone(),
                local: false,
                stale: now.saturating_duration_since(remote.seen) >= Duration::from_secs(90),
                capacity: REPORT_CAPACITY,
                last_report_at: Some(remote.wall),
            });
            items.extend(
                remote
                    .items
                    .iter()
                    .filter(|e| matches(node, e))
                    .map(|e| Item {
                        node_id: node.clone(),
                        entry: e.clone(),
                    }),
            );
        }
        drop(nodes);
        items.sort_unstable_by_key(|item| std::cmp::Reverse(item.entry.id));
        let limit = query.limit.unwrap_or(100).clamp(1, 200);
        let more = items.len() > limit;
        items.truncate(limit);
        Page {
            next_before: if more {
                items.last().map(|e| e.entry.id)
            } else {
                None
            },
            items,
            sources,
            scope: "recent_memory",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub node_id: NodeId,
    pub items: Vec<Entry>,
}

/// Standalone read router shares the live admin credential without requiring a DB.
pub fn router(store: Arc<LogStore>, token: crate::sidecar::TokenSource) -> axum::Router {
    use axum::response::IntoResponse;
    router_with_authorization(
        store,
        Arc::new(move |req| {
            if token().is_some_and(|value| crate::sidecar::bearer_matches(req, &value)) {
                Ok(())
            } else {
                Err(Box::new((axum::http::StatusCode::UNAUTHORIZED, axum::Json(serde_json::json!({"error":{"code":"unauthorized","message":"missing or invalid bearer token"}}))).into_response()))
            }
        }),
    )
}

pub type Authorizer =
    Arc<dyn Fn(&axum::extract::Request) -> Result<(), Box<axum::response::Response>> + Send + Sync>;
pub fn router_with_authorization(
    store: Arc<LogStore>,
    authorize_request: Authorizer,
) -> axum::Router {
    use axum::{
        Json,
        extract::{Query as AxumQuery, Request, State},
        http::{StatusCode, header},
        middleware::Next,
        response::{IntoResponse, Response},
    };
    #[derive(Clone)]
    struct StateData {
        store: Arc<LogStore>,
        authorize_request: Authorizer,
    }
    async fn authorize(State(state): State<StateData>, req: Request, next: Next) -> Response {
        let mut response = match (state.authorize_request)(&req) {
            Ok(()) => next.run(req).await,
            Err(response) => *response,
        };
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
        response
    }
    async fn list(
        State(state): State<StateData>,
        query: Result<AxumQuery<Query>, axum::extract::rejection::QueryRejection>,
    ) -> Response {
        let Ok(AxumQuery(query)) = query else {
            return invalid();
        };
        if !query.valid() {
            return invalid();
        }
        Json(state.store.page(&query)).into_response()
    }
    async fn failures(
        State(state): State<StateData>,
        query: Result<AxumQuery<playback::Query>, axum::extract::rejection::QueryRejection>,
    ) -> Response {
        let Ok(AxumQuery(query)) = query else {
            return invalid();
        };
        if !query.valid() {
            return invalid();
        }
        Json(state.store.failures(&query)).into_response()
    }
    fn invalid() -> Response {
        (
            StatusCode::BAD_REQUEST,
            Json(
                serde_json::json!({"error":{"code":"bad_request","message":"invalid log filters"}}),
            ),
        )
            .into_response()
    }
    let state = StateData {
        store,
        authorize_request,
    };
    axum::Router::new()
        .route("/api/v1/logs", axum::routing::get(list))
        .route("/api/v1/playback-failures", axum::routing::get(failures))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            authorize,
        ))
        .with_state(state)
}

pub struct Capture(Arc<LogStore>);
impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let meta = event.metadata();
        if !valid_target(meta.target()) {
            return;
        }
        let mut visitor = SafeVisitor::default();
        event.record(&mut visitor);
        let playback = meta.target() == "vane_proxy::access";
        let message = if playback {
            "playback_access".to_owned()
        } else {
            visitor.message.unwrap_or_else(|| OMITTED.into())
        };
        let level = match *meta.level() {
            tracing::Level::ERROR => Level::Error,
            tracing::Level::WARN => Level::Warn,
            tracing::Level::INFO => Level::Info,
            tracing::Level::DEBUG => Level::Debug,
            tracing::Level::TRACE => Level::Trace,
        };
        self.0.push(Entry {
            id: Uuid::now_v7(),
            at: OffsetDateTime::now_utc(),
            level,
            kind: if playback {
                Kind::Playback
            } else {
                Kind::Service
            },
            target: meta.target().into(),
            message,
            fields: visitor.fields,
            omitted_fields: visitor.omitted,
        });
    }
}

fn valid_target(target: &str) -> bool {
    target.len() <= 128
        && matches!(
            target.split("::").next(),
            Some(
                "vane"
                    | "vane_core"
                    | "vane_db"
                    | "vane_drivers"
                    | "vane_proxy"
                    | "vane_library_adapter"
                    | "vane_server"
            )
        )
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_:".contains(&b))
}

fn known_field(key: &str) -> bool {
    matches!(
        key,
        "server"
            | "server_id"
            | "task"
            | "task_id"
            | "account"
            | "run"
            | "file"
            | "entity"
            | "status"
            | "port"
            | "major"
            | "minor"
            | "accounts"
            | "aborted"
            | "aborted_runs"
            | "servers"
            | "seq"
            | "rows"
            | "count"
            | "attempts"
            | "attempt"
            | "code"
            | "version"
            | "elapsed_ms"
            | "listener"
            | "kind"
            | "method"
            | "action"
            | "reason"
            | "failure"
            | "role"
            | "mode"
            | "signal"
            | "class"
            | "domain"
    )
}

fn safe_field(key: &str, value: &str) -> bool {
    if value.len() > 96 {
        return false;
    }
    match key {
        "server" | "server_id" | "task" | "task_id" | "account" | "run" | "file" | "entity" => {
            value == "unknown" || Uuid::parse_str(value).is_ok()
        }
        "elapsed_ms" => value
            .parse::<f64>()
            .is_ok_and(|n| n.is_finite() && n >= 0.0),
        "port" | "major" | "minor" | "accounts" | "aborted" | "aborted_runs" | "servers"
        | "seq" | "rows" | "count" | "attempts" | "attempt" | "code" | "version" => {
            value.parse::<u64>().is_ok()
        }
        "status" => {
            value.parse::<u16>().is_ok_and(|n| (100..=599).contains(&n))
                || matches!(
                    value,
                    "ACTIVE"
                        | "COMPLETED"
                        | "PARTIAL"
                        | "FAILED"
                        | "CANCELLED"
                        | "PAUSED_COOLDOWN"
                        | "Completed"
                        | "Partial"
                        | "Failed"
                        | "Cancelled"
                        | "PausedCooldown"
                )
        }
        "listener" => matches!(value, "client" | "internal"),
        "kind" => matches!(value, "stream" | "download" | "manifest" | "resolve"),
        "method" => matches!(
            value,
            "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "PATCH" | "OPTIONS" | "OTHER"
        ),
        "action" => matches!(
            value,
            "redirect" | "origin" | "transcode" | "resolve" | "reject"
        ),
        "reason" => matches!(
            value,
            "method_not_allowed"
                | "invalid_path"
                | "resolver_scope"
                | "empty_scope"
                | "unknown_server"
                | "internal_resolve"
                | "invalid_redirect"
                | "streaming_manifest"
                | "missing_token"
                | "invalid_token"
                | "progressive_transcode"
                | "head_passthrough"
                | "authorization_lookup"
                | "unmanaged_source"
                | "task_scope"
                | "policy_user_lookup"
                | "playback_policy"
                | "direct_play"
                | "invalid_rewrite"
                | "file_not_found"
                | "ambiguous_file"
                | "link_rate_limited"
                | "resolver_upstream"
        ),
        "failure" => matches!(
            value,
            "unauthorized"
                | "forbidden"
                | "not_found"
                | "method_not_allowed"
                | "rate_limited"
                | "bad_gateway"
                | "unavailable"
                | "gateway_timeout"
                | "client_error"
                | "server_error"
                | "none"
        ),
        "role" => matches!(value, "all" | "core" | "proxy"),
        "mode" => matches!(
            value,
            "FULL" | "INCREMENTAL" | "EVENT" | "PATH_TRIGGER" | "FILE_REPAIR"
        ),
        "signal" => matches!(value, "SIGTERM" | "SIGINT"),
        "class" => matches!(value, "P0" | "P1" | "P2"),
        "domain" => matches!(value, "Sync" | "Playback"),
        _ => false,
    }
}

#[derive(Default)]
struct SafeVisitor {
    message: Option<String>,
    fields: BTreeMap<String, String>,
    omitted: u16,
}
impl SafeVisitor {
    fn value(&mut self, key: &str, value: &str) {
        if key == "message" && (value == "playback_access" || messages::MESSAGES.contains(&value)) {
            self.message = Some(value.into());
        } else if safe_field(key, value) && self.fields.len() < 24 {
            self.fields.insert(key.into(), value.into());
        } else {
            self.omitted = self.omitted.saturating_add(1);
        }
    }
}
impl Visit for SafeVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.value(field.name(), value);
    }
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() != "message" && !known_field(field.name()) {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        let mut buffer = BoundedText(String::new());
        if write!(&mut buffer, "{value:?}").is_ok() {
            self.value(field.name(), &buffer.0);
        } else {
            self.omitted = self.omitted.saturating_add(1);
        }
    }
}
struct BoundedText(String);
impl Write for BoundedText {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.0.len() + text.len() > 512 {
            return Err(fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
