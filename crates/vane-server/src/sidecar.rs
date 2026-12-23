//! Dedicated, credential-free core/proxy HTTP protocol. All netdisk work stays in core.
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use vane_media::{PathPrefixMapping, ServerKind};

use arc_swap::ArcSwap;
use async_trait::async_trait;
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use vane_core::{
    config::ProxyBootstrapConfig,
    entity::UpstreamUrl,
    enums::{DriverKind, QuotaClass},
    ids::{MediaServerId, PlayKey, TaskId},
    isolation::{ResolverCidr, ResolverIsolationMode, resolver_host},
    path::normalize_local_root,
    secret::SecretString,
    strm::InternalBase,
};
use vane_proxy::{
    LinkResolver, MediaServerRoute, ProxyConfig, ProxyState, ResolveError, ResolveRequest,
    ResolvedLink, ServerTable, playback::PlaybackObserver,
};

const BODY_LIMIT: usize = 2 * 1024 * 1024;
/// Serialized UTF-8 JSON limit, enforced by both the producer and consumer.
pub const SNAPSHOT_BODY_LIMIT: usize = BODY_LIMIT;
const MAX_PENDING: usize = 1024;
const MAX_BATCH: usize = 256;

#[derive(Debug, thiserror::Error)]
#[error("invalid core proxy snapshot")]
pub struct SnapshotError;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub version: u8,
    #[serde(default)]
    pub config_revision: u64,
    pub servers: Vec<Route>,
    pub task_roots: Vec<(uuid::Uuid, String)>,
    pub policy: Policy,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub id: uuid::Uuid,
    pub kind: String,
    pub upstream: String,
    pub route_host: Option<String>,
    pub listen_port: Option<u16>,
    pub resolver_host: Option<String>,
    pub resolver_allow_cidrs: Vec<String>,
    pub allowed_tasks: Vec<uuid::Uuid>,
    pub path_prefix_map: Vec<(String, String)>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub internal_bases: Vec<String>,
    pub trusted_proxy_hops: u32,
    pub head_passthrough: bool,
    pub resolver_isolation_mode: ResolverIsolationMode,
    #[serde(default)]
    pub playback_rules: Vec<vane_core::playback_policy::PlaybackRule>,
    #[serde(default)]
    pub direct_link_rewrites: Vec<vane_core::playback_policy::DirectLinkRewrite>,
}

impl Snapshot {
    pub fn capture(proxy: &ProxyState) -> Self {
        let state = proxy.snapshot();
        // Deduplicate exact tuples, never silently pick a root when the same
        // task ID has conflicting paths. Validation below rejects that case.
        let task_roots: BTreeSet<_> = state
            .servers
            .servers()
            .iter()
            .flat_map(|server| {
                server
                    .task_roots
                    .iter()
                    .map(|(id, root)| (id.as_uuid(), root.as_str()))
            })
            .collect();
        let mut servers: Vec<_> = state
            .servers
            .servers()
            .iter()
            .map(|s| {
                let mut allowed_tasks: Vec<_> =
                    s.allowed_tasks.iter().map(TaskId::as_uuid).collect();
                allowed_tasks.sort();
                Route {
                    id: s.id.as_uuid(),
                    kind: s.kind.as_str().into(),
                    upstream: s.upstream.as_str().into(),
                    route_host: s.route_host.clone(),
                    listen_port: s.listen_port,
                    resolver_host: s.resolver_host.clone(),
                    resolver_allow_cidrs: s
                        .resolver_allow_cidrs
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                    allowed_tasks,
                    path_prefix_map: s
                        .path_prefix_map
                        .iter()
                        .map(|m| (m.container().into(), m.host().into()))
                        .collect(),
                }
            })
            .collect();
        servers.sort_by_key(|s| s.id);
        Self {
            version: 2,
            config_revision: state.config_revision,
            servers,
            task_roots: task_roots
                .into_iter()
                .map(|(id, root)| (id, root.to_owned()))
                .collect(),
            policy: Policy {
                internal_bases: state
                    .cfg
                    .internal_bases
                    .iter()
                    .map(|b| b.as_str().into())
                    .collect(),
                trusted_proxy_hops: state.cfg.trusted_proxy_hops,
                head_passthrough: state.cfg.head_passthrough,
                resolver_isolation_mode: state.cfg.resolver_isolation_mode,
                playback_rules: state.cfg.playback_rules.rules().to_vec(),
                direct_link_rewrites: state.cfg.direct_link_rewrites.rules().to_vec(),
            },
        }
    }

    /// Bound allocation while serializing, including JSON escaping overhead.
    pub fn encoded(&self) -> Result<Vec<u8>, SnapshotError> {
        struct Bounded(Vec<u8>);
        impl std::io::Write for Bounded {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if buf.len() > SNAPSHOT_BODY_LIMIT.saturating_sub(self.0.len()) {
                    return Err(std::io::Error::other("snapshot exceeds size limit"));
                }
                self.0.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut writer = Bounded(Vec::new());
        serde_json::to_writer(&mut writer, self).map_err(|_| SnapshotError)?;
        Ok(writer.0)
    }

    /// Restore through every domain constructor, reject ambiguous routing identities.
    pub fn checked(self) -> Result<(ProxyConfig, ServerTable), SnapshotError> {
        let (_, cfg, table) = self.checked_with_revision()?;
        Ok((cfg, table))
    }

    /// Validate and return the database revision carried by this snapshot.
    pub fn checked_with_revision(self) -> Result<(u64, ProxyConfig, ServerTable), SnapshotError> {
        let revision = self.config_revision;
        if self.version != 2
            || self.servers.len() > 256
            || self.task_roots.len() > 10000
            || self.policy.internal_bases.is_empty()
            || self.policy.internal_bases.len() > 128
        {
            return Err(SnapshotError);
        }
        self.encoded()?;
        let mut roots = HashSet::new();
        let task_roots: Arc<[(TaskId, vane_core::path::LocalRoot)]> = self
            .task_roots
            .into_iter()
            .map(|(id, root)| {
                let id = TaskId::from_uuid(id);
                if !roots.insert(id) {
                    return Err(SnapshotError);
                }
                Ok((id, normalize_local_root(&root).map_err(|_| SnapshotError)?))
            })
            .collect::<Result<Vec<_>, _>>()?
            .into();
        let cfg = ProxyConfig {
            internal_bases: self
                .policy
                .internal_bases
                .iter()
                .map(|s| InternalBase::new(s).map_err(|_| SnapshotError))
                .collect::<Result<_, _>>()?,
            trusted_proxy_hops: self.policy.trusted_proxy_hops,
            head_passthrough: self.policy.head_passthrough,
            resolver_isolation_mode: self.policy.resolver_isolation_mode,
            playback_rules: vane_core::playback_policy::PlaybackPolicy::new(
                self.policy.playback_rules,
            )
            .map_err(|_| SnapshotError)?,
            direct_link_rewrites: vane_core::playback_policy::DirectLinkRewrites::new(
                self.policy.direct_link_rewrites,
            )
            .map_err(|_| SnapshotError)?,
            ..ProxyConfig::default()
        };
        let mut ids = HashSet::new();
        let mut hosts = HashSet::new();
        let mut resolver_hosts = HashSet::new();
        let mut ports = HashSet::new();
        let mut routes = Vec::new();
        for s in self.servers {
            if !ids.insert(s.id)
                || s.listen_port == Some(0)
                || (s.route_host.is_none() && s.listen_port.is_none())
                || s.allowed_tasks.len() > 10000
                || s.resolver_allow_cidrs.len() > 256
                || s.path_prefix_map.len() > 256
            {
                return Err(SnapshotError);
            }
            let route_host = s
                .route_host
                .map(|h| {
                    resolver_host(Some(&h))
                        .map_err(|_| SnapshotError)?
                        .ok_or(SnapshotError)
                })
                .transpose()?;
            let resolver_host = s
                .resolver_host
                .map(|h| {
                    resolver_host(Some(&h))
                        .map_err(|_| SnapshotError)?
                        .ok_or(SnapshotError)
                })
                .transpose()?;
            if route_host
                .as_ref()
                .is_some_and(|h| !hosts.insert(h.clone()))
                || resolver_host
                    .as_ref()
                    .is_some_and(|h| !resolver_hosts.insert(h.clone()))
                || (route_host.is_none() && s.listen_port.is_some_and(|p| !ports.insert(p)))
            {
                return Err(SnapshotError);
            }
            let tasks: HashSet<_> = s
                .allowed_tasks
                .iter()
                .copied()
                .map(TaskId::from_uuid)
                .collect();
            if tasks.len() != s.allowed_tasks.len() {
                return Err(SnapshotError);
            }
            if tasks.iter().any(|id| !roots.contains(id)) {
                return Err(SnapshotError);
            }
            routes.push(MediaServerRoute {
                id: MediaServerId::from_uuid(s.id),
                kind: s.kind.parse::<ServerKind>().map_err(|_| SnapshotError)?,
                upstream: UpstreamUrl::new(&s.upstream).map_err(|_| SnapshotError)?,
                route_host,
                listen_port: s.listen_port,
                resolver_host,
                resolver_allow_cidrs: s
                    .resolver_allow_cidrs
                    .iter()
                    .map(|s| ResolverCidr::new(s).map_err(|_| SnapshotError))
                    .collect::<Result<Vec<_>, _>>()?
                    .into(),
                allowed_tasks: Arc::new(tasks),
                task_roots: task_roots.clone(),
                path_prefix_map: s
                    .path_prefix_map
                    .iter()
                    .map(|(c, h)| PathPrefixMapping::new(c, h).map_err(|_| SnapshotError))
                    .collect::<Result<Vec<_>, _>>()?
                    .into(),
            });
        }
        Ok((revision, cfg, ServerTable::new(routes)))
    }
}

pub type TokenSource = Arc<dyn Fn() -> Option<SecretString> + Send + Sync>;
pub struct CoreSidecar {
    pub proxy: Arc<ProxyState>,
    token: TokenSource,
    grants: Option<sqlx::PgPool>,
    pub nodes: Arc<crate::nodes::NodeRegistry>,
    pub logs: Option<Arc<crate::logs::LogStore>>,
}
impl CoreSidecar {
    pub fn with_grants(
        proxy: Arc<ProxyState>,
        pool: sqlx::PgPool,
        nodes: Arc<crate::nodes::NodeRegistry>,
        logs: Arc<crate::logs::LogStore>,
    ) -> Arc<Self> {
        Arc::new(Self {
            proxy,
            token: Arc::new(|| None),
            grants: Some(pool),
            nodes,
            logs: Some(logs),
        })
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn new(proxy: Arc<ProxyState>, token: TokenSource) -> Arc<Self> {
        Self::with_nodes(
            proxy,
            token,
            Arc::new(crate::nodes::NodeRegistry::default()),
        )
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn with_nodes(
        proxy: Arc<ProxyState>,
        token: TokenSource,
        nodes: Arc<crate::nodes::NodeRegistry>,
    ) -> Arc<Self> {
        Arc::new(Self {
            proxy,
            token,
            grants: None,
            nodes,
            logs: None,
        })
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn with_logs(
        proxy: Arc<ProxyState>,
        token: TokenSource,
        nodes: Arc<crate::nodes::NodeRegistry>,
        logs: Arc<crate::logs::LogStore>,
    ) -> Arc<Self> {
        Arc::new(Self {
            proxy,
            token,
            grants: None,
            nodes,
            logs: Some(logs),
        })
    }
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/internal/v1/proxy/snapshot", get(snapshot))
            .route("/internal/v1/proxy/resolve", post(resolve))
            .route("/internal/v1/proxy/playback-active", post(playback_active))
            .route(
                "/internal/v1/proxy/logs",
                post(log_report).layer(DefaultBodyLimit::max(1024 * 1024)),
            )
            .route(
                "/internal/v1/proxy/usage",
                post(usage_report).layer(DefaultBodyLimit::max(512 * 1024)),
            )
            .layer(DefaultBodyLimit::max(128 * 1024))
            .layer(axum::middleware::from_fn_with_state(
                self.clone(),
                authorize,
            ))
            .with_state(self.clone())
    }
}
async fn log_report(
    State(state): State<Arc<CoreSidecar>>,
    auth: Option<Extension<NodeAuth>>,
    body: Result<Json<crate::logs::Report>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let body = match body {
        Ok(Json(body)) => body,
        Err(error) => return failure(error.status(), "invalid_logs"),
    };
    if auth
        .as_ref()
        .is_some_and(|a| a.grant.node_id() != &body.node_id)
    {
        return failure(StatusCode::FORBIDDEN, "node_mismatch");
    }
    let Some(logs) = &state.logs else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !logs.receive(body) {
        return failure(StatusCode::BAD_REQUEST, "invalid_logs");
    }
    StatusCode::NO_CONTENT.into_response()
}
pub fn bearer_matches(req: &Request, expected: &SecretString) -> bool {
    let headers = req.headers().get_all(header::AUTHORIZATION);
    if headers.iter().count() != 1 {
        return false;
    }
    let Some(raw) = headers
        .iter()
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
    else {
        return false;
    };
    let (a, b) = (raw.trim().as_bytes(), expected.expose().as_bytes());
    !a.is_empty()
        && a.len() == b.len()
        && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
#[derive(Clone)]
struct NodeAuth {
    grant: vane_db::repos::proxy_grants::Grant,
    hash: String,
}
async fn current_auth(
    state: &CoreSidecar,
    auth: Option<&NodeAuth>,
    server: Option<uuid::Uuid>,
) -> Result<bool, vane_db::DbError> {
    match (&state.grants, auth) {
        (Some(pool), Some(auth)) => {
            if server.is_some_and(|id| !auth.grant.allows(id)) {
                return Ok(false);
            }
            vane_db::repos::proxy_grants::current(pool, &auth.grant, &auth.hash, server).await
        }
        (None, None) => Ok(true), // Test harnesses have no durable registry.
        _ => Ok(false),
    }
}
async fn authorize(
    State(state): State<Arc<CoreSidecar>>,
    mut req: Request,
    next: Next,
) -> Response {
    if let Some(pool) = &state.grants {
        let nodes = req.headers().get_all("x-vane-node-id");
        let tokens = req.headers().get_all(header::AUTHORIZATION);
        if nodes.iter().count() != 1 || tokens.iter().count() != 1 {
            return failure(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        let node = nodes
            .iter()
            .next()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| vane_core::node::NodeId::new(v).ok());
        let token = tokens
            .iter()
            .next()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .filter(|v| !v.is_empty() && v.len() <= 256);
        let (Some(node), Some(token)) = (node, token) else {
            return failure(StatusCode::UNAUTHORIZED, "unauthorized");
        };
        let hash = blake3::hash(token.as_bytes()).to_hex().to_string();
        match vane_db::repos::proxy_grants::authenticate(pool, &node, &hash).await {
            Ok(Some(grant)) => {
                req.extensions_mut().insert(NodeAuth { grant, hash });
            }
            Ok(None) => return failure(StatusCode::UNAUTHORIZED, "unauthorized"),
            Err(_) => return failure(StatusCode::SERVICE_UNAVAILABLE, "authorization_unavailable"),
        }
    } else {
        let Some(token) = (state.token)() else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if !bearer_matches(&req, &token) {
            return failure(StatusCode::UNAUTHORIZED, "unauthorized");
        }
    }
    next.run(req).await
}

fn failure(status: StatusCode, code: &'static str) -> Response {
    (status, Json(serde_json::json!({"error":{"code":code}}))).into_response()
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UsageReport {
    node_id: vane_core::node::NodeId,
    items: Vec<vane_proxy::usage::Row>,
}
async fn usage_report(
    State(state): State<Arc<CoreSidecar>>,
    auth: Option<Extension<NodeAuth>>,
    body: Result<Json<UsageReport>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let body = match body {
        Ok(Json(body)) => body,
        Err(error) => return failure(error.status(), "invalid_usage"),
    };
    if auth.as_ref().is_some_and(|a| {
        a.grant.node_id() != &body.node_id
            || body
                .items
                .iter()
                .any(|r| r.server_id.parse().map_or(true, |id| !a.grant.allows(id)))
    }) {
        return failure(StatusCode::FORBIDDEN, "node_scope");
    }
    if body.items.len() > 1024 || body.items.iter().any(|row| !row.valid()) {
        return failure(StatusCode::BAD_REQUEST, "invalid_usage");
    }
    let mut keys = HashSet::new();
    if body
        .items
        .iter()
        .any(|row| !keys.insert((&row.server_id, &row.task_id)))
    {
        return failure(StatusCode::BAD_REQUEST, "duplicate_usage");
    }
    state.nodes.record_usage(body.node_id, body.items);
    StatusCode::NO_CONTENT.into_response()
}
async fn snapshot(State(state): State<Arc<CoreSidecar>>, req: Request) -> Response {
    let node_headers = req.headers().get_all("x-vane-node-id");
    if node_headers.iter().count() > 1 {
        return failure(StatusCode::BAD_REQUEST, "invalid_node_id");
    }
    let node = match node_headers.iter().next() {
        Some(value) => match value
            .to_str()
            .ok()
            .and_then(|s| vane_core::node::NodeId::new(s).ok())
        {
            Some(id) => Some(id),
            None => return failure(StatusCode::BAD_REQUEST, "invalid_node_id"),
        },
        None => None,
    };
    let auth = req.extensions().get::<NodeAuth>();
    let mut snapshot = Snapshot::capture(&state.proxy);
    if let Some(auth) = auth {
        snapshot.servers.retain(|s| auth.grant.allows(s.id));
        let tasks: HashSet<_> = snapshot
            .servers
            .iter()
            .flat_map(|s| s.allowed_tasks.iter().copied())
            .collect();
        snapshot.task_roots.retain(|(id, _)| tasks.contains(id));
        snapshot.policy.resolver_isolation_mode = ResolverIsolationMode::Strict;
    }
    let Ok(bytes) = snapshot.encoded() else {
        return failure(StatusCode::SERVICE_UNAVAILABLE, "snapshot_too_large");
    };
    if snapshot.checked().is_err() {
        return failure(StatusCode::INTERNAL_SERVER_ERROR, "snapshot");
    }
    match current_auth(&state, auth, None).await {
        Ok(true) => {}
        Ok(false) => return failure(StatusCode::UNAUTHORIZED, "unauthorized"),
        Err(_) => return failure(StatusCode::SERVICE_UNAVAILABLE, "authorization_unavailable"),
    }
    let mut digest = blake3::Hasher::new();
    digest.update(&bytes);
    if let Some(auth) = auth {
        digest.update(auth.grant.node_id().as_str().as_bytes());
        digest.update(&auth.grant.generation().to_be_bytes());
    }
    let etag = format!("\"{}\"", digest.finalize().to_hex());
    if let Some(node) = node {
        let acknowledged = (req.headers().get_all(header::IF_NONE_MATCH).iter().count() == 1)
            .then(|| req.headers().get(header::IF_NONE_MATCH))
            .flatten()
            .and_then(|value| value.to_str().ok())
            .filter(|value| {
                value.len() == 66
                    && value.starts_with('"')
                    && value.ends_with('"')
                    && value[1..65].bytes().all(|b| b.is_ascii_hexdigit())
            })
            .map(str::to_owned);
        state
            .nodes
            .record_acknowledged(node, etag.clone(), acknowledged);
    }
    let matches = req
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|s| s.trim() == etag || s.trim() == "*"));
    let mut res = if matches {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
    };
    if let Ok(value) = etag.parse() {
        res.headers_mut().insert(header::ETAG, value);
    }
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    res
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveWire {
    version: u8,
    driver: String,
    user_id: String,
    play_key: String,
    media_server_id: Option<uuid::Uuid>,
    allowed_tasks: Option<Vec<uuid::Uuid>>,
    user_agent: String,
    client_ip: Option<std::net::IpAddr>,
    class: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkWire {
    location: String,
    expires_at: Option<time::OffsetDateTime>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ErrorWire {
    error: ErrorCode,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ErrorCode {
    code: String,
}
async fn resolve(
    State(state): State<Arc<CoreSidecar>>,
    auth: Option<Extension<NodeAuth>>,
    Json(wire): Json<ResolveWire>,
) -> Response {
    let (Ok(driver), Ok(user_id), Ok(key), Ok(class)) = (
        wire.driver.parse::<DriverKind>(),
        vane_core::ids::UserIdentity::parse(&wire.user_id),
        PlayKey::new(&wire.play_key),
        wire.class.parse::<QuotaClass>(),
    ) else {
        return failure(StatusCode::BAD_REQUEST, "invalid_request");
    };
    if wire.version != 2
        || wire.media_server_id.is_some() != wire.allowed_tasks.is_some()
        || wire.user_agent.len() > 8192
        || wire.allowed_tasks.as_ref().is_some_and(|a| a.len() > 10000)
        || !matches!(class, QuotaClass::Playback | QuotaClass::Background)
    {
        return failure(StatusCode::BAD_REQUEST, "invalid_request");
    }
    let auth = auth.as_ref().map(|a| &a.0);
    if auth.is_some() && wire.media_server_id.is_none() {
        return failure(StatusCode::NOT_FOUND, "not_found");
    }
    match current_auth(&state, auth, wire.media_server_id).await {
        Ok(true) => {}
        Ok(false) => return failure(StatusCode::NOT_FOUND, "not_found"),
        Err(_) => return failure(StatusCode::SERVICE_UNAVAILABLE, "authorization_unavailable"),
    }
    if wire.media_server_id.is_none()
        && state.proxy.cfg().resolver_isolation_mode == ResolverIsolationMode::Strict
    {
        return failure(StatusCode::NOT_FOUND, "not_found");
    }
    let tasks = wire
        .allowed_tasks
        .map(|ids| ids.into_iter().map(TaskId::from_uuid).collect());
    match state
        .proxy
        .resolver
        .resolve(ResolveRequest {
            driver,
            user_id,
            play_key: &key,
            media_server_id: wire.media_server_id.map(MediaServerId::from_uuid),
            allowed_tasks: tasks.as_ref(),
            user_agent: &wire.user_agent,
            client_ip: wire.client_ip,
            class,
        })
        .await
    {
        Ok(_)
            if wire.media_server_id.is_none()
                && state.proxy.cfg().resolver_isolation_mode == ResolverIsolationMode::Strict =>
        {
            failure(StatusCode::NOT_FOUND, "not_found")
        }
        Ok(link) => match current_auth(&state, auth, wire.media_server_id).await {
            Ok(true) => Json(LinkWire {
                location: link.location,
                expires_at: link.expires_at,
            })
            .into_response(),
            Ok(false) => failure(StatusCode::NOT_FOUND, "not_found"),
            Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE, "authorization_unavailable"),
        },
        Err(ResolveError::NotFound | ResolveError::Ambiguous { .. }) => {
            failure(StatusCode::NOT_FOUND, "not_found")
        }
        Err(ResolveError::RateLimited) => failure(StatusCode::SERVICE_UNAVAILABLE, "rate_limited"),
        Err(ResolveError::Upstream(_)) => failure(StatusCode::BAD_GATEWAY, "upstream"),
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sighting {
    play_key: String,
    age_ms: u64,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Activity {
    keys: Vec<Sighting>,
}
async fn playback_active(
    State(state): State<Arc<CoreSidecar>>,
    auth: Option<Extension<NodeAuth>>,
    Json(wire): Json<Activity>,
) -> Response {
    if wire.keys.len() > MAX_BATCH {
        return failure(StatusCode::BAD_REQUEST, "invalid_request");
    }
    let now = Instant::now();
    let ttl = state.proxy.playback().ttl();
    let mut keys = Vec::new();
    for entry in wire.keys {
        let Ok(key) = PlayKey::new(&entry.play_key) else {
            return failure(StatusCode::BAD_REQUEST, "invalid_request");
        };
        let age = Duration::from_millis(entry.age_ms);
        if age < ttl
            && let Some(seen) = now.checked_sub(age)
        {
            keys.push((key, seen));
        }
    }
    if let (Some(pool), Some(auth)) = (&state.grants, &auth) {
        let values: Vec<_> = keys.iter().map(|(k, _)| k.as_str().to_owned()).collect();
        let count: Result<i64, _> = sqlx::query_scalar("SELECT count(DISTINCT f.play_key) FROM media_files f JOIN task_media_servers b ON b.task_id=f.task_id JOIN proxy_grant_servers g ON g.server_id=b.media_server_id JOIN media_servers m ON m.id=g.server_id WHERE g.node_id=$1 AND f.play_key=ANY($2::text[]) AND f.status='ACTIVE' AND m.enabled")
            .bind(auth.grant.node_id().as_str()).bind(&values).fetch_one(pool).await;
        let unique: HashSet<_> = values.iter().collect();
        match count {
            Ok(count) if count == unique.len() as i64 => {}
            Ok(_) => return failure(StatusCode::FORBIDDEN, "node_scope"),
            Err(_) => return failure(StatusCode::SERVICE_UNAVAILABLE, "authorization_unavailable"),
        }
    }
    for (key, seen) in keys {
        state.proxy.playback().record_at(&key, seen);
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Debug, thiserror::Error)]
#[error("core communication failed")]
pub struct SidecarError;

pub struct RemoteLinkResolver {
    client: reqwest::Client,
    cfg: ArcSwap<ProxyBootstrapConfig>,
}
impl RemoteLinkResolver {
    pub fn new(cfg: ProxyBootstrapConfig) -> Result<Arc<Self>, SidecarError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| SidecarError)?;
        Ok(Arc::new(Self {
            client,
            cfg: ArcSwap::from_pointee(cfg),
        }))
    }
    pub fn config(&self) -> Arc<ProxyBootstrapConfig> {
        self.cfg.load_full()
    }
    pub fn reload(&self, cfg: ProxyBootstrapConfig) {
        self.cfg.store(Arc::new(cfg));
    }
    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let cfg = self.config();
        self.client
            .request(method, format!("{}{path}", cfg.core_url.as_str()))
            .bearer_auth(cfg.sidecar_token.expose())
            .header("X-Vane-Node-Id", cfg.node_id.as_str())
    }
    pub async fn report_logs(&self, store: &crate::logs::LogStore) -> Result<(), SidecarError> {
        let response = self
            .request(reqwest::Method::POST, "/internal/v1/proxy/logs")
            .timeout(Duration::from_secs(2))
            .json(&store.report())
            .send()
            .await
            .map_err(|_| SidecarError)?;
        if response.status() != reqwest::StatusCode::NO_CONTENT {
            return Err(SidecarError);
        }
        Ok(())
    }
}

/// Independent bounded telemetry: slow/failing core never delays route snapshots or playback.
pub fn spawn_log_reporter(
    remote: Arc<RemoteLinkResolver>,
    logs: Arc<crate::logs::LogStore>,
    mut stop: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => break,
                _ = tick.tick() => {
                    tokio::select! {
                        biased;
                        _ = stop.changed() => break,
                        _ = remote.report_logs(&logs) => {}}
                }
            }
        }
    })
}
async fn read_json<T: serde::de::DeserializeOwned>(
    mut response: reqwest::Response,
) -> Result<T, SidecarError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| SidecarError)? {
        if bytes.len() + chunk.len() > BODY_LIMIT {
            return Err(SidecarError);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| SidecarError)
}
#[async_trait]
impl LinkResolver for RemoteLinkResolver {
    async fn resolve(&self, req: ResolveRequest<'_>) -> Result<ResolvedLink, ResolveError> {
        let started = Instant::now();
        let result = self.resolve_inner(req).await;
        let outcome = match &result {
            Ok(_) => "ok",
            Err(ResolveError::NotFound | ResolveError::Ambiguous { .. }) => "not_found",
            Err(ResolveError::RateLimited) => "rate_limited",
            Err(ResolveError::Upstream(_)) => "error",
        };
        vane_core::metrics::core_resolve_duration(started.elapsed().as_secs_f64(), outcome);
        result
    }
}
impl RemoteLinkResolver {
    async fn resolve_inner(&self, req: ResolveRequest<'_>) -> Result<ResolvedLink, ResolveError> {
        #[cfg(feature = "capacity-tests")]
        let start = std::time::Instant::now();
        let wire = ResolveWire {
            version: 2,
            driver: req.driver.as_str().into(),
            user_id: req.user_id.as_str().into(),
            play_key: req.play_key.as_str().into(),
            media_server_id: req.media_server_id.map(|id| id.as_uuid()),
            allowed_tasks: req
                .allowed_tasks
                .map(|s| s.iter().map(TaskId::as_uuid).collect()),
            user_agent: req.user_agent.into(),
            client_ip: req.client_ip,
            class: req.class.as_str().into(),
        };
        let response = self
            .request(reqwest::Method::POST, "/internal/v1/proxy/resolve")
            .json(&wire)
            .send()
            .await
            .map_err(|_| ResolveError::Upstream("core unavailable".into()))?;
        #[cfg(feature = "capacity-tests")]
        crate::capacity_timing::rpc(start, response.headers());
        match response.status().as_u16() {
            200 => {
                let link: LinkWire = read_json(response)
                    .await
                    .map_err(|_| ResolveError::Upstream("invalid core response".into()))?;
                Ok(ResolvedLink {
                    location: link.location,
                    expires_at: link.expires_at,
                })
            }
            status @ (404 | 503 | 502) => {
                let error: ErrorWire = read_json(response)
                    .await
                    .map_err(|_| ResolveError::Upstream("invalid core response".into()))?;
                match (status, error.error.code.as_str()) {
                    (404, "not_found") => Err(ResolveError::NotFound),
                    (503, "rate_limited") => Err(ResolveError::RateLimited),
                    _ => Err(ResolveError::Upstream("core resolve failed".into())),
                }
            }
            _ => Err(ResolveError::Upstream("core resolve failed".into())),
        }
    }
}

pub struct SnapshotSync {
    remote: Arc<RemoteLinkResolver>,
    proxy: Arc<ProxyState>,
    // Serialize the conditional request through installation and acknowledgement.
    // An ETag always belongs to the snapshot that this synchronizer installed.
    etag: tokio::sync::Mutex<Option<String>>,
    health: Arc<SnapshotHealth>,
}
impl SnapshotSync {
    /// Fetch and validate the first snapshot before constructing the serving state.
    pub async fn bootstrap(remote: Arc<RemoteLinkResolver>) -> Result<Arc<Self>, SidecarError> {
        Self::bootstrap_with_health(remote, Arc::new(SnapshotHealth::default())).await
    }
    pub async fn bootstrap_with_health(
        remote: Arc<RemoteLinkResolver>,
        health: Arc<SnapshotHealth>,
    ) -> Result<Arc<Self>, SidecarError> {
        let result = Self::bootstrap_inner(remote, health).await;
        vane_core::metrics::snapshot_sync(if result.is_ok() { "ok" } else { "error" });
        result
    }
    async fn bootstrap_inner(
        remote: Arc<RemoteLinkResolver>,
        health: Arc<SnapshotHealth>,
    ) -> Result<Arc<Self>, SidecarError> {
        let response = remote
            .request(reqwest::Method::GET, "/internal/v1/proxy/snapshot")
            .send()
            .await
            .map_err(|_| SidecarError)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(SidecarError);
        }
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let snapshot: Snapshot = read_json(response).await?;
        let (revision, cfg, table) = snapshot.checked_with_revision().map_err(|_| SidecarError)?;
        let proxy = Arc::new(
            ProxyState::new_versioned(cfg, table, remote.clone(), revision)
                .map_err(|_| SidecarError)?,
        );
        health.mark(Instant::now());
        Ok(Arc::new(Self {
            remote,
            proxy,
            etag: tokio::sync::Mutex::new(etag),
            health,
        }))
    }
    pub fn proxy(&self) -> Arc<ProxyState> {
        self.proxy.clone()
    }
    pub fn age(&self) -> Option<Duration> {
        self.health.age_at(Instant::now())
    }
    pub async fn poll(&self) -> Result<bool, SidecarError> {
        let result = self.poll_inner().await;
        let body = UsageReport {
            node_id: self.remote.config().node_id.clone(),
            items: self.proxy.usage().rows(),
        };
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.remote
                .request(reqwest::Method::POST, "/internal/v1/proxy/usage")
                .json(&body)
                .send(),
        )
        .await;
        vane_core::metrics::snapshot_sync(match &result {
            Ok(true) => "ok",
            Ok(false) => "not_modified",
            Err(_) => "error",
        });
        result
    }
    async fn poll_inner(&self) -> Result<bool, SidecarError> {
        let mut applied_etag = self.etag.lock().await;
        let mut req = self
            .remote
            .request(reqwest::Method::GET, "/internal/v1/proxy/snapshot");
        if let Some(etag) = applied_etag.as_ref() {
            req = req.header(header::IF_NONE_MATCH, etag);
        }
        let response = req.send().await.map_err(|_| SidecarError)?;
        if response.status() == reqwest::StatusCode::NOT_MODIFIED {
            if applied_etag.is_none()
                || response
                    .headers()
                    .get(header::ETAG)
                    .is_some_and(|tag| tag.to_str().ok() != applied_etag.as_deref())
            {
                return Err(SidecarError);
            }
            self.health.mark(Instant::now());
            return Ok(false);
        }
        if response.status() != reqwest::StatusCode::OK {
            return Err(SidecarError);
        }
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let (revision, cfg, table) = read_json::<Snapshot>(response)
            .await?
            .checked_with_revision()
            .map_err(|_| SidecarError)?;
        if !self.proxy.set_snapshot_versioned(cfg, table, revision) {
            return Err(SidecarError);
        }
        *applied_etag = etag;
        self.health.mark(Instant::now());
        Ok(true)
    }
    pub fn spawn(
        self: &Arc<Self>,
        mut shutdown: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let state = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(state.remote.config().sidecar_poll_secs)) => {
                        tokio::select! {
                            _ = shutdown.changed() => break,
                            result = state.poll() => if result.is_err() {tracing::warn!("proxy snapshot sync failed; retaining last validated snapshot");}}
                    }
                }
            }
        })
    }
}
pub fn listen_ports(proxy: &ProxyState) -> HashSet<u16> {
    proxy
        .servers()
        .servers()
        .iter()
        .filter_map(|s| s.listen_port)
        .collect()
}

pub const SNAPSHOT_MAX_AGE: Duration = Duration::from_secs(90);
#[derive(Default)]
pub struct SnapshotHealth {
    validated: Mutex<Option<Instant>>,
}
impl SnapshotHealth {
    pub fn mark(&self, at: Instant) {
        *self.validated.lock().unwrap_or_else(|e| e.into_inner()) = Some(at);
    }
    pub fn age_at(&self, now: Instant) -> Option<Duration> {
        self.validated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|at| now.saturating_duration_since(at))
    }
    pub fn ready_at(&self, now: Instant) -> bool {
        self.age_at(now).is_some_and(|age| age < SNAPSHOT_MAX_AGE)
    }
}
pub struct ProxyOperations {
    proxy: std::sync::OnceLock<Arc<ProxyState>>,
    remote: Arc<RemoteLinkResolver>,
    health: Arc<SnapshotHealth>,
}
impl ProxyOperations {
    pub fn attach_proxy(&self, proxy: Arc<ProxyState>) {
        let _ = self.proxy.set(proxy);
    }
    pub fn new(remote: Arc<RemoteLinkResolver>, health: Arc<SnapshotHealth>) -> Arc<Self> {
        Arc::new(Self {
            remote,
            health,
            proxy: std::sync::OnceLock::new(),
        })
    }
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/healthz", get(proxy_health))
            .route("/metrics", get(proxy_metrics))
            .with_state(self.clone())
    }
}
async fn proxy_health(State(state): State<Arc<ProxyOperations>>) -> StatusCode {
    if state.health.ready_at(Instant::now()) {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}
async fn proxy_metrics(State(state): State<Arc<ProxyOperations>>, req: Request) -> Response {
    let cfg = state.remote.config();
    if !cfg.metrics_unauthenticated
        && !cfg
            .metrics_token
            .as_ref()
            .is_some_and(|token| bearer_matches(&req, token))
    {
        return failure(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let Ok(mut out) = vane_core::metrics::encode() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if let Some(proxy) = state.proxy.get() {
        out.push_str(&proxy.usage().prometheus());
    }
    out.push_str(&vane_core::metrics::node_info(
        &cfg.node_id,
        vane_core::node::NodeRole::Proxy,
    ));
    let age = state
        .health
        .age_at(Instant::now())
        .map(|age| age.as_secs_f64().to_string())
        .unwrap_or_else(|| "NaN".into());
    out.push_str(&format!("# HELP vane_proxy_snapshot_age_seconds Age of the last validated core snapshot.\n# TYPE vane_proxy_snapshot_age_seconds gauge\nvane_proxy_snapshot_age_seconds {age}\n"));
    (
        [
            (
                header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        out,
    )
        .into_response()
}

/// Bounded deduplicating queue, drained once per second; failures never delay playback.
#[derive(Default)]
pub struct PendingPlaybacks {
    entries: Mutex<BTreeMap<PlayKey, Instant>>,
}
impl PlaybackObserver for PendingPlaybacks {
    fn record(&self, key: &PlayKey, seen: Instant) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() < MAX_PENDING || entries.contains_key(key) {
            entries
                .entry(key.clone())
                .and_modify(|previous| *previous = (*previous).max(seen))
                .or_insert(seen);
        }
    }
}
impl PendingPlaybacks {
    pub async fn report(&self, remote: &RemoteLinkResolver) -> Result<(), SidecarError> {
        let batch: Vec<_> = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            (0..MAX_BATCH).filter_map(|_| entries.pop_first()).collect()
        };
        if batch.is_empty() {
            return Ok(());
        }
        let now = Instant::now();
        let wire = Activity {
            keys: batch
                .iter()
                .map(|(key, seen)| Sighting {
                    play_key: key.as_str().into(),
                    age_ms: now
                        .saturating_duration_since(*seen)
                        .as_millis()
                        .min(u128::from(u64::MAX)) as u64,
                })
                .collect(),
        };
        let ok = remote
            .request(reqwest::Method::POST, "/internal/v1/proxy/playback-active")
            .json(&wire)
            .send()
            .await
            .is_ok_and(|r| r.status() == reqwest::StatusCode::NO_CONTENT);
        if !ok {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            for (key, seen) in batch {
                if now.saturating_duration_since(seen) < Duration::from_secs(600)
                    && entries.len() < MAX_PENDING
                {
                    entries.entry(key).or_insert(seen);
                }
            }
            return Err(SidecarError);
        }
        Ok(())
    }
    pub fn spawn(
        self: &Arc<Self>,
        remote: Arc<RemoteLinkResolver>,
        mut shutdown: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let pending = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            loop {
                tokio::select! {
                    _ = shutdown.changed() => break,
                    _ = interval.tick() => {
                        tokio::select! {
                            _ = shutdown.changed() => break,
                            result = pending.report(&remote) => if result.is_err() {tracing::warn!("proxy playback activity report failed");}}
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;
    #[test]
    fn health_is_unready_until_validated_and_expires_at_the_threshold() {
        let state = SnapshotHealth::default();
        let now = Instant::now();
        assert!(!state.ready_at(now));
        assert_eq!(state.age_at(now), None);
        state.mark(now);
        assert!(state.ready_at(now));
        assert!(state.ready_at(now + SNAPSHOT_MAX_AGE - Duration::from_nanos(1)));
        assert!(!state.ready_at(now + SNAPSHOT_MAX_AGE));
    }
    struct FailureResolver;
    #[async_trait]
    impl LinkResolver for FailureResolver {
        async fn resolve(&self, req: ResolveRequest<'_>) -> Result<ResolvedLink, ResolveError> {
            Err(match req.play_key.as_str() {
                "missing" => ResolveError::NotFound,
                "ambiguous" => ResolveError::Ambiguous {
                    accounts: vec![uuid::Uuid::from_u128(123)],
                },
                "limited" => ResolveError::RateLimited,
                _ => ResolveError::Upstream("private-token database://secret".into()),
            })
        }
    }
    #[tokio::test]
    async fn resolve_wire_uses_fixed_errors_and_activity_rejects_invalid_batches() {
        let proxy = Arc::new(
            ProxyState::new(
                ProxyConfig::default(),
                ServerTable::default(),
                Arc::new(FailureResolver),
            )
            .unwrap(),
        );
        let router = CoreSidecar::new(
            proxy.clone(),
            Arc::new(|| Some(SecretString::new("sidecar"))),
        )
        .router();
        for (key, status, code) in [
            ("missing", 404, "not_found"),
            ("ambiguous", 404, "not_found"),
            ("limited", 503, "rate_limited"),
            ("upstream", 502, "upstream"),
        ] {
            let body = serde_json::json!({"version":2,"media_server_id":null,"driver":"115","user_id":"42","play_key":key,"allowed_tasks":null,"user_agent":"private-user-agent","client_ip":null,"class":QuotaClass::Playback.as_str()});
            let req = Request::builder()
                .method("POST")
                .uri("/internal/v1/proxy/resolve")
                .header("authorization", "Bearer sidecar")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let response = router.clone().oneshot(req).await.unwrap();
            assert_eq!(response.status(), status);
            let bytes = axum::body::to_bytes(response.into_body(), BODY_LIMIT)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                serde_json::json!({"error":{"code":code}})
            );
        }
        let req=Request::builder().method("POST").uri("/internal/v1/proxy/playback-active").header("authorization","Bearer sidecar").header("content-type","application/json").body(axum::body::Body::from(serde_json::json!({"keys":[{"play_key":"valid","age_ms":0},{"play_key":"bad/key","age_ms":0}]}).to_string())).unwrap();
        assert_eq!(router.oneshot(req).await.unwrap().status(), 400);
        assert!(proxy.playback().is_empty(), "invalid batch is atomic");
    }
    #[test]
    fn playback_queue_is_bounded_deduplicated_and_monotonic() {
        let pending = PendingPlaybacks::default();
        let at = Instant::now();
        let key = PlayKey::new("first").unwrap();
        pending.record(&key, at);
        pending.record(&key, at + Duration::from_secs(1));
        pending.record(&key, at);
        assert_eq!(
            pending.entries.lock().unwrap()[&key],
            at + Duration::from_secs(1)
        );
        for i in 0..MAX_PENDING + 10 {
            pending.record(&PlayKey::new(&format!("k{i}")).unwrap(), at);
        }
        assert_eq!(pending.entries.lock().unwrap().len(), MAX_PENDING);
    }
}
