//! `vane-proxy` — Emby / Jellyfin reverse proxy and `/p/` resolver front end.
//!
//! Defines the `LinkResolver` port and implements the `/p/{driver}/{user_id}/{segment}`
//! route, the multi-instance 302 reverse proxy with two-layer authorization and
//! WebSocket pass-through. Zero DB / driver coupling: every lookup is delegated
//! to `LinkResolver` (docs/architecture.md).

use std::{net::IpAddr, sync::Arc};

use arc_swap::ArcSwap;
use moka::future::Cache;

mod access;
pub mod auth;
pub mod diagnostics;
pub mod mapping;
pub mod p_route;
pub mod playback;
pub mod proxy;
pub mod redirect;
pub mod resolver;
pub mod router;
mod upstream;
#[cfg(test)]
mod upstream_tests;
pub mod usage;

pub use playback::ActivePlaybackWindow;
pub use resolver::{LinkResolver, ResolveError, ResolveRequest, ResolvedLink};
pub use router::{MediaServerRoute, ServerTable};

/// Local TCP port the listener was **bound** to; injected per listener by
/// `proxy_router(listen_port)` so the router can apply "same-port fallback"
/// when `Host` does not match. (A connection's peer port is the client's
/// ephemeral port and must never be used for this.)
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
    /// TTL of media mappings and shared playback hints (10 min).
    pub mapping_ttl: std::time::Duration,
    /// TTL of the per-user-token authorization cache (30–60 s).
    pub auth_ttl: std::time::Duration,
    /// Whether `HEAD` on a stream endpoint is passed through instead of 302.
    pub head_passthrough: bool,
    pub playback_rules: vane_core::playback_policy::PlaybackPolicy,
    pub direct_link_rewrites: vane_core::playback_policy::DirectLinkRewrites,
    /// Reverse-proxy hops in front of Vane whose `X-Forwarded-For` is trusted
    /// (0 = use the peer address; never trust the header blindly, §7.2).
    pub trusted_proxy_hops: u32,
    /// Direct peers permitted to use the internal resolver.
    pub resolver_mode: vane_core::isolation::ResolverMode,
    pub resolver_sources: Vec<vane_core::isolation::ResolverCidr>,
    /// How long a `:8097` sighting keeps a `play_key` "actively played" for
    /// the `:19798` P0 promotion (10 minutes, §5.3).
    pub active_playback_ttl: std::time::Duration,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            internal_bases: Vec::new(),
            mapping_ttl: std::time::Duration::from_secs(10 * 60),
            auth_ttl: std::time::Duration::from_secs(45),
            head_passthrough: false,
            playback_rules: Default::default(),
            direct_link_rewrites: Default::default(),
            trusted_proxy_hops: 0,
            resolver_mode: Default::default(),
            resolver_sources: Vec::new(),
            active_playback_ttl: std::time::Duration::from_secs(10 * 60),
        }
    }
}

/// The upstream HTTP client could not be built. Never falls back to a default
/// client: that would silently re-enable redirect following.
#[derive(Debug, thiserror::Error)]
#[error("proxy initialization failed: {0}")]
pub struct ProxyInitError(pub String);

/// Shared state behind both routers.
#[derive(Debug, Clone)]
pub struct ProxySnapshot {
    pub cfg: Arc<ProxyConfig>,
    pub servers: Arc<ServerTable>,
    /// Durable database revision captured with this route table.
    pub config_revision: u64,
}

pub struct ProxyState {
    /// Static policy; swapped lock-free by `set_config` (`SIGHUP`).
    snapshot: ArcSwap<ProxySnapshot>,
    routes_changed: tokio::sync::watch::Sender<()>,
    /// Playback link source (implemented in `vane-server`).
    pub resolver: Arc<dyn LinkResolver>,
    upstream: upstream::UpstreamClient,
    /// Per-user permission and sources from the same item lookup.
    auth_cache: Cache<auth::AuthKey, Arc<tokio::sync::Mutex<auth::Authorization>>>,
    /// Per-process random key used to derive unforgeable, token-scoped `DeviceId`
    /// tags for Emby `/emby/Sessions?DeviceId=` caller resolution.
    emby_session_key: [u8; 32],
    /// Short-TTL per-token user identity & action permission cache.
    user_policy_cache: Cache<auth::UserPolicyKey, Arc<tokio::sync::Mutex<auth::UserPolicySlot>>>,
    /// Shared hints affect scheduling only. Never use them for link selection.
    playback_hints: Cache<mapping::MappingKey, playback::PlaybackKey>,
    /// `play_key`s recently seen in playback on `:8097`; drives the P0/P2
    /// class hint for `:19798` lookups (§5.3).
    playback: ActivePlaybackWindow,
    usage: usage::Usage,
    pub diagnostics: diagnostics::Diagnostics,
}

impl std::fmt::Debug for ProxyState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyState")
            .field("cfg", &self.snapshot.load().cfg)
            .finish_non_exhaustive()
    }
}

impl ProxyState {
    /// Build state around a routing table and resolver.
    pub fn new(
        cfg: ProxyConfig,
        servers: ServerTable,
        resolver: Arc<dyn LinkResolver>,
    ) -> Result<Self, ProxyInitError> {
        Self::new_versioned(cfg, servers, resolver, 0)
    }

    /// Construct the initial policy and route table under their actual revision,
    /// before the state is exposed to requests or conditional snapshot polling.
    pub fn new_versioned(
        cfg: ProxyConfig,
        servers: ServerTable,
        resolver: Arc<dyn LinkResolver>,
        config_revision: u64,
    ) -> Result<Self, ProxyInitError> {
        let playback = ActivePlaybackWindow::new(cfg.active_playback_ttl);
        let auth_cache = Cache::builder()
            .max_capacity(10_000)
            // In-flight lookups share the ordering state even on a grant miss.
            // The grant itself has a fixed TTL independent of reads.
            .time_to_idle(cfg.auth_ttl.max(std::time::Duration::from_secs(60)))
            .build();
        let user_policy_cache = Cache::builder()
            .max_capacity(10_000)
            .time_to_idle(cfg.auth_ttl.max(std::time::Duration::from_secs(60)))
            .build();
        let playback_hints = Cache::builder()
            .max_capacity(50_000)
            .time_to_idle(cfg.mapping_ttl)
            .build();
        let upstream = upstream::UpstreamClient::new().map_err(ProxyInitError)?;
        let mut key_hasher = blake3::Hasher::new();
        for _ in 0..4 {
            key_hasher.update(uuid::Uuid::now_v7().as_bytes());
        }
        let emby_session_key = *key_hasher.finalize().as_bytes();
        Ok(Self {
            routes_changed: tokio::sync::watch::channel(()).0,
            snapshot: ArcSwap::from_pointee(ProxySnapshot {
                cfg: Arc::new(cfg),
                servers: Arc::new(servers),
                config_revision,
            }),
            resolver,
            upstream,
            auth_cache,
            emby_session_key,
            user_policy_cache,
            playback_hints,
            playback,
            usage: usage::Usage::default(),
            diagnostics: diagnostics::Diagnostics::default(),
        })
    }

    pub(crate) fn emby_session_tag(&self, token: &vane_core::secret::SecretString) -> String {
        let hash = blake3::keyed_hash(&self.emby_session_key, token.expose().as_bytes());
        format!("vane-auth-{}", &hash.to_hex()[..24])
    }

    /// The active-playback window (§5.3): recorded on `:8097`, consulted on
    /// `:19798`.
    #[must_use]
    pub fn playback(&self) -> &ActivePlaybackWindow {
        &self.playback
    }

    /// Current static policy snapshot.
    #[must_use]
    pub fn cfg(&self) -> Arc<ProxyConfig> {
        self.snapshot.load().cfg.clone()
    }

    /// Swap the static policy (`SIGHUP`): bases/aliases, `trusted_proxy_hops`,
    /// `head_passthrough` take effect on the next request. Cache TTLs (mapping,
    /// auth, active-playback) are fixed at construction.
    pub fn set_config(&self, cfg: ProxyConfig) {
        let cfg = Arc::new(cfg);
        self.snapshot.rcu(|old| ProxySnapshot {
            cfg: cfg.clone(),
            servers: old.servers.clone(),
            config_revision: old.config_revision,
        });
        self.auth_cache.invalidate_all();
        self.user_policy_cache.invalidate_all();
        self.playback_hints.invalidate_all();
    }

    /// Swap the routing table (Admin API write or `SIGHUP`).
    pub fn set_servers(&self, servers: ServerTable) {
        let revision = self.snapshot.load().config_revision.saturating_add(1);
        let _ = self.set_servers_versioned(revision, servers);
    }

    /// Install a database-derived route table only if it is not older than
    /// the active snapshot. Returns false when a newer revision already won.
    pub fn set_servers_versioned(&self, revision: u64, servers: ServerTable) -> bool {
        self.usage.retain(&servers);
        let servers = Arc::new(servers);
        let mut accepted = false;
        self.snapshot.rcu(|old| ProxySnapshot {
            cfg: old.cfg.clone(),
            servers: if revision >= old.config_revision {
                accepted = true;
                servers.clone()
            } else {
                old.servers.clone()
            },
            config_revision: if revision >= old.config_revision {
                revision
            } else {
                old.config_revision
            },
        });
        if !accepted {
            return false;
        }
        self.auth_cache.invalidate_all();
        self.user_policy_cache.invalidate_all();
        self.playback_hints.invalidate_all();
        self.routes_changed.send_replace(());
        true
    }

    /// Current routing table snapshot.
    #[must_use]
    pub fn servers(&self) -> Arc<ServerTable> {
        self.snapshot.load().servers.clone()
    }

    /// Install the policy and routing table as one coherent lock-free snapshot.
    pub fn set_snapshot(&self, cfg: ProxyConfig, servers: ServerTable) {
        let revision = self.snapshot.load().config_revision.saturating_add(1);
        let _ = self.set_snapshot_versioned(cfg, servers, revision);
    }

    /// Install a routing snapshot without allowing an older revision to
    /// overwrite a newer route table already applied on this proxy.
    pub fn set_snapshot_versioned(
        &self,
        cfg: ProxyConfig,
        servers: ServerTable,
        revision: u64,
    ) -> bool {
        let cfg = Arc::new(cfg);
        let servers = Arc::new(servers);
        let mut accepted = false;
        self.snapshot.rcu(|old| {
            if revision < old.config_revision {
                accepted = false;
                (**old).clone()
            } else {
                accepted = true;
                ProxySnapshot {
                    cfg: cfg.clone(),
                    servers: servers.clone(),
                    config_revision: revision,
                }
            }
        });
        if !accepted {
            return false;
        }
        self.usage.retain(&servers);
        self.auth_cache.invalidate_all();
        self.user_policy_cache.invalidate_all();
        self.playback_hints.invalidate_all();
        self.routes_changed.send_replace(());
        true
    }

    pub fn snapshot(&self) -> Arc<ProxySnapshot> {
        self.snapshot.load_full()
    }
    pub fn subscribe_routes(&self) -> tokio::sync::watch::Receiver<()> {
        self.routes_changed.subscribe()
    }
    pub fn usage(&self) -> &usage::Usage {
        &self.usage
    }

    pub(crate) fn upstream(&self) -> &upstream::UpstreamClient {
        &self.upstream
    }

    /// Router for a dedicated `:19798` resolver entry point.
    pub fn p_router(self: &Arc<Self>) -> axum::Router {
        p_route::router(self.clone())
    }

    /// Embedded `/p/*` routes for mounting onto the `:19799` Admin listener.
    pub fn p_routes_embedded(self: &Arc<Self>) -> axum::Router {
        p_route::embedded_routes(self.clone())
    }

    /// Router for a reverse-proxy listener. `listen_port` is the port this
    /// listener is bound to; it is attached as [`LocalPort`] so same-port
    /// fallback works regardless of how `Host` was written.
    pub fn proxy_router(self: &Arc<Self>, listen_port: u16) -> axum::Router {
        proxy::router(self.clone(), listen_port)
    }
}

async fn record_response(
    axum::extract::State((listener, state)): axum::extract::State<(&'static str, SharedState)>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let started = std::time::Instant::now();
    let kind = if listener == "internal" {
        req.uri().path().starts_with("/p/").then_some("resolve")
    } else {
        proxy::access_kind(&req)
    };
    let method = access::method_label(req.method());
    let mut activity = diagnostics::Activity::default();
    activity.player = kind.map(|_| diagnostics::player(req.headers()));
    diagnostics::ACTIVITY
        .scope(std::cell::RefCell::new(activity), async move {
            let res = state.diagnostics.observe(listener, kind, req, next).await;
            let status = match res.status().as_u16() {
                302 => "302",
                401 => "401",
                403 => "403",
                404 => "404",
                503 => "503",
                _ => "other",
            };
            vane_core::metrics::proxy(listener, status);
            if let Some(kind) = kind {
                access::record(&res, listener, kind, method, started.elapsed());
            }
            res
        })
        .await
}

/// Convenience alias.
pub type SharedState = Arc<ProxyState>;

/// Read one query parameter by ASCII-case-insensitive name (`Static`,
/// `static`, `MediaSourceId`, `mediaSourceId`, `ApiKey` …). Empty values
/// count as absent.
#[must_use]
pub fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    let wanted = name.to_ascii_lowercase();
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        if !k.eq_ignore_ascii_case(&wanted) || v.is_empty() {
            return None;
        }
        Some(v)
    })
}

/// Middleware: attach `ClientIp` from the connection info and `X-Forwarded-For`
/// (honouring `trusted_proxy_hops`) so routers can apply `ip_scope` cache
/// isolation. `LocalPort` is **not** derived here — the peer port is the
/// client's ephemeral port; it comes from `proxy_router(listen_port)`.
pub async fn attach_connection_info(
    axum::extract::State(state): axum::extract::State<SharedState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let peer = connect_info.map(|axum::Extension(ci)| ci.0.ip());
    let snapshot = state.snapshot();
    if let Some(ip) = client_ip(&req, peer, snapshot.cfg.trusted_proxy_hops) {
        req.extensions_mut().insert(ClientIp(ip));
    }
    req.extensions_mut().insert(snapshot);
    next.run(req).await
}

/// Resolve the client IP: peer address, or the `trusted_proxy_hops`-th entry
/// counted from the right of `X-Forwarded-For`. `None` when nothing is known.
#[must_use]
pub fn client_ip(
    req: &axum::extract::Request,
    peer: Option<IpAddr>,
    trusted_proxy_hops: u32,
) -> Option<IpAddr> {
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
        .or(peer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parameters_match_case_insensitively_and_skip_empty_values() {
        let q = "static=true&mediaSourceId=ms1&ApiKey=&x=1";
        assert_eq!(query_param(q, "Static"), Some("true"));
        assert_eq!(query_param(q, "STATIC"), Some("true"));
        assert_eq!(query_param(q, "mediasourceid"), Some("ms1"));
        assert_eq!(query_param(q, "ApiKey"), None, "empty value is absent");
        assert_eq!(query_param(q, "missing"), None);
        assert_eq!(
            query_param("static", "static"),
            None,
            "no `=` → not a parameter"
        );
        assert_eq!(query_param("", "static"), None);
    }

    #[test]
    fn client_ip_uses_peer_unless_forwarded_for_is_trusted() {
        let peer: IpAddr = "10.0.0.9".parse().unwrap();
        let mut req = axum::extract::Request::builder()
            .header("x-forwarded-for", "203.0.113.5, 10.0.0.1")
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(client_ip(&req, Some(peer), 0), Some(peer));
        assert_eq!(
            client_ip(&req, Some(peer), 1),
            Some("10.0.0.1".parse().unwrap())
        );
        assert_eq!(
            client_ip(&req, Some(peer), 2),
            Some("203.0.113.5".parse().unwrap())
        );
        assert_eq!(
            client_ip(&req, Some(peer), 5),
            Some(peer),
            "too many hops → peer"
        );
        assert_eq!(
            client_ip(&req, None, 0),
            None,
            "no connection info → unknown"
        );
        req.headers_mut().remove("x-forwarded-for");
        assert_eq!(client_ip(&req, Some(peer), 1), Some(peer));
    }
}
