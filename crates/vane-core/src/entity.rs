//! Domain entities: private fields, checked constructors and `rehydrate(Params)`
//! (architecture.md §1.3, database.md §2).
//!
//! Invariants are enforced in exactly one place — `validate` — which both the
//! "new" constructors (live data) and `rehydrate` (database rows, which carry no
//! `CHECK` constraints) go through. Nothing in this module touches SQL or HTTP.

use std::fmt;

use time::OffsetDateTime;

use crate::{
    credentials::Credentials,
    enums::{AccountStatus, DriverKind, FileCategory, FileStatus, IpScope, ServerKind},
    ids::{AccountId, FileId, MediaFileId, MediaServerId, PlayKey, Sha1Hex, TaskId},
    path::{self, LocalRoot, PathPolicy, RemotePath},
    secret::SecretString,
    strm,
};

/// A domain invariant was violated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvariantError(pub String);

fn fail(msg: impl Into<String>) -> InvariantError {
    InvariantError(msg.into())
}

fn check_name(field: &str, name: &str, max: usize) -> Result<(), InvariantError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max {
        return Err(fail(format!(
            "{field} must be 1..={max} characters, got {name:?}"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(fail(format!("{field} must not contain control characters")));
    }
    Ok(())
}

// ---------------------------------------------------------------- Account

/// Per-account quota policy (`accounts.quota_config`, architecture.md §5.3).
///
/// The Phase 1 pair `list_qps` / `downurl_qps` plus the Phase 2 three-channel
/// knobs (QPM/QPH ring windows, the P0 reserve and the two breaker cooldowns).
/// Every field is private and goes through [`RateLimits::from_params`], because
/// the JSONB column carries no `CHECK` constraints. Phase 1 rows lack the new
/// keys entirely and decode to the defaults in [`QuotaParams::DEFAULT`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateLimits {
    list_qps: f32,
    downurl_qps: f32,
    qpm: u32,
    qph: u32,
    p0_reserve_ratio: f32,
    p2_max_hour_utilization: f32,
    sync_cooldown_secs: u64,
    playback_cooldown_secs: u64,
}

/// Raw `accounts.quota_config` fields — the validated input of [`RateLimits`]
/// and the exact JSONB shape (`vane_db::json::QuotaConfigJson`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuotaParams {
    /// Directory-listing QPS (`Channel::List` GCRA bucket).
    pub list_qps: f32,
    /// Download-link QPS (`Channel::Downurl` GCRA bucket).
    pub downurl_qps: f32,
    /// Account-wide download-link requests per minute (ring window shared by
    /// the P0 / P1 / P2 channels).
    pub qpm: u32,
    /// Account-wide download-link requests per hour (ring window).
    pub qph: u32,
    /// Share of QPM/QPH hard-reserved for the P0 playback channel (`>= 0.35`).
    pub p0_reserve_ratio: f32,
    /// P2 (full scans, background probes) is only granted below this share of
    /// the hourly window and only while P0 is idle.
    pub p2_max_hour_utilization: f32,
    /// `SyncBreaker` cooldown after a sync-channel `429`.
    pub sync_cooldown_secs: u64,
    /// `PlaybackBreaker` cooldown after a playback-channel `429` — physically
    /// isolated from the sync cooldown (§5.3 双域熔断).
    pub playback_cooldown_secs: u64,
}

impl Default for QuotaParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl QuotaParams {
    /// Documented defaults — also what every absent JSONB key decodes to, so a
    /// Phase 1 `{}` or `{"list_qps": …, "downurl_qps": …}` row needs no rewrite.
    pub const DEFAULT: Self = Self {
        list_qps: RateLimits::DEFAULT_LIST_QPS,
        downurl_qps: RateLimits::DEFAULT_DOWNURL_QPS,
        qpm: 120,
        qph: 1_200,
        p0_reserve_ratio: RateLimits::MIN_P0_RESERVE_RATIO,
        p2_max_hour_utilization: 0.50,
        sync_cooldown_secs: 30 * 60,
        playback_cooldown_secs: 60,
    };

    /// The Phase 1 shape: the two QPS knobs, Phase 2 knobs at their defaults.
    #[must_use]
    pub const fn phase1(list_qps: f32, downurl_qps: f32) -> Self {
        Self {
            list_qps,
            downurl_qps,
            ..Self::DEFAULT
        }
    }

    /// Validate every field (the column has no `CHECK` constraints, so this is
    /// the only guard between stored JSON and the limiter).
    pub fn validate(self) -> Result<RateLimits, InvariantError> {
        for (which, v) in [
            ("list_qps", self.list_qps),
            ("downurl_qps", self.downurl_qps),
        ] {
            if !v.is_finite() || v <= 0.0 || v > RateLimits::MAX_QPS {
                return Err(fail(format!(
                    "{which} must be finite and within (0, {}], got {v}",
                    RateLimits::MAX_QPS
                )));
            }
        }
        for (which, v) in [("qpm", self.qpm), ("qph", self.qph)] {
            if v == 0 {
                return Err(fail(format!("{which} must be >= 1")));
            }
        }
        let r = self.p0_reserve_ratio;
        if !r.is_finite()
            || r < RateLimits::MIN_P0_RESERVE_RATIO
            || r > RateLimits::MAX_P0_RESERVE_RATIO
        {
            return Err(fail(format!(
                "p0_reserve_ratio must be within [{}, {}] (P0 keeps a hard reserve, P1 keeps a pool), got {r}",
                RateLimits::MIN_P0_RESERVE_RATIO,
                RateLimits::MAX_P0_RESERVE_RATIO
            )));
        }
        let u = self.p2_max_hour_utilization;
        if !u.is_finite() || u <= 0.0 || u > 1.0 {
            return Err(fail(format!(
                "p2_max_hour_utilization must be within (0, 1], got {u}"
            )));
        }
        for (which, v) in [
            ("sync_cooldown_secs", self.sync_cooldown_secs),
            ("playback_cooldown_secs", self.playback_cooldown_secs),
        ] {
            if v == 0 || v > RateLimits::MAX_COOLDOWN_SECS {
                return Err(fail(format!(
                    "{which} must be within 1..={}, got {v}",
                    RateLimits::MAX_COOLDOWN_SECS
                )));
            }
        }
        Ok(RateLimits {
            list_qps: self.list_qps,
            downurl_qps: self.downurl_qps,
            qpm: self.qpm,
            qph: self.qph,
            p0_reserve_ratio: self.p0_reserve_ratio,
            p2_max_hour_utilization: self.p2_max_hour_utilization,
            sync_cooldown_secs: self.sync_cooldown_secs,
            playback_cooldown_secs: self.playback_cooldown_secs,
        })
    }
}

impl Default for RateLimits {
    fn default() -> Self {
        // Mirrors `QuotaParams::DEFAULT`; the test-suite asserts this literal
        // construction equals `QuotaParams::DEFAULT.validate()` so the two can
        // never drift apart silently.
        Self {
            list_qps: Self::DEFAULT_LIST_QPS,
            downurl_qps: Self::DEFAULT_DOWNURL_QPS,
            qpm: 120,
            qph: 1_200,
            p0_reserve_ratio: Self::MIN_P0_RESERVE_RATIO,
            p2_max_hour_utilization: 0.50,
            sync_cooldown_secs: 30 * 60,
            playback_cooldown_secs: 60,
        }
    }
}

impl RateLimits {
    /// Conservative Phase 1 default: `list_qps = 1.0`.
    pub const DEFAULT_LIST_QPS: f32 = 1.0;
    /// Conservative Phase 1 default: `downurl_qps = 2.0`.
    pub const DEFAULT_DOWNURL_QPS: f32 = 2.0;
    /// Upper bound that still counts as a defensive configuration.
    pub const MAX_QPS: f32 = 100.0;
    /// Hard floor of the P0 reserve (architecture.md §5.3: `>= 35%`).
    pub const MIN_P0_RESERVE_RATIO: f32 = 0.35;
    /// P0 may never take the whole window: P1 keeps at least 10 %.
    pub const MAX_P0_RESERVE_RATIO: f32 = 0.90;
    /// Longest breaker cooldown accepted (one day).
    pub const MAX_COOLDOWN_SECS: u64 = 24 * 60 * 60;

    /// Phase 1 constructor: the two QPS knobs, every Phase 2 knob at its
    /// default. Kept for callers that only reason about QPS.
    pub fn new(list_qps: f32, downurl_qps: f32) -> Result<Self, InvariantError> {
        QuotaParams::phase1(list_qps, downurl_qps).validate()
    }

    /// Build from the full parameter set (validates every field).
    pub fn from_params(p: QuotaParams) -> Result<Self, InvariantError> {
        p.validate()
    }

    /// The raw parameter set (what the JSONB column stores).
    #[must_use]
    pub const fn params(&self) -> QuotaParams {
        QuotaParams {
            list_qps: self.list_qps,
            downurl_qps: self.downurl_qps,
            qpm: self.qpm,
            qph: self.qph,
            p0_reserve_ratio: self.p0_reserve_ratio,
            p2_max_hour_utilization: self.p2_max_hour_utilization,
            sync_cooldown_secs: self.sync_cooldown_secs,
            playback_cooldown_secs: self.playback_cooldown_secs,
        }
    }

    /// Directory-listing requests per second.
    #[must_use]
    pub const fn list_qps(&self) -> f32 {
        self.list_qps
    }

    /// Download-link requests per second.
    #[must_use]
    pub const fn downurl_qps(&self) -> f32 {
        self.downurl_qps
    }

    /// Account-wide download-link requests per minute.
    #[must_use]
    pub const fn qpm(&self) -> u32 {
        self.qpm
    }

    /// Account-wide download-link requests per hour.
    #[must_use]
    pub const fn qph(&self) -> u32 {
        self.qph
    }

    /// Share of the minute / hour windows reserved for P0 playback.
    #[must_use]
    pub const fn p0_reserve_ratio(&self) -> f32 {
        self.p0_reserve_ratio
    }

    /// Hourly utilisation above which P2 is starved.
    #[must_use]
    pub const fn p2_max_hour_utilization(&self) -> f32 {
        self.p2_max_hour_utilization
    }

    /// `SyncBreaker` cooldown in seconds.
    #[must_use]
    pub const fn sync_cooldown_secs(&self) -> u64 {
        self.sync_cooldown_secs
    }

    /// `PlaybackBreaker` cooldown in seconds.
    #[must_use]
    pub const fn playback_cooldown_secs(&self) -> u64 {
        self.playback_cooldown_secs
    }
}

/// A netdisk account (`accounts`).
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    id: AccountId,
    name: String,
    driver_kind: DriverKind,
    status: AccountStatus,
    ip_scope: IpScope,
    limits: RateLimits,
    credentials: Credentials,
}

/// Everything needed to rebuild an [`Account`] from a database row.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountParams {
    /// Primary key.
    pub id: AccountId,
    /// Human-readable name.
    pub name: String,
    /// Driver family.
    pub driver_kind: DriverKind,
    /// Account status.
    pub status: AccountStatus,
    /// CDN link cache isolation scope.
    pub ip_scope: IpScope,
    /// Rate limits.
    pub limits: RateLimits,
    /// Decrypted token pair.
    pub credentials: Credentials,
}

impl Account {
    /// Register a fresh account: `ACTIVE`, global IP scope, default limits.
    pub fn register(
        name: &str,
        driver_kind: DriverKind,
        credentials: Credentials,
    ) -> Result<Self, InvariantError> {
        check_name("account name", name, 128)?;
        Ok(Self {
            id: AccountId::generate(),
            name: name.trim().to_owned(),
            driver_kind,
            status: AccountStatus::Active,
            ip_scope: IpScope::Global,
            limits: RateLimits::default(),
            credentials,
        })
    }

    /// Rebuild from stored values, enforcing every invariant.
    pub fn rehydrate(p: AccountParams) -> Result<Self, InvariantError> {
        check_name("account name", &p.name, 128)?;
        Ok(Self {
            id: p.id,
            name: p.name.trim().to_owned(),
            driver_kind: p.driver_kind,
            status: p.status,
            ip_scope: p.ip_scope,
            limits: p.limits,
            credentials: p.credentials,
        })
    }

    /// Primary key.
    #[must_use]
    pub fn id(&self) -> AccountId {
        self.id
    }
    /// Human-readable name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Driver family.
    #[must_use]
    pub fn driver_kind(&self) -> DriverKind {
        self.driver_kind
    }
    /// Account status.
    #[must_use]
    pub fn status(&self) -> AccountStatus {
        self.status
    }
    /// CDN cache isolation scope.
    #[must_use]
    pub fn ip_scope(&self) -> IpScope {
        self.ip_scope
    }
    /// Rate limits.
    #[must_use]
    pub fn limits(&self) -> RateLimits {
        self.limits
    }
    /// Token pair.
    #[must_use]
    pub fn credentials(&self) -> &Credentials {
        &self.credentials
    }
    /// Replace tokens after a successful refresh (the orchestration layer's job).
    pub fn set_credentials(&mut self, credentials: Credentials) {
        self.credentials = credentials;
    }
    /// Transition the status (state machine enforced by callers/tests).
    pub fn set_status(&mut self, status: AccountStatus) {
        self.status = status;
    }
}

// ---------------------------------------------------------------- MediaServer

/// `http(s)://host[:port][/prefix]` root of an upstream Emby/Jellyfin.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UpstreamUrl(Box<str>);

impl UpstreamUrl {
    /// Validate with the shared base-URL grammar.
    pub fn new(raw: &str) -> Result<Self, InvariantError> {
        strm::validate_http_base(raw).map_err(|r| fail(format!("upstream_url {raw:?}: {r}")))?;
        Ok(Self(raw.into()))
    }

    /// URL text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for UpstreamUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One `media_servers.path_prefix_map` entry: how a path as seen *inside the
/// media-server container* maps onto the host path Vane writes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathPrefixMapping {
    container: String,
    host: String,
}

impl PathPrefixMapping {
    /// Both sides must be absolute, normalised paths.
    pub fn new(container: &str, host: &str) -> Result<Self, InvariantError> {
        let c = path::normalize_local_root(container).map_err(|_| {
            fail(format!(
                "path_prefix_map.container {container:?} must be an absolute path"
            ))
        })?;
        let h = path::normalize_local_root(host).map_err(|_| {
            fail(format!(
                "path_prefix_map.host {host:?} must be an absolute path"
            ))
        })?;
        Ok(Self {
            container: c.as_str().to_owned(),
            host: h.as_str().to_owned(),
        })
    }

    /// Prefix as seen inside the container.
    #[must_use]
    pub fn container(&self) -> &str {
        &self.container
    }

    /// Prefix as seen on the host.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }
}

/// An Emby / Jellyfin instance (`media_servers`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaServer {
    id: MediaServerId,
    name: String,
    server_kind: ServerKind,
    upstream_url: UpstreamUrl,
    api_key: SecretString,
    route_host: Option<Box<str>>,
    resolver_host: Option<String>,
    resolver_allow_cidrs: Vec<crate::isolation::ResolverCidr>,
    listen_port: Option<u16>,
    path_prefix_map: Vec<PathPrefixMapping>,
    enabled: bool,
}

/// Everything needed to rebuild a [`MediaServer`] from a database row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaServerParams {
    /// Primary key.
    pub id: MediaServerId,
    /// Name.
    pub name: String,
    /// Emby or Jellyfin.
    pub server_kind: ServerKind,
    /// Upstream root URL.
    pub upstream_url: UpstreamUrl,
    /// Admin API key (background refresh only).
    pub api_key: SecretString,
    /// Exact `Host` match (lower-case) — optional.
    pub route_host: Option<String>,
    /// Internal resolver host without a port.
    pub resolver_host: Option<String>,
    /// Trusted source CIDRs for the internal resolver.
    pub resolver_allow_cidrs: Vec<crate::isolation::ResolverCidr>,
    /// Dedicated listen port — optional.
    pub listen_port: Option<u16>,
    /// Container→host path prefixes.
    pub path_prefix_map: Vec<PathPrefixMapping>,
    /// Whether the instance is served.
    pub enabled: bool,
}

impl MediaServer {
    /// Register an instance; at least one of `route_host` / `listen_port` is required.
    pub fn register(
        name: &str,
        server_kind: ServerKind,
        upstream_url: UpstreamUrl,
        api_key: SecretString,
        route_host: Option<&str>,
        listen_port: Option<u16>,
        path_prefix_map: Vec<PathPrefixMapping>,
    ) -> Result<Self, InvariantError> {
        Self::rehydrate(MediaServerParams {
            id: MediaServerId::generate(),
            name: name.to_owned(),
            server_kind,
            upstream_url,
            api_key,
            route_host: route_host.map(str::to_owned),
            resolver_host: None,
            resolver_allow_cidrs: Vec::new(),
            listen_port,
            path_prefix_map,
            enabled: true,
        })
    }

    /// Rebuild from stored values, enforcing every invariant.
    pub fn rehydrate(p: MediaServerParams) -> Result<Self, InvariantError> {
        check_name("media server name", &p.name, 128)?;
        if p.api_key.is_empty() {
            return Err(fail("media server api_key must not be empty"));
        }
        let route_host = match p
            .route_host
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
        {
            None => None,
            Some(h) => Some(validate_route_host(h)?),
        };
        if p.listen_port == Some(0) {
            return Err(fail("listen_port must be 1..=65535"));
        }
        if route_host.is_none() && p.listen_port.is_none() {
            return Err(fail(
                "media server needs at least one of route_host or listen_port",
            ));
        }
        Ok(Self {
            id: p.id,
            name: p.name.trim().to_owned(),
            server_kind: p.server_kind,
            upstream_url: p.upstream_url,
            api_key: p.api_key,
            route_host,
            resolver_host: crate::isolation::resolver_host(p.resolver_host.as_deref())?,
            resolver_allow_cidrs: p.resolver_allow_cidrs,
            listen_port: p.listen_port,
            path_prefix_map: p.path_prefix_map,
            enabled: p.enabled,
        })
    }

    /// Primary key.
    #[must_use]
    pub fn id(&self) -> MediaServerId {
        self.id
    }
    /// Name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Emby or Jellyfin.
    #[must_use]
    pub fn server_kind(&self) -> ServerKind {
        self.server_kind
    }
    /// Upstream root.
    #[must_use]
    pub fn upstream_url(&self) -> &UpstreamUrl {
        &self.upstream_url
    }
    /// Admin API key.
    #[must_use]
    pub fn api_key(&self) -> &SecretString {
        &self.api_key
    }
    /// Normalised lower-case `Host` to match, if any.
    #[must_use]
    pub fn route_host(&self) -> Option<&str> {
        self.route_host.as_deref()
    }
    /// Normalized internal resolver host.
    #[must_use]
    pub fn resolver_host(&self) -> Option<&str> {
        self.resolver_host.as_deref()
    }
    /// Validated internal source networks.
    #[must_use]
    pub fn resolver_allow_cidrs(&self) -> &[crate::isolation::ResolverCidr] {
        &self.resolver_allow_cidrs
    }
    /// Dedicated listen port, if any.
    #[must_use]
    pub fn listen_port(&self) -> Option<u16> {
        self.listen_port
    }
    /// Container→host path prefixes.
    #[must_use]
    pub fn path_prefix_map(&self) -> &[PathPrefixMapping] {
        &self.path_prefix_map
    }
    /// Whether the instance is enabled.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Map an `Item.Path` reported by this server onto a host path using the
    /// longest matching `path_prefix_map` entry. Returns `None` when no mapping
    /// applies (the server already sees host paths).
    #[must_use]
    pub fn map_item_path_to_host(&self, item_path: &str) -> Option<String> {
        let under = |prefix: &str| -> bool {
            let p = prefix.trim_end_matches('/');
            p.is_empty() && item_path.starts_with('/')
                || item_path == p
                || item_path
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let best = self
            .path_prefix_map
            .iter()
            .filter(|m| under(&m.container))
            .max_by_key(|m| m.container.len())?;
        let rest = item_path
            .strip_prefix(best.container.trim_end_matches('/'))
            .unwrap_or("");
        Some(format!("{}{}", best.host.trim_end_matches('/'), rest))
    }
}

fn validate_route_host(h: &str) -> Result<Box<str>, InvariantError> {
    let lower = h.to_ascii_lowercase();
    let ok = !lower.is_empty()
        && lower.len() <= 253
        && !lower.contains('/')
        && lower.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || b == b'.'
                || b == b'-'
                || b == b':'
                || b == b'['
                || b == b']'
        });
    if ok {
        Ok(lower.into_boxed_str())
    } else {
        Err(fail(format!(
            "route_host {h:?} must be a lower-case host name (optionally with :port)"
        )))
    }
}

// ---------------------------------------------------------------- SyncTask

/// Budget thresholds for one category (database.md §4.2). Evaluated with
/// integer arithmetic: freeze when `d > max_count || (d > min_count && d * 100 > n * percent)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetThresholds {
    max_count: u32,
    min_count: u32,
    percent: u32,
}

impl BudgetThresholds {
    /// Defaults from architecture.md §6.4.
    pub const VIDEO_DEFAULT: Self = Self {
        max_count: 50,
        min_count: 5,
        percent: 1,
    };
    /// Defaults from architecture.md §6.4.
    pub const META_DEFAULT: Self = Self {
        max_count: 200,
        min_count: 20,
        percent: 5,
    };

    /// `min_count <= max_count`, `percent <= 100`.
    pub fn new(max_count: u32, min_count: u32, percent: u32) -> Result<Self, InvariantError> {
        if min_count > max_count || percent > 100 {
            return Err(fail(
                "budget thresholds need min_count <= max_count and percent <= 100",
            ));
        }
        Ok(Self {
            max_count,
            min_count,
            percent,
        })
    }

    /// Absolute ceiling.
    #[must_use]
    pub const fn max_count(&self) -> u32 {
        self.max_count
    }
    /// Deletions below this never trigger the percentage rule.
    #[must_use]
    pub const fn min_count(&self) -> u32 {
        self.min_count
    }
    /// Percentage of the baseline that triggers freezing.
    #[must_use]
    pub const fn percent(&self) -> u32 {
        self.percent
    }

    /// Whether `d` deletions out of `n` baseline entries exceed the budget.
    #[must_use]
    pub const fn is_exceeded(&self, d: u64, n: u64) -> bool {
        d > self.max_count as u64
            || (d > self.min_count as u64
                && d.saturating_mul(100) > n.saturating_mul(self.percent as u64))
    }
}

/// `sync_tasks.delete_budget_config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteBudget {
    /// Video main budget.
    pub video: BudgetThresholds,
    /// Independent metadata budget.
    pub meta: BudgetThresholds,
}

impl DeleteBudget {
    /// Documented defaults.
    pub const DEFAULT: Self = Self {
        video: BudgetThresholds::VIDEO_DEFAULT,
        meta: BudgetThresholds::META_DEFAULT,
    };
}

/// A synchronisation task (`sync_tasks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncTask {
    id: TaskId,
    name: String,
    account_id: AccountId,
    remote_root_id: FileId,
    remote_root_path: RemotePath,
    local_root: LocalRoot,
    delete_budget: DeleteBudget,
    soft_delete_scans: u32,
    path_policy: PathPolicy,
    fsync_files: bool,
    sync_options: crate::sync_options::SyncOptions,
    cron_expr: Option<Box<str>>,
    incremental_cron_expr: Option<Box<str>>,
    enabled: bool,
    retired_at: Option<OffsetDateTime>,
}

/// Everything needed to rebuild a [`SyncTask`] from a database row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncTaskParams {
    /// Primary key.
    pub id: TaskId,
    /// Name.
    pub name: String,
    /// Owning account.
    pub account_id: AccountId,
    /// Netdisk root directory id.
    pub remote_root_id: FileId,
    /// Normalised remote root path.
    pub remote_root_path: RemotePath,
    /// Normalised host root directory.
    pub local_root: LocalRoot,
    /// Delete budgets.
    pub delete_budget: DeleteBudget,
    /// Grace scans before a missing file counts (`>= 1`).
    pub soft_delete_scans: u32,
    /// Component byte limit (`32..=255`).
    pub path_policy: PathPolicy,
    /// `fsync` every written file.
    pub fsync_files: bool,
    /// Task-specific filters and metadata download switches.
    pub sync_options: crate::sync_options::SyncOptions,
    /// Cron expression for full scans, if scheduled.
    pub cron_expr: Option<String>,
    /// Cron expression for incremental runs (`[Phase 2]`, P2-1.3), if
    /// scheduled; same normalisation and length rule as `cron_expr`.
    pub incremental_cron_expr: Option<String>,
    /// Whether the scheduler may run it.
    pub enabled: bool,
}

/// Validate an optional cron column: blank clears, otherwise at most 64
/// characters (the `VARCHAR(64)` column). Field-level normalisation
/// (5-field → 6-field) happens at the Admin API entry point.
fn checked_cron(field: &str, raw: Option<&str>) -> Result<Option<Box<str>>, InvariantError> {
    match raw.map(str::trim).filter(|c| !c.is_empty()) {
        None => Ok(None),
        Some(c) if c.len() > 64 => Err(fail(format!("{field} must be at most 64 characters"))),
        Some(c) => Ok(Some(c.to_owned().into_boxed_str())),
    }
}

impl SyncTask {
    /// Create a task with documented defaults for budgets, grace scans and
    /// `fsync`; `max_component_bytes` must be `32..=255`. `local_root` must be disjoint from every existing task root —
    /// callers pass them in so the invariant is checked here, once.
    pub fn create(
        name: &str,
        account_id: AccountId,
        remote_root_id: FileId,
        remote_root_path: &str,
        local_root: &str,
        existing_roots: &[LocalRoot],
        max_component_bytes: u32,
    ) -> Result<Self, InvariantError> {
        let local_root = path::normalize_local_root(local_root).map_err(|_| {
            fail(format!(
                "local_root {local_root:?} must be an absolute path without '..'"
            ))
        })?;
        Self::ensure_root_disjoint(&local_root, existing_roots)?;
        Self::rehydrate(SyncTaskParams {
            id: TaskId::generate(),
            name: name.to_owned(),
            account_id,
            remote_root_id,
            remote_root_path: RemotePath::new(remote_root_path).map_err(|_| {
                fail(format!(
                    "remote_root_path {remote_root_path:?} must be an absolute path"
                ))
            })?,
            local_root,
            delete_budget: DeleteBudget::DEFAULT,
            soft_delete_scans: 2,
            path_policy: PathPolicy::new(max_component_bytes as usize)
                .map_err(|_| fail("max_component_bytes must be 32..=255"))?,
            fsync_files: false,
            sync_options: crate::sync_options::SyncOptions::default(),
            cron_expr: None,
            incremental_cron_expr: None,
            enabled: true,
        })
    }

    /// Validate a root change against the other tasks' roots (PATCH guard).
    pub fn ensure_root_disjoint(
        new_root: &LocalRoot,
        other_roots: &[LocalRoot],
    ) -> Result<(), InvariantError> {
        path::ensure_disjoint_roots(std::iter::once(new_root).chain(other_roots))
            .map_err(|e| fail(e.to_string()))
    }

    /// Rebuild from stored values, enforcing every invariant.
    pub fn rehydrate(p: SyncTaskParams) -> Result<Self, InvariantError> {
        Self::restore_lifecycle(p, None)
    }

    /// Retirement is separate from scheduling and cannot be restored as enabled.
    pub fn restore_lifecycle(
        p: SyncTaskParams,
        retired_at: Option<OffsetDateTime>,
    ) -> Result<Self, InvariantError> {
        if retired_at.is_some() && p.enabled {
            return Err(fail("retired task cannot be enabled"));
        }
        check_name("sync task name", &p.name, 128)?;
        if p.soft_delete_scans == 0 {
            return Err(fail("soft_delete_scans must be >= 1"));
        }
        if p.path_policy.max_component_bytes() < 32 {
            // `PathPolicy` can only be built in range; guard against future refactors.
            return Err(fail("max_component_bytes must be 32..=255"));
        }
        let cron_expr = checked_cron("cron_expr", p.cron_expr.as_deref())?;
        let incremental_cron_expr =
            checked_cron("incremental_cron_expr", p.incremental_cron_expr.as_deref())?;
        Ok(Self {
            id: p.id,
            name: p.name.trim().to_owned(),
            account_id: p.account_id,
            remote_root_id: p.remote_root_id,
            remote_root_path: p.remote_root_path,
            local_root: p.local_root,
            delete_budget: p.delete_budget,
            soft_delete_scans: p.soft_delete_scans,
            path_policy: p.path_policy,
            fsync_files: p.fsync_files,
            sync_options: p.sync_options,
            cron_expr,
            incremental_cron_expr,
            enabled: p.enabled,
            retired_at,
        })
    }

    /// Permanent exit from normal work; ownership and recovery identity survive.
    #[must_use]
    pub fn retired_at(&self) -> Option<OffsetDateTime> {
        self.retired_at
    }

    /// Primary key.
    #[must_use]
    pub fn id(&self) -> TaskId {
        self.id
    }
    /// Name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Owning account.
    #[must_use]
    pub fn account_id(&self) -> AccountId {
        self.account_id
    }
    /// Netdisk root directory id.
    #[must_use]
    pub fn remote_root_id(&self) -> &FileId {
        &self.remote_root_id
    }
    /// Normalised remote root path.
    #[must_use]
    pub fn remote_root_path(&self) -> &RemotePath {
        &self.remote_root_path
    }
    /// Normalised host root directory.
    #[must_use]
    pub fn local_root(&self) -> &LocalRoot {
        &self.local_root
    }
    /// Delete budgets.
    #[must_use]
    pub fn delete_budget(&self) -> DeleteBudget {
        self.delete_budget
    }
    /// Grace scans.
    #[must_use]
    pub fn soft_delete_scans(&self) -> u32 {
        self.soft_delete_scans
    }
    /// Component byte limit.
    #[must_use]
    pub fn max_component_bytes(&self) -> usize {
        self.path_policy.max_component_bytes()
    }
    /// Path policy for sanitising this task's file names.
    #[must_use]
    pub fn path_policy(&self) -> PathPolicy {
        self.path_policy
    }
    /// `fsync` flag.
    #[must_use]
    pub fn fsync_files(&self) -> bool {
        self.fsync_files
    }
    /// Inclusion policy for this task, retained for the entire run.
    pub fn sync_options(&self) -> &crate::sync_options::SyncOptions {
        &self.sync_options
    }
    /// Cron expression for full scans, if any.
    #[must_use]
    pub fn cron_expr(&self) -> Option<&str> {
        self.cron_expr.as_deref()
    }
    /// Cron expression for incremental runs, if any.
    #[must_use]
    pub fn incremental_cron_expr(&self) -> Option<&str> {
        self.incremental_cron_expr.as_deref()
    }
    /// Whether the scheduler may run it.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

// ---------------------------------------------------------------- MediaFile

/// A managed file (`media_files`) — video `.strm` or a metadata sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFile {
    id: MediaFileId,
    task_id: TaskId,
    account_id: AccountId,
    driver_kind: DriverKind,
    file_id: FileId,
    play_key: Option<PlayKey>,
    category: FileCategory,
    remote_rel_path: String,
    local_rel_path: Option<Box<str>>,
    pending_target_path: Option<Box<str>>,
    size_bytes: u64,
    sha1: Option<Sha1Hex>,
    remote_mtime: Option<OffsetDateTime>,
    status: FileStatus,
    row_version: u64,
    missing_scans: u32,
    delete_protected: bool,
    last_seen_run_seq: u64,
    last_missing_run_seq: u64,
    last_seen_at: OffsetDateTime,
}

/// Everything needed to rebuild a [`MediaFile`] from a database row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFileParams {
    /// Primary key.
    pub id: MediaFileId,
    /// Owning task.
    pub task_id: TaskId,
    /// Owning account (denormalised for the hot path).
    pub account_id: AccountId,
    /// Driver family.
    pub driver_kind: DriverKind,
    /// Netdisk file id.
    pub file_id: FileId,
    /// Playback key (required for `VIDEO`).
    pub play_key: Option<PlayKey>,
    /// Category.
    pub category: FileCategory,
    /// Path relative to the remote root.
    pub remote_rel_path: String,
    /// Path Vane currently holds on disk relative to `local_root` (`None` only for `CONFLICT_CREATE`).
    pub local_rel_path: Option<String>,
    /// Move target while `MOVING` / `CONFLICT_MOVE`.
    pub pending_target_path: Option<String>,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Remote content hash, if known.
    pub sha1: Option<Sha1Hex>,
    /// Remote modification time.
    pub remote_mtime: Option<OffsetDateTime>,
    /// Lifecycle status.
    pub status: FileStatus,
    /// Optimistic row version (`>= 1`).
    pub row_version: u64,
    /// Consecutive clean scans without the file.
    pub missing_scans: u32,
    /// Administrator rejected a delete; keep until it reappears.
    pub delete_protected: bool,
    /// Last run seq that saw the file.
    pub last_seen_run_seq: u64,
    /// Last run seq that advanced `missing_scans`.
    pub last_missing_run_seq: u64,
    /// Wall-clock of the last sighting.
    pub last_seen_at: OffsetDateTime,
}

impl MediaFile {
    /// Open a new file with the write-ahead intent: status `WRITING`, `local_rel_path`
    /// set to the intended target, `row_version = 1`.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_write(
        task_id: TaskId,
        account_id: AccountId,
        driver_kind: DriverKind,
        file_id: FileId,
        play_key: Option<PlayKey>,
        category: FileCategory,
        remote_rel_path: &str,
        target_local_rel_path: &str,
        size_bytes: u64,
        sha1: Option<Sha1Hex>,
        remote_mtime: Option<OffsetDateTime>,
        now: OffsetDateTime,
    ) -> Result<Self, InvariantError> {
        Self::rehydrate(MediaFileParams {
            id: MediaFileId::generate(),
            task_id,
            account_id,
            driver_kind,
            file_id,
            play_key,
            category,
            remote_rel_path: remote_rel_path.to_owned(),
            local_rel_path: Some(target_local_rel_path.to_owned()),
            pending_target_path: None,
            size_bytes,
            sha1,
            remote_mtime,
            status: FileStatus::Writing,
            row_version: 1,
            missing_scans: 0,
            delete_protected: false,
            last_seen_run_seq: 0,
            last_missing_run_seq: 0,
            last_seen_at: now,
        })
    }

    /// Rebuild from stored values, enforcing every invariant (database.md §4.1).
    pub fn rehydrate(p: MediaFileParams) -> Result<Self, InvariantError> {
        if p.category == FileCategory::Video && p.play_key.is_none() {
            return Err(fail("VIDEO files require a play_key"));
        }
        path::validate_relative_path(&p.remote_rel_path).map_err(|_| {
            fail(format!(
                "remote_rel_path {:?} must be a relative path without '.'/'..' components",
                p.remote_rel_path
            ))
        })?;
        for (which, v) in [
            ("local_rel_path", &p.local_rel_path),
            ("pending_target_path", &p.pending_target_path),
        ] {
            if let Some(v) = v {
                path::validate_relative_path(v).map_err(|_| {
                    fail(format!(
                        "{which} {v:?} must be a relative path without '.'/'..' components"
                    ))
                })?;
            }
        }
        match p.status {
            FileStatus::ConflictCreate if p.local_rel_path.is_some() => {
                return Err(fail("CONFLICT_CREATE requires local_rel_path = NULL"));
            }
            // CONFLICT_CREATE never held a path; DELETED is NULL when the file
            // never materialised (expired CONFLICT_CREATE / vanished intent).
            FileStatus::ConflictCreate | FileStatus::Deleted => {}
            _ if p.local_rel_path.is_none() => {
                return Err(fail(format!(
                    "{} requires a non-NULL local_rel_path",
                    p.status
                )));
            }
            _ => {}
        }
        let needs_target = matches!(p.status, FileStatus::Moving | FileStatus::ConflictMove);
        if needs_target != p.pending_target_path.is_some() {
            return Err(fail(format!(
                "{} requires pending_target_path to be {} than NULL",
                p.status,
                if needs_target { "other" } else { "nothing" }
            )));
        }
        if p.row_version == 0 {
            return Err(fail("row_version must be >= 1"));
        }
        Ok(Self {
            id: p.id,
            task_id: p.task_id,
            account_id: p.account_id,
            driver_kind: p.driver_kind,
            file_id: p.file_id,
            play_key: p.play_key,
            category: p.category,
            remote_rel_path: p.remote_rel_path,
            local_rel_path: p.local_rel_path.map(Into::into),
            pending_target_path: p.pending_target_path.map(Into::into),
            size_bytes: p.size_bytes,
            sha1: p.sha1,
            remote_mtime: p.remote_mtime,
            status: p.status,
            row_version: p.row_version,
            missing_scans: p.missing_scans,
            delete_protected: p.delete_protected,
            last_seen_run_seq: p.last_seen_run_seq,
            last_missing_run_seq: p.last_missing_run_seq,
            last_seen_at: p.last_seen_at,
        })
    }

    /// Primary key.
    #[must_use]
    pub fn id(&self) -> MediaFileId {
        self.id
    }
    /// Owning task.
    #[must_use]
    pub fn task_id(&self) -> TaskId {
        self.task_id
    }
    /// Owning account.
    #[must_use]
    pub fn account_id(&self) -> AccountId {
        self.account_id
    }
    /// Driver family.
    #[must_use]
    pub fn driver_kind(&self) -> DriverKind {
        self.driver_kind
    }
    /// Netdisk file id.
    #[must_use]
    pub fn file_id(&self) -> &FileId {
        &self.file_id
    }
    /// Playback key.
    #[must_use]
    pub fn play_key(&self) -> Option<&PlayKey> {
        self.play_key.as_ref()
    }
    /// Category.
    #[must_use]
    pub fn category(&self) -> FileCategory {
        self.category
    }
    /// Remote relative path.
    #[must_use]
    pub fn remote_rel_path(&self) -> &str {
        &self.remote_rel_path
    }
    /// Held local relative path.
    #[must_use]
    pub fn local_rel_path(&self) -> Option<&str> {
        self.local_rel_path.as_deref()
    }
    /// Pending move target.
    #[must_use]
    pub fn pending_target_path(&self) -> Option<&str> {
        self.pending_target_path.as_deref()
    }
    /// Size in bytes.
    #[must_use]
    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }
    /// Remote SHA-1.
    #[must_use]
    pub fn sha1(&self) -> Option<&Sha1Hex> {
        self.sha1.as_ref()
    }
    /// Remote mtime.
    #[must_use]
    pub fn remote_mtime(&self) -> Option<OffsetDateTime> {
        self.remote_mtime
    }
    /// Lifecycle status.
    #[must_use]
    pub fn status(&self) -> FileStatus {
        self.status
    }
    /// Row version.
    #[must_use]
    pub fn row_version(&self) -> u64 {
        self.row_version
    }
    /// Consecutive misses.
    #[must_use]
    pub fn missing_scans(&self) -> u32 {
        self.missing_scans
    }
    /// Delete protection flag.
    #[must_use]
    pub fn delete_protected(&self) -> bool {
        self.delete_protected
    }
    /// Last run seq that saw the file.
    #[must_use]
    pub fn last_seen_run_seq(&self) -> u64 {
        self.last_seen_run_seq
    }
    /// Last run seq that advanced `missing_scans`.
    #[must_use]
    pub fn last_missing_run_seq(&self) -> u64 {
        self.last_missing_run_seq
    }
    /// Last sighting time.
    #[must_use]
    pub fn last_seen_at(&self) -> OffsetDateTime {
        self.last_seen_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::Credentials;
    use time::Duration;

    fn creds() -> Credentials {
        let now = OffsetDateTime::UNIX_EPOCH + Duration::days(20_000);
        Credentials::new(
            SecretString::new("ACCESS-TOKEN-XYZ"),
            SecretString::new("REFRESH-TOKEN-XYZ"),
            now,
            now + Duration::days(365),
        )
        .unwrap()
    }

    #[test]
    fn account_register_and_rehydrate() {
        let a = Account::register("  main ", DriverKind::Open115, creds()).unwrap();
        assert_eq!(a.name(), "main");
        assert_eq!(a.status(), AccountStatus::Active);
        assert_eq!(a.limits(), RateLimits::default());
        let dbg = format!("{a:?}");
        assert!(
            dbg.contains("[REDACTED]") && !dbg.contains("TOKEN-XYZ"),
            "Debug must redact credentials: {dbg}"
        );
        let p = AccountParams {
            id: a.id(),
            name: "main".into(),
            driver_kind: DriverKind::Open115,
            status: AccountStatus::ReauthRequired,
            ip_scope: IpScope::ClientIp,
            limits: RateLimits::new(0.5, 1.0).unwrap(),
            credentials: creds(),
        };
        let b = Account::rehydrate(p).unwrap();
        assert_eq!(b.status(), AccountStatus::ReauthRequired);
        assert_eq!(b.ip_scope(), IpScope::ClientIp);
        for bad in ["", "   ", &"x".repeat(129), "bad\u{7}name"] {
            assert!(
                Account::register(bad, DriverKind::Open115, creds()).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rate_limit_bounds() {
        assert_eq!(RateLimits::default().list_qps(), 1.0);
        assert_eq!(RateLimits::default().downurl_qps(), 2.0);
        assert!(RateLimits::new(0.0, 1.0).is_err());
        assert!(RateLimits::new(f32::NAN, 1.0).is_err());
        assert!(RateLimits::new(1.0, 100.1).is_err());
        assert!(RateLimits::new(100.0, 100.0).is_ok());
    }

    #[test]
    fn quota_defaults_are_valid_and_shared_by_both_literal_forms() {
        // `RateLimits::default()` is a literal construction; it must equal the
        // validated `QuotaParams::DEFAULT` field for field.
        assert_eq!(
            RateLimits::default(),
            QuotaParams::DEFAULT.validate().unwrap()
        );
        assert_eq!(RateLimits::default().params(), QuotaParams::DEFAULT);
        assert_eq!(QuotaParams::default(), QuotaParams::DEFAULT);
        // The Phase 1 constructor keeps its two knobs and fills Phase 2 defaults.
        let p1 = RateLimits::new(0.5, 7.25).unwrap();
        assert_eq!((p1.list_qps(), p1.downurl_qps()), (0.5, 7.25));
        assert_eq!(p1.params(), QuotaParams::phase1(0.5, 7.25));
        assert_eq!(p1.qpm(), 120);
        assert_eq!(p1.qph(), 1_200);
        assert_eq!(p1.p0_reserve_ratio(), 0.35);
        assert_eq!(p1.p2_max_hour_utilization(), 0.50);
        assert_eq!(p1.sync_cooldown_secs(), 1_800);
        assert_eq!(p1.playback_cooldown_secs(), 60);
        // `params()` round-trips through `from_params`.
        assert_eq!(RateLimits::from_params(p1.params()).unwrap(), p1);
    }

    #[test]
    fn phase2_quota_knobs_are_bounds_checked() {
        let ok = QuotaParams {
            qpm: 30,
            qph: 300,
            p0_reserve_ratio: 0.5,
            p2_max_hour_utilization: 1.0,
            sync_cooldown_secs: 3_600,
            playback_cooldown_secs: 5,
            ..QuotaParams::DEFAULT
        };
        let l = RateLimits::from_params(ok).unwrap();
        assert_eq!((l.qpm(), l.qph()), (30, 300));
        assert_eq!(l.p0_reserve_ratio(), 0.5);
        assert_eq!(l.p2_max_hour_utilization(), 1.0);
        assert_eq!(l.sync_cooldown_secs(), 3_600);
        assert_eq!(l.playback_cooldown_secs(), 5);
        // Boundaries: the P0 floor is inclusive, its ceiling leaves P1 a pool.
        assert!(
            RateLimits::from_params(QuotaParams {
                p0_reserve_ratio: RateLimits::MIN_P0_RESERVE_RATIO,
                ..QuotaParams::DEFAULT
            })
            .is_ok()
        );
        for (field, bad) in [
            (
                "qpm",
                QuotaParams {
                    qpm: 0,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "qph",
                QuotaParams {
                    qph: 0,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p0_reserve_ratio",
                QuotaParams {
                    p0_reserve_ratio: 0.34,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p0_reserve_ratio",
                QuotaParams {
                    p0_reserve_ratio: 0.95,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p0_reserve_ratio",
                QuotaParams {
                    p0_reserve_ratio: f32::NAN,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p2_max_hour_utilization",
                QuotaParams {
                    p2_max_hour_utilization: 0.0,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p2_max_hour_utilization",
                QuotaParams {
                    p2_max_hour_utilization: 1.01,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "sync_cooldown_secs",
                QuotaParams {
                    sync_cooldown_secs: 0,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "sync_cooldown_secs",
                QuotaParams {
                    sync_cooldown_secs: RateLimits::MAX_COOLDOWN_SECS + 1,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "playback_cooldown_secs",
                QuotaParams {
                    playback_cooldown_secs: 0,
                    ..QuotaParams::DEFAULT
                },
            ),
        ] {
            let err = bad.validate().unwrap_err();
            assert!(err.to_string().contains(field), "{field}: {err}");
        }
    }

    fn server(route: Option<&str>, port: Option<u16>) -> Result<MediaServer, InvariantError> {
        MediaServer::register(
            "emby",
            ServerKind::Emby,
            UpstreamUrl::new("http://emby:8096").unwrap(),
            SecretString::new("k"),
            route,
            port,
            vec![],
        )
    }

    #[test]
    fn media_server_requires_route_or_port_and_normalises_host() {
        assert!(server(None, None).is_err());
        let s = server(Some("Media.Example.COM"), None).unwrap();
        assert_eq!(s.route_host(), Some("media.example.com"));
        assert!(server(Some("bad host"), None).is_err());
        assert!(server(Some("host/path"), None).is_err());
        assert!(server(None, Some(0)).is_err());
        assert!(server(None, Some(8098)).is_ok());
        assert!(UpstreamUrl::new("emby:8096").is_err());
        assert!(
            MediaServer::register(
                "x",
                ServerKind::Jellyfin,
                UpstreamUrl::new("http://j:8096").unwrap(),
                SecretString::default(),
                Some("h"),
                None,
                vec![]
            )
            .is_err()
        );
    }

    #[test]
    fn path_prefix_mapping_picks_longest_match() {
        let map = vec![
            PathPrefixMapping::new("/media", "/volume1/media").unwrap(),
            PathPrefixMapping::new("/media/movies", "/volume2/movies").unwrap(),
        ];
        let s = MediaServer::register(
            "emby",
            ServerKind::Emby,
            UpstreamUrl::new("http://e:8096").unwrap(),
            SecretString::new("k"),
            Some("e"),
            None,
            map,
        )
        .unwrap();
        assert_eq!(
            s.map_item_path_to_host("/media/movies/x/y.strm").as_deref(),
            Some("/volume2/movies/x/y.strm")
        );
        assert_eq!(
            s.map_item_path_to_host("/media/tv/a.strm").as_deref(),
            Some("/volume1/media/tv/a.strm")
        );
        assert_eq!(s.map_item_path_to_host("/media-sibling/a.strm"), None);
        assert!(PathPrefixMapping::new("relative", "/x").is_err());
        let root_map = MediaServer::register(
            "root",
            ServerKind::Emby,
            UpstreamUrl::new("http://e:8096").unwrap(),
            SecretString::new("k"),
            Some("r"),
            None,
            vec![PathPrefixMapping::new("/", "/").unwrap()],
        )
        .unwrap();
        assert_eq!(
            root_map.map_item_path_to_host("/media/x.strm").as_deref(),
            Some("/media/x.strm")
        );
        assert_eq!(root_map.map_item_path_to_host("/").as_deref(), Some("/"));
    }

    #[test]
    fn sync_task_defaults_and_root_disjointness() {
        let roots = vec![path::normalize_local_root("/media/movies").unwrap()];
        let t = SyncTask::create(
            "task",
            AccountId::generate(),
            FileId::new("0").unwrap(),
            "/",
            "/media/series",
            &roots,
            240,
        )
        .unwrap();
        assert_eq!(t.soft_delete_scans(), 2);
        assert_eq!(t.delete_budget(), DeleteBudget::DEFAULT);
        assert!(!t.fsync_files() && t.enabled() && t.cron_expr().is_none());
        assert!(t.incremental_cron_expr().is_none());
        assert_eq!(t.path_policy().max_component_bytes(), 240);
        // nested under an existing root
        assert!(
            SyncTask::create(
                "task",
                AccountId::generate(),
                FileId::new("0").unwrap(),
                "/",
                "/media/movies/sub",
                &roots,
                240
            )
            .is_err()
        );
        // parent of an existing root
        assert!(
            SyncTask::create(
                "task",
                AccountId::generate(),
                FileId::new("0").unwrap(),
                "/",
                "/media",
                &roots,
                240
            )
            .is_err()
        );
        // sibling is fine
        assert!(
            SyncTask::create(
                "task",
                AccountId::generate(),
                FileId::new("0").unwrap(),
                "/",
                "/media2",
                &roots,
                130
            )
            .is_ok()
        );
        // bad params
        assert!(
            SyncTask::create(
                "task",
                AccountId::generate(),
                FileId::new("0").unwrap(),
                "/",
                "/ok",
                &[],
                31
            )
            .is_err()
        );
        let base_params = SyncTaskParams {
            id: TaskId::generate(),
            name: "n".into(),
            account_id: AccountId::generate(),
            remote_root_id: FileId::new("0").unwrap(),
            remote_root_path: RemotePath::new("/").unwrap(),
            local_root: path::normalize_local_root("/ok").unwrap(),
            delete_budget: DeleteBudget::DEFAULT,
            soft_delete_scans: 2,
            path_policy: PathPolicy::new(240).unwrap(),
            fsync_files: false,
            sync_options: Default::default(),
            cron_expr: None,
            incremental_cron_expr: None,
            enabled: true,
        };
        let retired_at = OffsetDateTime::UNIX_EPOCH;
        assert!(SyncTask::restore_lifecycle(base_params.clone(), Some(retired_at)).is_err());
        let disabled = SyncTaskParams {
            enabled: false,
            ..base_params.clone()
        };
        assert!(
            SyncTask::rehydrate(disabled.clone())
                .unwrap()
                .retired_at()
                .is_none()
        );
        let retired = SyncTask::restore_lifecycle(disabled, Some(retired_at)).unwrap();
        assert_eq!(retired.retired_at(), Some(retired_at));
        assert!(!retired.enabled());
        let bad_scans = SyncTaskParams {
            soft_delete_scans: 0,
            ..base_params.clone()
        };
        assert!(SyncTask::rehydrate(bad_scans).is_err());
        // Both cron columns share one rule: blank clears, trim, ≤ 64 chars.
        let with_crons = SyncTaskParams {
            cron_expr: Some("  0 */30 * * * *  ".into()),
            incremental_cron_expr: Some("   ".into()),
            ..base_params.clone()
        };
        let t = SyncTask::rehydrate(with_crons).unwrap();
        assert_eq!(t.cron_expr(), Some("0 */30 * * * *"));
        assert_eq!(t.incremental_cron_expr(), None, "blank clears");
        let sixty_five = "x".repeat(65);
        let too_long = SyncTaskParams {
            incremental_cron_expr: Some(sixty_five),
            ..base_params.clone()
        };
        let err = SyncTask::rehydrate(too_long).unwrap_err();
        assert!(err.to_string().contains("incremental_cron_expr"));
        let longest = SyncTaskParams {
            incremental_cron_expr: Some("0 0 3 1 1 * 2027".repeat(2)), // 32 chars
            ..base_params
        };
        assert_eq!(
            SyncTask::rehydrate(longest)
                .unwrap()
                .incremental_cron_expr(),
            Some("0 0 3 1 1 * 20270 0 3 1 1 * 2027")
        );
    }

    #[test]
    fn delete_budget_math_matches_database_doc() {
        let v = BudgetThresholds::VIDEO_DEFAULT;
        assert!(!v.is_exceeded(50, 1_000_000));
        assert!(v.is_exceeded(51, 1_000_000));
        assert!(!v.is_exceeded(5, 100)); // 5 of 100 = 5% but d <= min_count
        assert!(v.is_exceeded(6, 100)); // 6 of 100 = 6% > 1%
        assert!(!v.is_exceeded(5, 0)); // n = 0 edge: d not > min_count
        let m = BudgetThresholds::META_DEFAULT;
        assert!(!m.is_exceeded(20, 0));
        assert!(m.is_exceeded(21, 100)); // 21% > 5%
        assert!(!m.is_exceeded(20, 100)); // 20% but d <= min_count
        assert!(m.is_exceeded(201, 1_000_000));
        assert!(BudgetThresholds::new(10, 11, 1).is_err());
        assert!(BudgetThresholds::new(10, 1, 101).is_err());
    }

    fn file(
        status: FileStatus,
        local: Option<&str>,
        target: Option<&str>,
        cat: FileCategory,
        key: Option<&str>,
    ) -> Result<MediaFile, InvariantError> {
        MediaFile::rehydrate(MediaFileParams {
            id: MediaFileId::generate(),
            task_id: TaskId::generate(),
            account_id: AccountId::generate(),
            driver_kind: DriverKind::Open115,
            file_id: FileId::new("2323423573680609857").unwrap(),
            play_key: key.map(PlayKey::new).transpose().unwrap(),
            category: cat,
            remote_rel_path: "Movies/X (2024)/X.mkv".into(),
            local_rel_path: local.map(str::to_owned),
            pending_target_path: target.map(str::to_owned),
            size_bytes: 10,
            sha1: Some(Sha1Hex::new(&"a".repeat(40)).unwrap()),
            remote_mtime: None,
            status,
            row_version: 1,
            missing_scans: 0,
            delete_protected: false,
            last_seen_run_seq: 0,
            last_missing_run_seq: 0,
            last_seen_at: OffsetDateTime::UNIX_EPOCH,
        })
    }

    #[test]
    fn media_file_invariants_follow_the_state_table() {
        assert!(
            file(
                FileStatus::Active,
                Some("a.strm"),
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::Active,
                Some("a.strm"),
                None,
                FileCategory::Video,
                None
            )
            .is_err(),
            "VIDEO needs play_key"
        );
        assert!(
            file(
                FileStatus::Active,
                Some("a.strm"),
                None,
                FileCategory::Nfo,
                None
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::ConflictCreate,
                None,
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::ConflictCreate,
                Some("a.strm"),
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_err(),
            "CONFLICT_CREATE must have NULL path"
        );
        assert!(
            file(FileStatus::Active, None, None, FileCategory::Nfo, None).is_err(),
            "ACTIVE needs a path"
        );
        assert!(
            file(FileStatus::Deleted, None, None, FileCategory::Nfo, None).is_ok(),
            "DELETED may be NULL when the file never materialised"
        );
        assert!(
            file(
                FileStatus::Moving,
                Some("old.strm"),
                Some("new.strm"),
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::Moving,
                Some("old.strm"),
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_err(),
            "MOVING needs a target"
        );
        assert!(
            file(
                FileStatus::ConflictMove,
                Some("old.strm"),
                Some("new.strm"),
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::Active,
                Some("a.strm"),
                Some("t"),
                FileCategory::Video,
                Some("k")
            )
            .is_err(),
            "ACTIVE must not carry a target"
        );
        assert!(
            file(
                FileStatus::Deleted,
                Some("history.strm"),
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::Writing,
                None,
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_err(),
            "WRITING carries the target path"
        );
        assert!(
            file(
                FileStatus::Active,
                Some("../escape"),
                None,
                FileCategory::Nfo,
                None
            )
            .is_err()
        );
        assert!(
            file(
                FileStatus::Active,
                Some("/abs"),
                None,
                FileCategory::Nfo,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn begin_write_opens_with_intent() {
        let f = MediaFile::begin_write(
            TaskId::generate(),
            AccountId::generate(),
            DriverKind::Open115,
            FileId::new("1").unwrap(),
            Some(PlayKey::new("k").unwrap()),
            FileCategory::Video,
            "Movies/X.mkv",
            "Movies/X.strm",
            10,
            None,
            None,
            OffsetDateTime::UNIX_EPOCH,
        )
        .unwrap();
        assert_eq!(f.status(), FileStatus::Writing);
        assert_eq!(f.local_rel_path(), Some("Movies/X.strm"));
        assert_eq!(f.row_version(), 1);
        assert_eq!(f.task_id().as_uuid().get_version_num(), 7);
    }
}
