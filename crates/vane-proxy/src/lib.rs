//! `vane-proxy` — Emby / Jellyfin reverse proxy and `/p/` resolver front end.
//!
//! Defines the `LinkResolver` port and implements the `/p/{driver}/{segment}`
//! route, the multi-instance 302 reverse proxy with two-layer authorization and
//! WebSocket pass-through. Zero DB / driver coupling: every lookup is delegated
//! to `LinkResolver` (docs/architecture.md §3–§4).

use std::{net::IpAddr, sync::Arc};

use arc_swap::ArcSwap;
use moka::future::Cache;

pub mod auth;
pub mod mapping;
pub mod p_route;
pub mod proxy;
pub mod redirect;
pub mod resolver;
pub mod router;
mod upstream;

pub use p_route::PRouteScope;
pub use resolver::{LinkResolver, ResolveError, ResolveRequest, ResolvedLink};
pub use router::{MediaServerRoute, ServerTable};

/// Local TCP port a request arrived on; inserted by the server crate so the
/// router can apply "same-port fallback" when `Host` does not match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalPort(pub u16);

/// Client IP as determined by the server crate according to `trusted_proxy_hops`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub IpAddr);

/// Static proxy policy (architecture.md §3–§4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    /// Every base recognised as Vane-managed in upstream `MediaSources` paths:
    /// the canonical `internal_base` first, then its aliases.
    pub internal_bases: Vec<vane_core::strm::InternalBase>,
    /// TTL of the `(server, item, source) → /p/` mapping cache (10 min).
    pub mapping_ttl: std::time::Duration,
    /// TTL of the per-user-token authorization cache (30–60 s).
    pub auth_ttl: std::time::Duration,
    /// Whether `HEAD` on a stream endpoint is passed through instead of 302.
    pub head_passthrough: bool,
    /// Reverse-proxy hops in front of Vane whose `X-Forwarded-For` is trusted
    /// (0 = use the peer address; never trust the header blindly, §7.2).
    pub trusted_proxy_hops: u32,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            internal_bases: Vec::new(),
            mapping_ttl: std::time::Duration::from_secs(10 * 60),
            auth_ttl: std::time::Duration::from_secs(45),
            head_passthrough: false,
            trusted_proxy_hops: 0,
        }
    }
}

/// Shared state behind both routers.
pub struct ProxyState {
    /// Static policy.
    pub cfg: ProxyConfig,
    /// `media_servers` routing table, swapped lock-free by the server crate.
    pub servers: ArcSwap<ServerTable>,
    /// Playback link source (implemented in `vane-server`).
    pub resolver: Arc<dyn LinkResolver>,
    upstream: upstream::UpstreamClient,
    /// Key `(media_server_id, blake3(token)[..16], item_id)` → authorized.
    auth_cache: Cache<auth::AuthKey, Option<vane_core::ids::TaskId>>,
    /// Key `(media_server_id, item_id, media_source_id)` → managed `/p/` source.
    mapping_cache: Cache<mapping::MappingKey, mapping::ManagedSource>,
}

impl std::fmt::Debug for ProxyState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyState")
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl ProxyState {
    /// Build state around a routing table and resolver.
    pub fn new(cfg: ProxyConfig, servers: ServerTable, resolver: Arc<dyn LinkResolver>) -> Self {
        let auth_cache = Cache::builder()
            .max_capacity(10_000)
            .time_to_live(cfg.auth_ttl)
            .build();
        let mapping_cache = Cache::builder()
            .max_capacity(50_000)
            .time_to_live(cfg.mapping_ttl)
            .build();
        Self {
            cfg,
            servers: ArcSwap::from_pointee(servers),
            resolver,
            upstream: upstream::UpstreamClient::new(),
            auth_cache,
            mapping_cache,
        }
    }

    /// Swap the routing table (Admin API write or `SIGHUP`).
    pub fn set_servers(&self, servers: ServerTable) {
        self.servers.store(Arc::new(servers));
    }

    /// Current routing table snapshot.
    #[must_use]
    pub fn servers(&self) -> Arc<ServerTable> {
        self.servers.load_full()
    }

    pub(crate) fn upstream(&self) -> &upstream::UpstreamClient {
        &self.upstream
    }

    pub(crate) fn auth_cache(&self) -> &Cache<auth::AuthKey, Option<vane_core::ids::TaskId>> {
        &self.auth_cache
    }

    pub(crate) fn mapping_cache(&self) -> &Cache<mapping::MappingKey, mapping::ManagedSource> {
        &self.mapping_cache
    }

    /// Router for the `:19798` resolver entry point.
    pub fn p_router(self: &Arc<Self>, scope: PRouteScope) -> axum::Router {
        p_route::router(self.clone(), scope)
    }

    /// Router for the `:8097` reverse-proxy entry point (fallback handler).
    pub fn proxy_router(self: &Arc<Self>) -> axum::Router {
        proxy::router(self.clone())
    }
}

/// Convenience alias.
pub type SharedState = Arc<ProxyState>;

/// Middleware: attach `LocalPort` and `ClientIp` from the connection info and
/// `X-Forwarded-For` (honouring `trusted_proxy_hops`) so routers can apply
/// port fallback and `ip_scope` cache isolation.
pub async fn attach_connection_info(
    axum::extract::State(state): axum::extract::State<SharedState>,
    connect_info: axum::extract::ConnectInfo<std::net::SocketAddr>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    req.extensions_mut()
        .insert(LocalPort(connect_info.0.port()));
    let ip = client_ip(&req, connect_info.0.ip(), state.cfg.trusted_proxy_hops);
    req.extensions_mut().insert(ClientIp(ip));
    next.run(req).await
}

/// Resolve the client IP: peer address, or the `trusted_proxy_hops`-th entry
/// counted from the right of `X-Forwarded-For`.
#[must_use]
pub fn client_ip(req: &axum::extract::Request, peer: IpAddr, trusted_proxy_hops: u32) -> IpAddr {
    if trusted_proxy_hops == 0 {
        return peer;
    }
    let hops = trusted_proxy_hops as usize;
    let Some(xff) = req
        .headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
    else {
        return peer;
    };
    let parts: Vec<&str> = xff.split(',').map(str::trim).collect();
    parts
        .len()
        .checked_sub(hops)
        .and_then(|idx| parts.get(idx))
        .and_then(|s| s.parse().ok())
        .unwrap_or(peer)
}
