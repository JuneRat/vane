//! Bounded, credential-free operational logs. This is not sync-run audit storage.
//! Only reviewed messages and typed/allowlisted fields cross the Web boundary.
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    fmt::{self, Write},
    sync::{Arc, Mutex},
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

mod activity;
mod archive;
pub use activity::Category;
mod messages;
mod playback;

pub const LOCAL_CAPACITY: usize = 2000;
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
                        && (self.message == OMITTED || messages::describe(&self.message).is_some())
                }
            }
    }
}

#[derive(Serialize)]
pub struct Item {
    pub category: Category,
    pub summary: String,
    pub title: Option<String>,
    pub repeats: u32,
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
    pub category: Option<Category>,
    #[serde(default)]
    pub grouped: bool,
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

pub struct LogStore {
    node: NodeId,
    local: Mutex<VecDeque<Entry>>,
    download_titles: Mutex<VecDeque<(Uuid, String)>>,
    inventory: std::sync::OnceLock<sqlx::PgPool>,
    lookup: std::sync::OnceLock<tokio::sync::mpsc::Sender<(Uuid, vane_core::strm::PlayRef)>>,
    persisted: std::sync::atomic::AtomicBool,
}

impl LogStore {
    pub fn new(node: NodeId) -> Arc<Self> {
        Arc::new(Self {
            node,
            local: Mutex::new(VecDeque::new()),
            download_titles: Default::default(),
            inventory: Default::default(),
            lookup: Default::default(),
            persisted: Default::default(),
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

    pub fn page(&self, query: &Query) -> Page {
        self.describe_page(query, &Default::default())
    }

    fn describe_page(
        &self,
        query: &Query,
        names: &std::collections::HashMap<Uuid, String>,
    ) -> Page {
        let needle = query.q.as_deref().unwrap_or("").to_lowercase();
        let cutoff = OffsetDateTime::now_utc() - time::Duration::days(7);
        let matches = |node: &NodeId, entry: &Entry| {
            entry.at >= cutoff
                && query.node_id.as_ref().is_none_or(|n| n == node)
                && query.level.is_none_or(|v| entry.level >= v)
                && query.kind.is_none_or(|v| entry.kind == v)
        };
        let matches_text = |item: &Item| {
            let entry = &item.entry;
            query.category.is_none_or(|cat| item.category == cat)
                && (needle.is_empty()
                    || item.summary.to_lowercase().contains(&needle)
                    || item
                        .title
                        .as_ref()
                        .is_some_and(|t| t.to_lowercase().contains(&needle))
                    || entry.message.to_lowercase().contains(&needle)
                    || entry.target.to_lowercase().contains(&needle)
                    || entry
                        .fields
                        .iter()
                        .any(|(k, v)| format!("{k}={v}").to_lowercase().contains(&needle)))
        };
        let entries: Vec<_> = self
            .local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|e| matches(&self.node, e))
            .cloned()
            .collect();
        let titles: std::collections::HashMap<_, _> = self
            .download_titles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        let mut items: Vec<_> = entries
            .into_iter()
            .map(|entry| Item::describe(self.node.clone(), entry, names, &titles))
            .filter(matches_text)
            .collect();
        let sources = vec![Source {
            node_id: self.node.clone(),
            local: true,
            stale: false,
            capacity: LOCAL_CAPACITY,
            last_report_at: None,
        }];
        items.sort_unstable_by_key(|item| std::cmp::Reverse(item.entry.id));
        if query.grouped {
            activity::group(&mut items);
        }
        items.retain(|item| query.before.is_none_or(|v| item.entry.id < v));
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
            scope: self.scope(),
        }
    }
}

/// Standalone read router shares the live admin credential without requiring a DB.
pub fn router(store: Arc<LogStore>, token: crate::bearer::TokenSource) -> axum::Router {
    use axum::response::IntoResponse;
    router_with_authorization(
        store,
        Arc::new(move |req| {
            if token().is_some_and(|value| crate::bearer::bearer_matches(req, &value)) {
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
        Json(state.store.inventory_page(&query).await).into_response()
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
        let level = match visitor.fields.get("status").map(String::as_str) {
            Some("ABORTED_ERROR" | "DELETE_FROZEN" | "FAILED" | "Failed") => level.max(Level::Warn),
            _ => level,
        };
        let id = Uuid::now_v7();
        self.0.push(Entry {
            id,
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
        if playback
            && let Some(sender) = self.0.lookup.get()
            && let Some(reference) = vane_proxy::diagnostics::activity_reference()
        {
            let _ = sender.try_send((id, reference));
        }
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
                    | "vane_library"
                    | "vane_media"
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
            | "player"
            | "cache"
            | "cause"
            | "trace_id"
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
            | "ancestor_reads"
            | "source_reads"
            | "target_reads"
            | "trash_reads"
            | "child_reads"
            | "other_reads"
            | "reads"
            | "writes"
            | "batches"
            | "batched_items"
            | "verify_ms"
            | "quota_ms"
            | "cached_pages"
            | "full_checks"
            | "local_checks"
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
        "player" => matches!(
            value,
            "VidHub"
                | "Infuse"
                | "SenPlayer"
                | "Fileball"
                | "Jellyfin"
                | "Emby"
                | "Lavf"
                | "VLC"
                | "unknown"
        ),
        "cache" => matches!(
            value,
            "link_hit" | "link_recheck_hit" | "link_shared" | "link_miss" | "link_fetch"
        ),
        "cause" => matches!(
            value,
            "incomplete" | "http" | "protocol" | "storage" | "transport" | "schedule"
        ),
        "trace_id" => Uuid::parse_str(value).is_ok(),
        "server" | "server_id" | "task" | "task_id" | "account" | "run" | "file" | "entity" => {
            value == "unknown" || Uuid::parse_str(value).is_ok()
        }
        "elapsed_ms" => value
            .parse::<f64>()
            .is_ok_and(|n| n.is_finite() && n >= 0.0),
        "ancestor_reads" | "source_reads" | "target_reads" | "trash_reads" | "child_reads"
        | "other_reads" | "reads" | "writes" | "batches" | "batched_items" | "verify_ms"
        | "quota_ms" | "cached_pages" | "full_checks" | "local_checks" | "port" | "major"
        | "minor" | "accounts" | "aborted" | "aborted_runs" | "servers" | "seq" | "rows"
        | "count" | "attempts" | "attempt" | "code" | "version" => value.parse::<u64>().is_ok(),
        "status" => {
            value.parse::<u16>().is_ok_and(|n| (100..=599).contains(&n))
                || matches!(
                    value,
                    "ACTIVE"
                        | "COMPLETED"
                        | "PARTIAL"
                        | "FAILED"
                        | "ABORTED_ERROR"
                        | "DELETE_FROZEN"
                        | "CANCELLED"
                        | "NEEDS_REVIEW"
                        | "PAUSED_RATE_LIMIT"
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
        if key == "message" && (value == "playback_access" || messages::describe(value).is_some()) {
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
