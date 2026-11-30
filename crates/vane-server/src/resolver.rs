//! Process-internal `LinkResolver` (architecture.md §3.3, §4): vane-db
//! validation with the cross-account fail-closed rule, a per-entry TTL cache
//! keyed by `(account_id, play_key, blake3(ua)[..16], ip_scope)`, per-account
//! `downurl_qps` GCRA and a cancel-safe singleflight.
//!
//! Singleflight contract (§4.4): `moka` only serves fast reads and successful
//! writes — the upstream call never runs inside a caller-bound
//! `try_get_with`. A separate in-memory table of `InFlightCell`s coordinates
//! callers; the fetch runs in an independent `tokio::spawn`ed task that
//! acquires the QPS token, enforces the 10-second hard timeout, **inserts into
//! the cache before removing the cell** and broadcasts the outcome. The first
//! caller dropping mid-flight only cancels its own wait.
//!
//! TTL contract (§4.3): `min(cdn_expires_at - now - 5m, 50m)`; less than 5
//! minutes left → not cached; no expiry → 15 minutes; reads never extend.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use moka::{Expiry, future::Cache};
use time::OffsetDateTime;
use tokio::sync::watch;
use vane_core::{
    enums::{AccountStatus, IpScope},
    ids::{AccountId, PlayKey},
};
use vane_db::rows::fail_closed_select;
use vane_drivers::DriverRegistry;
use vane_proxy::{LinkResolver, ResolveError, ResolveRequest, ResolvedLink};
use vane_sync::{Channel, RateLimiters};

use crate::{
    AccountDirectory, AccountInfo, ManagedLookup, Result, TokenOrchestrator,
    token::OrchestrationError,
};

/// Resolver knobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolverConfig {
    /// Hard timeout for one `downurl` call.
    pub hard_timeout: Duration,
    /// Upper bound of a cached link's life.
    pub max_ttl: Duration,
    /// Links with less than this remaining are not cached.
    pub min_remaining: Duration,
    /// TTL when the driver reports no expiry.
    pub fallback_ttl: Duration,
    /// Cache capacity.
    pub capacity: u64,
}

impl Default for ResolverConfig {
    fn default() -> Self {
        Self {
            hard_timeout: Duration::from_secs(10),
            max_ttl: Duration::from_secs(50 * 60),
            min_remaining: Duration::from_secs(5 * 60),
            fallback_ttl: Duration::from_secs(15 * 60),
            capacity: 10_000,
        }
    }
}

/// Cache key: `(account_id, play_key, blake3(ua)[..16], ip_scope)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    /// Owning account.
    pub account: AccountId,
    /// Opaque play key.
    pub play_key: PlayKey,
    /// BLAKE3 of the player `User-Agent`, first 128 bits.
    pub ua_hash: [u8; 16],
    /// `""` (Global), `"4"`/`"6"` (IpFamily) or the client IP (ClientIp).
    pub ip_scope: String,
}

impl CacheKey {
    /// Build the key for one request.
    #[must_use]
    pub fn new(
        info: &AccountInfo,
        play_key: &PlayKey,
        user_agent: &str,
        client_ip: Option<std::net::IpAddr>,
    ) -> Self {
        let ua_hash: [u8; 16] = blake3::hash(user_agent.as_bytes()).as_bytes()[..16]
            .try_into()
            .unwrap_or([0; 16]);
        let ip_scope = match (info.ip_scope, client_ip) {
            (IpScope::Global, _) => String::new(),
            (IpScope::IpFamily, Some(ip)) => if ip.is_ipv4() { "4" } else { "6" }.to_owned(),
            (IpScope::IpFamily, None) => "x".to_owned(),
            (IpScope::ClientIp, Some(ip)) => ip.to_string(),
            (IpScope::ClientIp, None) => "x".to_owned(),
        };
        Self {
            account: info.id,
            play_key: play_key.clone(),
            ua_hash,
            ip_scope,
        }
    }
}

/// Cached value: the link plus the TTL decided at insert time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedLink {
    /// The link.
    pub link: ResolvedLink,
    /// Remaining life decided when the entry was created.
    pub ttl: Duration,
}

/// TTL for a fresh link (§4.3). `None` = do not cache.
#[must_use]
pub fn ttl_for(link: &ResolvedLink, now: OffsetDateTime, cfg: &ResolverConfig) -> Option<Duration> {
    let Some(until) = link.expires_at else {
        return Some(cfg.fallback_ttl);
    };
    let remaining = until - now;
    let min = time::Duration::try_from(cfg.min_remaining).unwrap_or(time::Duration::minutes(5));
    if remaining <= min {
        return None;
    }
    let live = remaining - min;
    let cap = time::Duration::try_from(cfg.max_ttl).unwrap_or(time::Duration::minutes(50));
    Some(Duration::try_from(live.min(cap)).unwrap_or(cfg.max_ttl))
}

/// Per-entry expiry: the TTL computed at insert time; reads return the current
/// duration untouched, so a hit never extends an entry's life.
pub struct LinkExpiry;

impl Expiry<CacheKey, CachedLink> for LinkExpiry {
    fn expire_after_create(
        &self,
        _key: &CacheKey,
        value: &CachedLink,
        _created_at: std::time::Instant,
    ) -> Option<Duration> {
        Some(value.ttl)
    }

    fn expire_after_update(
        &self,
        _key: &CacheKey,
        value: &CachedLink,
        _updated_at: std::time::Instant,
        _duration_until_expiry: Option<Duration>,
    ) -> Option<Duration> {
        Some(value.ttl)
    }

    fn expire_after_read(
        &self,
        _key: &CacheKey,
        _value: &CachedLink,
        _read_at: std::time::Instant,
        duration_until_expiry: Option<Duration>,
        _last_modified_at: std::time::Instant,
    ) -> Option<Duration> {
        // Never renew: hand back exactly what was left.
        duration_until_expiry
    }
}

type Cell = watch::Sender<Option<std::result::Result<ResolvedLink, ResolveError>>>;

/// Pieces the spawned fetch task needs (cloned into the task).
struct FetchDeps {
    directory: Arc<dyn AccountDirectory>,
    orchestrator: Arc<TokenOrchestrator>,
    drivers: DriverRegistry,
    limiter: Arc<RateLimiters>,
    cache: Cache<CacheKey, CachedLink>,
    /// `CacheKey -> InFlightCell` coordination table.
    inflight: Arc<Mutex<HashMap<CacheKey, Arc<Cell>>>>,
    /// Serialises "check table → re-read cache → register cell" so two callers
    /// can never both become the initiator for one key.
    gate: tokio::sync::Mutex<()>,
    cfg: ResolverConfig,
}

/// The `:8097` / `:19798` link source.
pub struct DirectLinkResolver {
    lookup: Arc<dyn ManagedLookup>,
    deps: Arc<FetchDeps>,
    #[cfg(feature = "test-hooks")]
    hooks: Hooks,
}

/// Async suspension point injected by race tests.
#[cfg(feature = "test-hooks")]
pub type Hook =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

#[cfg(feature = "test-hooks")]
#[derive(Default)]
struct Hooks {
    after_initial_miss: Mutex<Option<Hook>>,
}

/// Removes the in-flight cell when the fetch task ends, whatever the outcome.
struct CellGuard {
    table: Arc<Mutex<HashMap<CacheKey, Arc<Cell>>>>,
    key: CacheKey,
}

impl Drop for CellGuard {
    fn drop(&mut self) {
        self.table
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

impl DirectLinkResolver {
    /// Build the resolver. `lookup`/`directory` are bound to PostgreSQL in
    /// production (`PgManagedLookup`, `PgAccountDirectory`).
    pub fn new(
        lookup: Arc<dyn ManagedLookup>,
        directory: Arc<dyn AccountDirectory>,
        orchestrator: Arc<TokenOrchestrator>,
        drivers: DriverRegistry,
        limiter: Arc<RateLimiters>,
        cfg: ResolverConfig,
    ) -> Result<Self> {
        let cache = Cache::builder()
            .max_capacity(cfg.capacity)
            .expire_after(LinkExpiry)
            .build();
        Ok(Self {
            lookup,
            deps: Arc::new(FetchDeps {
                directory,
                orchestrator,
                drivers,
                limiter,
                cache,
                inflight: Arc::new(Mutex::new(HashMap::new())),
                gate: tokio::sync::Mutex::new(()),
                cfg,
            }),
            #[cfg(feature = "test-hooks")]
            hooks: Hooks::default(),
        })
    }

    /// Entries currently cached, after flushing moka's write buffer
    /// (metrics / tests; `entry_count` alone lags behind `insert`).
    pub async fn cache_len(&self) -> u64 {
        self.deps.cache.run_pending_tasks().await;
        self.deps.cache.entry_count()
    }

    /// Fetches currently in flight (metrics / tests).
    #[must_use]
    pub fn inflight_len(&self) -> usize {
        self.deps
            .inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Install a hook invoked right after the initial cache miss and before
    /// the singleflight critical section (race tests only).
    #[cfg(feature = "test-hooks")]
    pub fn set_after_initial_miss(&self, hook: Hook) {
        *self
            .hooks
            .after_initial_miss
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }

    async fn fetch(
        deps: Arc<FetchDeps>,
        info: AccountInfo,
        play_key: &PlayKey,
        user_agent: String,
    ) -> std::result::Result<ResolvedLink, ResolveError> {
        let Some(driver) = deps.drivers.get(info.driver_kind) else {
            return Err(ResolveError::Upstream(format!(
                "no driver for {}",
                info.driver_kind
            )));
        };
        deps.limiter
            .wait(info.id, Channel::Downurl, info.limits.downurl_qps())
            .await;
        let ua = user_agent;
        let call = deps.orchestrator.call(info.id, |creds| {
            let driver = driver.clone();
            let play_key = play_key.clone();
            let ua = ua.clone();
            async move { driver.download_url(&creds, &play_key, &ua).await }
        });
        match tokio::time::timeout(deps.cfg.hard_timeout, call).await {
            Ok(Ok(link)) => Ok(ResolvedLink {
                location: link.url,
                expires_at: link.expires_at,
            }),
            Ok(Err(OrchestrationError::Driver(vane_drivers::DriverError::Upstream {
                kind: vane_drivers::ErrorKind::RateLimited,
                ..
            })))
            | Ok(Err(OrchestrationError::InCooldown { .. })) => {
                // Playback 429 (or a refresh channel in cooldown): answer 503
                // and pause background sync on the same account (§5.2).
                if let Err(e) = deps.orchestrator.pause_sync(info.id).await {
                    tracing::error!(account = %info.id, error = %e, "writing sync cooldown failed");
                }
                tracing::warn!(account = %info.id, "link fetch rate limited: playback 503, background sync paused");
                Err(ResolveError::RateLimited)
            }
            Ok(Err(e)) => Err(ResolveError::Upstream(e.to_string())),
            Err(_) => Err(ResolveError::Upstream("downurl timed out".into())),
        }
    }

    fn spawn_fetch(
        deps: Arc<FetchDeps>,
        key: CacheKey,
        info: AccountInfo,
        play_key: PlayKey,
        user_agent: String,
        cell: Arc<Cell>,
    ) {
        tokio::spawn(async move {
            let _guard = CellGuard {
                table: Arc::clone(&deps.inflight),
                key: key.clone(),
            };
            let result = Self::fetch(Arc::clone(&deps), info, &play_key, user_agent).await;
            if let Ok(link) = &result
                && let Some(ttl) = ttl_for(link, OffsetDateTime::now_utc(), &deps.cfg)
            {
                // Cache first, then broadcast, then the guard removes the cell.
                deps.cache
                    .insert(
                        key.clone(),
                        CachedLink {
                            link: link.clone(),
                            ttl,
                        },
                    )
                    .await;
            }
            let _ = cell.send(Some(result));
        });
    }
}

#[async_trait]
impl LinkResolver for DirectLinkResolver {
    async fn resolve(
        &self,
        req: ResolveRequest<'_>,
    ) -> std::result::Result<ResolvedLink, ResolveError> {
        let tasks = collect_tasks(req.allowed_tasks);
        let allowed = req.allowed_tasks.map(|_| tasks.as_slice());
        let hits = self
            .lookup
            .resolve(req.driver, req.play_key, allowed)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "playback lookup failed");
                ResolveError::Upstream(e.to_string())
            })?;
        let hit = match fail_closed_select(hits) {
            vane_db::rows::ResolveOutcome::NotFound => return Err(ResolveError::NotFound),
            vane_db::rows::ResolveOutcome::Ambiguous { accounts } => {
                // Never guess by ordering: two accounts claim the same play key.
                tracing::error!(play_key = %req.play_key, ?accounts, "cross-account play_key collision: refusing to resolve");
                return Err(ResolveError::Ambiguous { accounts });
            }
            vane_db::rows::ResolveOutcome::Single(h) => h,
        };
        let account: AccountId = AccountId::from_uuid(hit.account_id);
        let info = self
            .deps
            .directory
            .info(account)
            .await
            .map_err(|e| ResolveError::Upstream(e.to_string()))?;
        if info.status != AccountStatus::Active || info.driver_kind != req.driver {
            return Err(ResolveError::NotFound);
        }
        let key = CacheKey::new(&info, req.play_key, req.user_agent, req.client_ip);
        if let Some(c) = self.deps.cache.get(&key).await {
            return Ok(c.link);
        }
        #[cfg(feature = "test-hooks")]
        {
            let hook = self
                .hooks
                .after_initial_miss
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(hook) = hook {
                hook().await;
            }
        }
        // Critical section: join an in-flight cell, or — only after a second
        // cache read (another task may have finished and removed its cell in
        // between our first miss and now) — register a new one.
        let (cell, is_initiator) = {
            let _gate = self.deps.gate.lock().await;
            let existing = self
                .deps
                .inflight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .cloned();
            if let Some(existing) = existing {
                (existing, false)
            } else {
                if let Some(c) = self.deps.cache.get(&key).await {
                    return Ok(c.link);
                }
                let (tx, _) = watch::channel(None);
                let cell = Arc::new(tx);
                self.deps
                    .inflight
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.clone(), Arc::clone(&cell));
                (cell, true)
            }
        };
        if is_initiator {
            Self::spawn_fetch(
                Arc::clone(&self.deps),
                key.clone(),
                info,
                req.play_key.clone(),
                req.user_agent.to_owned(),
                Arc::clone(&cell),
            );
        }
        // Everyone — including the initiator — waits on the subscription, so a
        // dropped caller only cancels its own wait.
        let mut rx = cell.subscribe();
        let grace = self.deps.cfg.hard_timeout + Duration::from_secs(5);
        match tokio::time::timeout(grace, rx.wait_for(|v| v.is_some())).await {
            Ok(Ok(value)) => value
                .clone()
                .unwrap_or_else(|| Err(ResolveError::Upstream("empty singleflight result".into()))),
            Ok(Err(_)) | Err(_) => Err(ResolveError::Upstream("link resolution timed out".into())),
        }
    }
}

fn collect_tasks(
    set: Option<&std::collections::HashSet<vane_core::ids::TaskId>>,
) -> Vec<vane_core::ids::TaskId> {
    set.map(|s| s.iter().copied().collect()).unwrap_or_default()
}
