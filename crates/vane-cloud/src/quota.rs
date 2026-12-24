//! Three-channel quota and dual-domain AIMD breakers (architecture.md §5.3).
//!
//! Per account the governor keeps:
//! * one GCRA bucket per API channel ([`Channel::List`] / [`Channel::Downurl`])
//!   for the QPS limit,
//! * ring windows of recent download-link requests for QPM / QPH,
//! * the P0 "active" marker that suppresses P2,
//! * two physically isolated breakers, [`Domain::Sync`] and [`Domain::Playback`].
//!
//! Classes (`vane_core::enums::QuotaClass`): **P0** (playback, active
//! transcodes) may use the whole QPM/QPH windows, queues for at most
//! `p0_queue_timeout` and then fails fast; **P1** (incremental sync, webhook
//! targets, metadata downloads) and **P2** (full BFS, inactive background
//! probes) only ever use the non-reserved pool (`limits − ⌈limits ×
//! p0_reserve_ratio⌉`); P2 additionally waits while P0 is active and while
//! the hour window is at `p2_max_hour_utilization` or above.
//!
//! Breakers: a `429` on the sync channel opens `Sync` only; a playback `429`
//! opens `Playback` **and** trips `Sync` (§5.2 linkage), never the other way
//! round. After the cooldown one half-open probe is admitted; its success
//! closes the breaker and starts AIMD recovery (the rate was halved on open
//! and ramps back linearly after 10 minutes without errors), its failure
//! reopens it and halves again.
//!
//! Everything reads time from an injectable [`Clock`]: `SystemClock` in
//! production, [`ManualClock`] for deterministic tests. The governor does no
//! I/O; snapshots of its state are handed to a [`SnapshotSink`] by
//! [`QuotaGovernor::flush`] so persistence never happens under the lock.

use std::{
    collections::{HashMap, VecDeque},
    fmt::Debug,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering as AtomicOrdering},
    },
    time::Duration,
};

use crate::account::RateLimits;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::{enums::QuotaClass, ids::AccountId};

/// API channel a request hits — selects the QPS bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Directory listings (scans and remote rechecks).
    List,
    /// Download-link requests (playback / metadata fetch).
    Downurl,
}

/// Which breaker a request consults. P0 → `Playback`; P1 / P2 → `Sync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Domain {
    /// Background sync (listings, metadata links).
    Sync,
    /// Playback link fetches.
    Playback,
}

/// Monotonic time source with a sleep, so limiter behaviour is testable.
pub trait Clock: Send + Sync + Debug {
    /// Time elapsed since the clock's origin.
    fn now(&self) -> Duration;
    /// Resolve once the clock reads `until`. A real clock sleeps; a manual
    /// clock jumps straight there.
    fn sleep_until(&self, until: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

/// Wall-clock-backed [`Clock`] (`tokio` sleep).
pub struct SystemClock {
    start: std::time::Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Debug for SystemClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SystemClock")
    }
}

impl SystemClock {
    /// Start the clock now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
        }
    }

    /// Shared, as every consumer needs it.
    #[must_use]
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::new())
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn sleep_until(&self, until: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let deadline = tokio::time::Instant::from_std(self.start + until);
        Box::pin(async move { tokio::time::sleep_until(deadline).await })
    }
}

/// Deterministic [`Clock`] for tests in every crate: `advance` moves time,
/// `sleep_until` jumps to the deadline without yielding to the scheduler.
#[derive(Debug, Default)]
pub struct ManualClock {
    nanos: AtomicU64,
}

impl ManualClock {
    /// A fresh clock at `t = 0`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Shared handle.
    #[must_use]
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::new())
    }

    /// Move the clock forward by `d`.
    pub fn advance(&self, d: Duration) {
        self.nanos.fetch_add(
            u64::try_from(d.as_nanos()).unwrap_or(u64::MAX),
            AtomicOrdering::SeqCst,
        );
    }

    /// Current reading.
    #[must_use]
    pub fn reading(&self) -> Duration {
        Duration::from_nanos(self.nanos.load(AtomicOrdering::SeqCst))
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Duration {
        self.reading()
    }

    fn sleep_until(&self, until: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.nanos.fetch_max(
            u64::try_from(until.as_nanos()).unwrap_or(u64::MAX),
            AtomicOrdering::SeqCst,
        );
        Box::pin(std::future::ready(()))
    }
}

/// Knobs that are not per-account policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GovernorConfig {
    /// Longest a P0 request queues for a slot before it fails fast (503).
    pub p0_queue_timeout: Duration,
    /// How long after a P0 admission P2 stays suppressed.
    pub p0_active_window: Duration,
}

impl Default for GovernorConfig {
    fn default() -> Self {
        Self {
            p0_queue_timeout: Duration::from_secs(3),
            p0_active_window: Duration::from_secs(5),
        }
    }
}

/// Length of the QPM ring window.
pub const MINUTE: Duration = Duration::from_secs(60);
/// Length of the QPH ring window.
pub const HOUR: Duration = Duration::from_secs(60 * 60);
/// Error-free period after a breaker closes before its rate ramps back up.
pub const RECOVERY_QUIET: Duration = Duration::from_secs(10 * 60);
/// Time the linear ramp takes from the halved rate back to the target.
pub const RECOVERY_RAMP: Duration = Duration::from_secs(10 * 60);
/// AIMD never slows below this share of the configured rate.
pub const FACTOR_FLOOR: f32 = 0.125;
/// How long a request waits when another one already holds the half-open probe.
const HALF_OPEN_RETRY: Duration = Duration::from_secs(1);

/// Database-ordered account policy identity, independent of token rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PolicyRevision(u64);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("account quota revision is invalid")]
pub struct PolicyRevisionError;

impl PolicyRevision {
    pub const INITIAL: Self = Self(1);
    pub fn new(value: u64) -> Result<Self, PolicyRevisionError> {
        if value == 0 || value > i64::MAX as u64 {
            return Err(PolicyRevisionError);
        }
        Ok(Self(value))
    }
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Why a request was not admitted right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Try again after this delay.
    RetryAt(Duration),
    /// The breaker for `domain` is open; `retry_after` is informational.
    CircuitOpen {
        /// Which breaker.
        domain: Domain,
        /// Time until the half-open probe may run.
        retry_after: Duration,
    },
}

/// Terminal outcome of [`QuotaGovernor::acquire`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AcquireError {
    /// The breaker is open — fail fast (the proxy answers 503 for P0).
    #[error("{domain:?} breaker open (retry after {retry_after:?})")]
    CircuitOpen {
        /// Which breaker.
        domain: Domain,
        /// Time until the half-open probe may run.
        retry_after: Duration,
    },
    /// No local capacity within the admission budget.
    #[error("cloud queue unavailable")]
    RateLimited,
}

#[derive(Debug, thiserror::Error)]
#[error("account quota snapshot storage unavailable")]
pub struct SnapshotError;

/// Where [`QuotaGovernor::flush`] writes snapshots (PostgreSQL in
/// production; a recorder in tests). Implemented outside this crate so the
/// governor itself never touches the database.
#[async_trait::async_trait]
pub trait SnapshotSink: Send + Sync {
    /// Persist the snapshot for one account; `Err` is logged and retried on
    /// the next flush (the account stays dirty).
    async fn persist(&self, account: AccountId, snapshot: Value) -> Result<(), SnapshotError>;
}

/// One fixed deadline from a local incident. Only the governor can create it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CooldownWrite {
    account: AccountId,
    domain: Domain,
    incident: Uuid,
    until: OffsetDateTime,
}

impl CooldownWrite {
    pub fn account(&self) -> AccountId {
        self.account
    }
    pub fn domain(&self) -> Domain {
        self.domain
    }
    pub fn until(&self) -> OffsetDateTime {
        self.until
    }
}

#[derive(Debug, thiserror::Error)]
#[error("account cooldown storage unavailable")]
pub struct CooldownError;

/// Incident writes must extend the stored deadline, never shorten it.
#[async_trait::async_trait]
pub trait CooldownSink: Send + Sync {
    async fn persist_cooldown(&self, write: &CooldownWrite) -> Result<(), CooldownError>;
}

/// Capture before starting a storage read. A local incident or probe transition
/// during that read invalidates only the affected domain's observation.
#[derive(Debug)]
pub struct CooldownObservation {
    account: AccountId,
    sync: (Uuid, bool),
    playback: (Uuid, bool),
}

#[derive(Debug, Clone)]
struct PendingCooldown {
    incident: Uuid,
    until: OffsetDateTime,
    paired_refresh: bool,
}

/// GCRA with burst 1: `tat` is when the next slot opens.
#[derive(Debug, Clone, Copy, Default)]
struct Gcra {
    tau: Duration,
    tat: Option<Duration>,
}

impl Gcra {
    /// `Some(wait)` when not ready now; nothing is consumed either way.
    fn check(&self, now: Duration) -> Option<Duration> {
        match self.tat {
            None => None,
            Some(tat) if tat <= now => None,
            Some(tat) => Some(tat - now),
        }
    }

    fn record(&mut self, now: Duration) {
        let base = self.tat.map_or(now, |t| t.max(now));
        self.tat = Some(base + self.tau);
    }
}

fn tau_for(qps: f32) -> Duration {
    // `qps` is validated upstream to be finite and > 0; a degenerate value
    // falls back to one request per second.
    Duration::from_secs_f32(1.0 / qps.max(f32::MIN_POSITIVE))
}

/// Ring of admission timestamps inside one window.
#[derive(Debug, Default)]
struct Ring {
    stamps: VecDeque<Duration>,
}

impl Ring {
    fn prune(&mut self, now: Duration, window: Duration) {
        while let Some(&t) = self.stamps.front() {
            if now.saturating_sub(t) >= window {
                self.stamps.pop_front();
            } else {
                break;
            }
        }
    }

    /// When a policy reduction puts the window over capacity, wait for
    /// enough stamps to leave instead of waking for each one.
    fn full(&self, cap: u32) -> Option<Duration> {
        if self.stamps.len() < cap as usize {
            None
        } else {
            self.stamps
                .get(self.stamps.len().saturating_sub(cap.max(1) as usize))
                .copied()
        }
    }

    fn record(&mut self, now: Duration) {
        self.stamps.push_back(now);
    }
}

/// Breaker state (architecture.md §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    /// Traffic flows at the current AIMD rate.
    Closed,
    /// Refusing until `open_until`.
    Open,
    /// One probe is in flight.
    HalfOpen,
}

#[derive(Debug, Clone)]
struct Breaker {
    generation: Uuid,
    cooldown_seeded: bool,
    pending_cooldown: Option<PendingCooldown>,
    wall_until: Option<OffsetDateTime>,
    state: BreakerState,
    open_until: Option<Duration>,
    /// Rate multiplier after the last decrease.
    factor: f32,
    /// When the breaker last closed after an incident.
    recovery_started: Option<Duration>,
    probe_inflight: bool,
}

impl Default for Breaker {
    fn default() -> Self {
        Self {
            generation: Uuid::now_v7(),
            cooldown_seeded: false,
            pending_cooldown: None,
            wall_until: None,
            state: BreakerState::Closed,
            open_until: None,
            factor: 1.0,
            recovery_started: None,
            probe_inflight: false,
        }
    }
}

impl Breaker {
    /// Current rate multiplier: the halved baseline, ramping linearly back
    /// to 1.0 once `RECOVERY_QUIET` has passed without an error.
    fn effective_factor(&self, now: Duration) -> f32 {
        let Some(start) = self.recovery_started else {
            return self.factor;
        };
        let since = now.saturating_sub(start);
        if since <= RECOVERY_QUIET {
            return self.factor;
        }
        let progress =
            ((since - RECOVERY_QUIET).as_secs_f32() / RECOVERY_RAMP.as_secs_f32()).min(1.0);
        self.factor + (1.0 - self.factor) * progress
    }

    /// Admit one request, or say how long to wait. A closed breaker admits
    /// everything; an open one admits exactly one probe once its cooldown
    /// has elapsed.
    fn check(&self, now: Duration) -> Result<(), Duration> {
        match self.state {
            BreakerState::Closed => Ok(()),
            BreakerState::Open => match self.open_until {
                Some(until) if now < until => Err(until - now),
                _ => Ok(()),
            },
            BreakerState::HalfOpen if self.probe_inflight => Err(HALF_OPEN_RETRY),
            BreakerState::HalfOpen => Ok(()),
        }
    }

    fn on_success(&mut self, now: Duration) {
        if self.state != BreakerState::Closed {
            self.generation = Uuid::now_v7();
            self.state = BreakerState::Closed;
            self.open_until = None;
            self.wall_until = None;
            self.recovery_started = Some(now);
        }
        self.probe_inflight = false;
        if self.effective_factor(now) >= 1.0 {
            self.factor = 1.0;
            self.recovery_started = None;
        }
    }

    fn on_failure(&mut self, now: Duration, cooldown: Duration) {
        self.generation = Uuid::now_v7();
        self.factor = (self.effective_factor(now) / 2.0).max(FACTOR_FLOOR);
        self.state = BreakerState::Open;
        self.open_until = Some(self.open_until.unwrap_or(now).max(now + cooldown));
        self.recovery_started = None;
        self.probe_inflight = false;
        self.record_cooldown(now);
    }

    /// Pause without treating an authorization cooldown as a quota incident.
    fn pause_for(&mut self, now: Duration, cooldown: Duration) {
        self.generation = Uuid::now_v7();
        let requested = now + cooldown;
        self.open_until = Some(self.open_until.unwrap_or(now).max(requested));
        self.state = BreakerState::Open;
        self.recovery_started = None;
        self.probe_inflight = false;
        self.record_cooldown(now);
    }

    fn record_cooldown(&mut self, now: Duration) {
        let remaining = self.open_until.unwrap_or(now).saturating_sub(now);
        let delay = time::Duration::try_from(remaining).unwrap_or(time::Duration::MAX);
        let requested = OffsetDateTime::now_utc().saturating_add(delay);
        let until = self.wall_until.map_or(requested, |u| u.max(requested));
        self.wall_until = Some(until);
        self.cooldown_seeded = true;
        self.pending_cooldown = Some(PendingCooldown {
            incident: self.generation,
            until,
            paired_refresh: false,
        });
    }

    fn json(&self, now: Duration) -> Value {
        json!({
            "state": match self.state {
                BreakerState::Closed => "closed",
                BreakerState::Open => "open",
                BreakerState::HalfOpen => "half_open"},
            "open_for_secs": self
                .open_until
                .map(|u| u.saturating_sub(now).as_secs_f64()),
            "factor": self.factor,
            "effective_factor": self.effective_factor(now),
            "recovery_secs": self
                .recovery_started
                .map(|s| now.saturating_sub(s).as_secs_f64())})
    }
}

#[derive(Debug)]
struct Acct {
    quota_revision: Option<PolicyRevision>,
    limits: RateLimits,
    list: Gcra,
    downurl: Gcra,
    minute: Ring,
    hour: Ring,
    last_p0: Option<Duration>,
    sync: Breaker,
    playback: Breaker,
    snapshot_restored: bool,
    dirty: bool,
}

impl Acct {
    fn new(limits: RateLimits) -> Self {
        Self {
            quota_revision: None,
            limits,
            list: Gcra {
                tau: tau_for(limits.list_qps()),
                tat: None,
            },
            downurl: Gcra {
                tau: tau_for(limits.downurl_qps()),
                tat: None,
            },
            minute: Ring::default(),
            hour: Ring::default(),
            last_p0: None,
            sync: Breaker::default(),
            playback: Breaker::default(),
            snapshot_restored: false,
            dirty: true,
        }
    }
}

/// Reserve carved out of `total` for P0.
fn reserve(total: u32, ratio: f32) -> u32 {
    ((total as f32 * ratio).ceil() as u32).min(total)
}

/// Largest effective window size after AIMD.
fn effective(total: u32, factor: f32) -> u32 {
    ((total as f32 * factor).floor() as u32).max(1)
}

/// The three-channel quota governor.
pub struct QuotaGovernor {
    clock: Arc<dyn Clock>,
    cfg: GovernorConfig,
    accounts: Mutex<HashMap<AccountId, Acct>>,
    traffic: std::sync::OnceLock<Arc<crate::traffic::Traffic>>,
}

/// Ownership of one charged attempt. Dropping a cancelled or inconclusive
/// attempt releases only its probe; consumed quota is never refunded.
#[must_use = "retain the admission until the attempt finishes or is cancelled"]
pub struct Admission {
    wire: Option<crate::traffic::Permit>,
    governor: Arc<QuotaGovernor>,
    account: AccountId,
    domain: Domain,
    generation: Uuid,
}

impl Admission {
    /// Hand the already acquired capacity to the transport for this attempt.
    pub async fn send<T>(&mut self, future: impl Future<Output = T>) -> T {
        crate::traffic::reserved(self.wire.take(), future).await
    }

    /// A delayed response cannot close a newer incident or another probe.
    pub fn success(self) {
        let mut accounts = self.governor.lock();
        if let Some(a) = accounts.get_mut(&self.account) {
            let breaker = match self.domain {
                Domain::Sync => &mut a.sync,
                Domain::Playback => &mut a.playback,
            };
            if breaker.generation == self.generation {
                breaker.on_success(self.governor.clock.now());
                a.dirty = true;
            }
        }
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        if let Some(a) = self.governor.lock().get_mut(&self.account) {
            let breaker = match self.domain {
                Domain::Sync => &mut a.sync,
                Domain::Playback => &mut a.playback,
            };
            if breaker.generation == self.generation && breaker.state == BreakerState::HalfOpen {
                breaker.probe_inflight = false;
            }
        }
    }
}

fn pending_cooldowns(account: AccountId, a: &Acct) -> Vec<CooldownWrite> {
    [(Domain::Sync, &a.sync), (Domain::Playback, &a.playback)]
        .into_iter()
        .filter_map(|(domain, b)| {
            b.pending_cooldown
                .as_ref()
                .filter(|p| !p.paired_refresh)
                .map(|p| CooldownWrite {
                    account,
                    domain,
                    incident: p.incident,
                    until: p.until,
                })
        })
        .collect()
}

impl Debug for QuotaGovernor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuotaGovernor")
            .field("clock", &self.clock)
            .field("cfg", &self.cfg)
            .field(
                "accounts",
                &self
                    .accounts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .len(),
            )
            .finish()
    }
}

impl QuotaGovernor {
    /// Governor with default knobs.
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self::with_config(clock, GovernorConfig::default())
    }

    /// Governor with explicit knobs.
    #[must_use]
    pub fn with_config(clock: Arc<dyn Clock>, cfg: GovernorConfig) -> Self {
        Self {
            clock,
            cfg,
            accounts: Mutex::new(HashMap::new()),
            traffic: Default::default(),
        }
    }

    /// The knobs.
    #[must_use]
    pub fn config(&self) -> &GovernorConfig {
        &self.cfg
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<AccountId, Acct>> {
        self.accounts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Install (or replace) an account's policy. QPS changes retain the last
    /// admission; windows and breakers are kept. Takes effect on the next
    /// admission — an Admin API PATCH is live immediately, even for runs in
    /// flight. Accounts never configured fall back to the defaults.
    pub fn configure(&self, account: AccountId, limits: RateLimits) {
        self.install_policy(account, None, limits);
    }

    /// Stale and reordered policy snapshots never overwrite a newer commit.
    /// The accepted revision does not reset charged windows or breakers.
    pub fn configure_versioned(
        &self,
        account: AccountId,
        revision: PolicyRevision,
        limits: RateLimits,
    ) {
        self.install_policy(account, Some(revision), limits);
    }

    fn install_policy(
        &self,
        account: AccountId,
        revision: Option<PolicyRevision>,
        limits: RateLimits,
    ) {
        let mut accts = self.lock();
        if let Some(a) = accts.get(&account) {
            match (revision, a.quota_revision) {
                (None, Some(_)) => return,
                (Some(incoming), Some(current)) if incoming <= current => return,
                _ => {}
            }
        }
        match accts.get_mut(&account) {
            Some(a) => {
                a.quota_revision = revision;
                if a.limits == limits {
                    return;
                }
                if (a.limits.list_qps() - limits.list_qps()).abs() > f32::EPSILON {
                    a.list = Gcra {
                        tau: tau_for(limits.list_qps()),
                        tat: a
                            .list
                            .tat
                            .map(|tat| tat.saturating_sub(a.list.tau) + tau_for(limits.list_qps())),
                    };
                }
                if (a.limits.downurl_qps() - limits.downurl_qps()).abs() > f32::EPSILON {
                    a.downurl = Gcra {
                        tau: tau_for(limits.downurl_qps()),
                        tat: a.downurl.tat.map(|tat| {
                            tat.saturating_sub(a.downurl.tau) + tau_for(limits.downurl_qps())
                        }),
                    };
                }
                a.limits = limits;
                a.dirty = true;
            }
            None => {
                let mut a = Acct::new(limits);
                a.quota_revision = revision;
                accts.insert(account, a);
            }
        }
    }

    /// The account's installed policy, if any.
    #[must_use]
    pub fn limits(&self, account: AccountId) -> Option<RateLimits> {
        self.lock().get(&account).map(|a| a.limits)
    }

    /// Seed each breaker once on first touch after restart. Reused account
    /// snapshots cannot resurrect an incident whose probe already succeeded.
    /// Later storage changes require a captured cooldown observation.
    pub fn seed_cooldowns(
        &self,
        account: AccountId,
        sync_until: Option<OffsetDateTime>,
        playback_until: Option<OffsetDateTime>,
    ) {
        let now_wall = OffsetDateTime::now_utc();
        let remaining = |until: Option<OffsetDateTime>| -> Option<Duration> {
            until.and_then(|u| (u - now_wall).try_into().ok())
        };
        let mut accts = self.lock();
        let now = self.clock.now();
        let a = accts
            .entry(account)
            .or_insert_with(|| Acct::new(RateLimits::default()));
        for (b, until) in [(&mut a.sync, sync_until), (&mut a.playback, playback_until)] {
            if b.cooldown_seeded {
                continue;
            }
            b.cooldown_seeded = true;
            if let Some(d) = remaining(until)
                && d > Duration::ZERO
                && b.state == BreakerState::Closed
            {
                b.state = BreakerState::Open;
                b.generation = Uuid::now_v7();
                b.open_until = Some(now + d);
                b.wall_until = until;
                a.dirty = true;
            }
        }
    }

    /// Begin before the storage query, including when no quota row exists yet.
    pub fn observe_cooldowns(&self, account: AccountId) -> CooldownObservation {
        let mut accts = self.lock();
        let a = accts
            .entry(account)
            .or_insert_with(|| Acct::new(RateLimits::default()));
        CooldownObservation {
            account,
            sync: (a.sync.generation, a.sync.pending_cooldown.is_none()),
            playback: (a.playback.generation, a.playback.pending_cooldown.is_none()),
        }
    }

    /// Apply a storage observation only while its domain is unchanged and no
    /// local deadline was pending at read start or remains unconfirmed now.
    /// Explicit clearing releases an acknowledged open breaker to half-open;
    /// it never interrupts a probe or treats an uncertain write as persisted.
    pub fn align_cooldowns(
        &self,
        observation: CooldownObservation,
        sync_until: Option<OffsetDateTime>,
        playback_until: Option<OffsetDateTime>,
    ) {
        let now_wall = OffsetDateTime::now_utc();
        let remaining = |until: Option<OffsetDateTime>| -> Option<Duration> {
            until.and_then(|u| (u - now_wall).try_into().ok())
        };
        let mut accts = self.lock();
        let now = self.clock.now();
        let Some(a) = accts.get_mut(&observation.account) else {
            return;
        };
        for (b, until, (generation, eligible)) in [
            (&mut a.sync, sync_until, observation.sync),
            (&mut a.playback, playback_until, observation.playback),
        ] {
            if !eligible || b.generation != generation || b.pending_cooldown.is_some() {
                continue;
            }
            b.cooldown_seeded = true;
            match remaining(until) {
                Some(d) if d > Duration::ZERO && b.state != BreakerState::HalfOpen => {
                    if b.state != BreakerState::Open || b.wall_until != until {
                        b.state = BreakerState::Open;
                        b.generation = Uuid::now_v7();
                        b.open_until = Some(now + d);
                        b.wall_until = until;
                        a.dirty = true;
                    }
                }
                _ if b.state == BreakerState::Open => {
                    b.state = BreakerState::HalfOpen;
                    b.generation = Uuid::now_v7();
                    b.open_until = None;
                    b.wall_until = None;
                    b.probe_inflight = false;
                    a.dirty = true;
                }
                _ => {}
            }
        }
    }

    /// Fixed incident deadlines, retained across failed or cancelled writes.
    pub fn pending_cooldowns(&self, account: AccountId) -> Vec<CooldownWrite> {
        let accts = self.lock();
        accts
            .get(&account)
            .map_or_else(Vec::new, |a| pending_cooldowns(account, a))
    }

    /// Call only after the storage write succeeds. A delayed acknowledgement
    /// cannot consume a newer incident, including one for the same deadline.
    pub fn acknowledge_cooldown(&self, write: &CooldownWrite) {
        if let Some(a) = self.lock().get_mut(&write.account) {
            let b = match write.domain {
                Domain::Sync => &mut a.sync,
                Domain::Playback => &mut a.playback,
            };
            if b.pending_cooldown
                .as_ref()
                .is_some_and(|p| p.incident == write.incident)
            {
                b.pending_cooldown = None;
            }
        }
    }

    /// Background and shutdown retry path. No network or database await holds
    /// the governor lock; uncertainty keeps the original write for the next pass.
    pub async fn flush_cooldowns(&self, sink: &dyn CooldownSink) -> usize {
        let pending: Vec<_> = self
            .lock()
            .iter()
            .flat_map(|(id, a)| pending_cooldowns(*id, a))
            .collect();
        let mut written = 0;
        for write in pending {
            match sink.persist_cooldown(&write).await {
                Ok(()) => {
                    self.acknowledge_cooldown(&write);
                    written += 1;
                }
                Err(error) => tracing::warn!(%error, "persisting account cooldown failed"),
            }
        }
        written
    }

    /// Restore AIMD rates from a previously persisted snapshot
    /// ([`QuotaGovernor::snapshot`]) — typically after a restart. Open/closed
    /// state comes from the cooldown columns ([`Self::align_cooldowns`]),
    /// never from a snapshot that may be seconds stale; ring windows start
    /// empty, which the cooldown columns more than make up for.
    pub fn restore(&self, account: AccountId, snapshot: &Value) {
        let factor =
            |d: &str| -> Option<f64> { snapshot.get("breakers")?.get(d)?.get("factor")?.as_f64() };
        let mut accts = self.lock();
        let now = self.clock.now();
        let a = accts
            .entry(account)
            .or_insert_with(|| Acct::new(RateLimits::default()));
        if a.snapshot_restored {
            return;
        }
        a.snapshot_restored = true;
        for (domain, b) in [
            (Domain::Sync, &mut a.sync),
            (Domain::Playback, &mut a.playback),
        ] {
            let key = match domain {
                Domain::Sync => "sync",
                Domain::Playback => "playback",
            };
            if let Some(f) = factor(key)
                && b.state == BreakerState::Closed
                && b.recovery_started.is_none()
            {
                b.factor = (f as f32).clamp(FACTOR_FLOOR, 1.0);
                if b.factor < 1.0 {
                    b.recovery_started = Some(now);
                    a.dirty = true;
                }
            }
        }
    }

    /// Non-blocking admission check. On `Ok` the request is recorded (GCRA
    /// slot, window stamps, P0 marker); on `Err` nothing is consumed.
    pub fn try_acquire(
        &self,
        account: AccountId,
        api: Channel,
        class: QuotaClass,
    ) -> Result<(), Refusal> {
        self.admit(account, api, class, true).map(|_| ())
    }

    /// Check background eligibility without consuming a download-link token or
    /// claiming the half-open probe. The resolver charges the actual HTTP call.
    pub fn check_background(&self, account: AccountId) -> Result<(), Refusal> {
        self.admit(account, Channel::Downurl, QuotaClass::Background, false)
            .map(|_| ())
    }

    fn admit(
        &self,
        account: AccountId,
        api: Channel,
        class: QuotaClass,
        record: bool,
    ) -> Result<Uuid, Refusal> {
        let mut accts = self.lock();
        let a = accts
            .entry(account)
            .or_insert_with(|| Acct::new(RateLimits::default()));
        let now = self.clock.now();
        let domain = domain_of(class);
        let breaker = match domain {
            Domain::Sync => &mut a.sync,
            Domain::Playback => &mut a.playback,
        };
        if let Err(wait) = breaker.check(now) {
            return Err(match breaker.state {
                BreakerState::Open => Refusal::CircuitOpen {
                    domain,
                    retry_after: wait,
                },
                _ => Refusal::RetryAt(wait),
            });
        }
        a.minute.prune(now, MINUTE);
        a.hour.prune(now, HOUR);
        let factor = breaker.effective_factor(now);
        let ratio = a.limits.p0_reserve_ratio();
        let mut wait: Option<Duration> = None;
        let mut record_wait = |w: Duration| {
            wait = Some(wait.map_or(w, |m: Duration| m.max(w)));
        };
        // QPS bucket for the API channel.
        let gcra = match api {
            Channel::List => &a.list,
            Channel::Downurl => &a.downurl,
        };
        if let Some(w) = gcra.check(now) {
            record_wait(w);
        }
        // QPM / QPH ring windows count download-link requests only.
        if api == Channel::Downurl {
            let cap = match class {
                QuotaClass::Playback => effective(a.limits.qpm(), factor),
                QuotaClass::Incremental | QuotaClass::Background => {
                    effective(a.limits.qpm(), factor)
                        - reserve(effective(a.limits.qpm(), factor), ratio)
                }
            };
            if let Some(oldest) = a.minute.full(cap) {
                record_wait(oldest + MINUTE - now);
            }
            let qph = effective(a.limits.qph(), factor);
            let cap_h = match class {
                QuotaClass::Playback => qph,
                QuotaClass::Incremental | QuotaClass::Background => qph - reserve(qph, ratio),
            };
            if let Some(oldest) = a.hour.full(cap_h) {
                record_wait(oldest + HOUR - now);
            }
        }
        // P2 yields while P0 is active and while the hour is busy.
        if class == QuotaClass::Background {
            if let Some(t) = a.last_p0
                && now.saturating_sub(t) < self.cfg.p0_active_window
            {
                vane_core::metrics::quota(class.as_str(), "yield_to_playback");
                record_wait(self.cfg.p0_active_window - (now - t));
            }
            let qph = effective(a.limits.qph(), factor);
            let p2_cap = ((qph as f32) * a.limits.p2_max_hour_utilization()).floor() as u32;
            if let Some(oldest) = a.hour.full(p2_cap) {
                vane_core::metrics::quota(class.as_str(), "hour_utilization_limit");
                record_wait(oldest + HOUR - now);
            }
        }
        if let Some(w) = wait {
            return Err(Refusal::RetryAt(w));
        }
        if !record {
            return Ok(breaker.generation);
        }
        // Reserve a half-open probe only after every admission gate has passed.
        if breaker.state != BreakerState::Closed {
            breaker.state = BreakerState::HalfOpen;
            breaker.generation = Uuid::now_v7();
            breaker.probe_inflight = true;
        }
        // Admitted: record.
        match api {
            Channel::List => &mut a.list,
            Channel::Downurl => &mut a.downurl,
        }
        .record(now);
        if api == Channel::Downurl {
            a.minute.record(now);
            a.hour.record(now);
        }
        if class == QuotaClass::Playback {
            a.last_p0 = Some(now);
        }
        a.dirty = true;
        vane_core::metrics::quota(class.as_str(), "allowed");
        Ok(breaker.generation)
    }

    /// Install the same process capacity as the HTTP transports at startup.
    pub fn set_traffic(&self, traffic: Arc<crate::traffic::Traffic>) {
        let _ = self.traffic.set(traffic);
    }

    /// Wait without charging. A wait invalidates earlier checks. Never hold a
    /// wire slot while loading credentials (a refresh may need that same lane).
    pub async fn acquire_checked<T, E, F, Fut>(
        self: &Arc<Self>,
        account: AccountId,
        api: Channel,
        class: QuotaClass,
        budget: Option<Duration>,
        check: F,
        denied: impl Fn(AcquireError) -> E,
    ) -> Result<(Admission, T), E>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        let budget = if class == QuotaClass::Playback {
            Some(
                budget
                    .unwrap_or(self.cfg.p0_queue_timeout)
                    .min(self.cfg.p0_queue_timeout),
            )
        } else {
            budget
        };
        let deadline = budget.map(|b| self.clock.now() + b);
        let priority = usize::from(class == QuotaClass::Playback);
        let mut wire_left = Duration::from_secs(30);
        loop {
            self.wait_for_slot(account, api, class, deadline, false)
                .await
                .map_err(&denied)?;
            let value = check().await?;
            let wire = if let Some(traffic) = self.traffic.get() {
                match traffic
                    .try_now(priority)
                    .map_err(|_| denied(AcquireError::RateLimited))?
                {
                    Some(permit) => Some(permit),
                    None => {
                        let left = deadline.map_or(wire_left, |d| {
                            wire_left.min(d.saturating_sub(self.clock.now()))
                        });
                        let now = tokio::time::Instant::now();
                        let slot = tokio::time::timeout(
                            left,
                            crate::traffic::scope(class, traffic.acquire()),
                        )
                        .await;
                        wire_left = wire_left.saturating_sub(now.elapsed());
                        crate::traffic::record_wait(now.elapsed());
                        // Revalidate after queuing, including credential rotation.
                        if !matches!(slot, Ok(Ok(_))) {
                            return Err(denied(AcquireError::RateLimited));
                        }
                        continue;
                    }
                }
            } else {
                None
            };
            if deadline.is_some_and(|d| self.clock.now() >= d) {
                return Err(denied(AcquireError::RateLimited));
            }
            match self.admit(account, api, class, true) {
                Ok(generation) => {
                    return Ok((
                        Admission {
                            governor: self.clone(),
                            account,
                            domain: domain_of(class),
                            generation,
                            wire,
                        },
                        value,
                    ));
                }
                Err(Refusal::RetryAt(_)) => continue,
                Err(Refusal::CircuitOpen {
                    domain,
                    retry_after,
                }) => {
                    return Err(denied(AcquireError::CircuitOpen {
                        domain,
                        retry_after,
                    }));
                }
            }
        }
    }

    /// Acquire a slot, waiting as the class allows: P0 queues for at most
    /// `p0_queue_timeout` (then [`AcquireError::RateLimited`]); P1 / P2 wait
    /// until admitted. An open breaker fails fast for every class.
    pub async fn acquire(
        &self,
        account: AccountId,
        api: Channel,
        class: QuotaClass,
    ) -> Result<(), AcquireError> {
        self.acquire_generation(account, api, class)
            .await
            .map(|_| ())
    }

    /// Charge an attempt with scoped probe ownership. Production callers
    /// retain this guard until the actual response or cancellation.
    pub async fn acquire_owned(
        self: &Arc<Self>,
        account: AccountId,
        api: Channel,
        class: QuotaClass,
    ) -> Result<Admission, AcquireError> {
        let generation = self.acquire_generation(account, api, class).await?;
        Ok(Admission {
            wire: None,
            governor: Arc::clone(self),
            account,
            domain: domain_of(class),
            generation,
        })
    }

    async fn acquire_generation(
        &self,
        account: AccountId,
        api: Channel,
        class: QuotaClass,
    ) -> Result<Uuid, AcquireError> {
        let deadline =
            (class == QuotaClass::Playback).then(|| self.clock.now() + self.cfg.p0_queue_timeout);
        self.wait_for_slot(account, api, class, deadline, true)
            .await
    }

    async fn wait_for_slot(
        &self,
        account: AccountId,
        api: Channel,
        class: QuotaClass,
        deadline: Option<Duration>,
        record: bool,
    ) -> Result<Uuid, AcquireError> {
        loop {
            match self.admit(account, api, class, record) {
                Ok(generation) => return Ok(generation),
                Err(Refusal::CircuitOpen {
                    domain,
                    retry_after,
                }) => {
                    vane_core::metrics::quota(class.as_str(), "circuit_open");
                    return Err(AcquireError::CircuitOpen {
                        domain,
                        retry_after,
                    });
                }
                Err(Refusal::RetryAt(d)) => {
                    vane_core::metrics::quota(class.as_str(), "waiting");
                    let now = self.clock.now();
                    if deadline.is_some_and(|dl| now + d > dl) {
                        vane_core::metrics::quota(class.as_str(), "timeout");
                        return Err(AcquireError::RateLimited);
                    }
                    let start = tokio::time::Instant::now();
                    self.clock.sleep_until(now + d).await;
                    crate::traffic::record_wait(start.elapsed());
                }
            }
        }
    }

    /// Report a successful upstream call: closes a half-open breaker and
    /// starts (or continues) AIMD recovery.
    pub fn on_success(&self, account: AccountId, domain: Domain) {
        let mut accts = self.lock();
        let now = self.clock.now();
        let a = accts
            .entry(account)
            .or_insert_with(|| Acct::new(RateLimits::default()));
        let before = match domain {
            Domain::Sync => (a.sync.state, a.sync.factor),
            Domain::Playback => (a.playback.state, a.playback.factor),
        };
        match domain {
            Domain::Sync => a.sync.on_success(now),
            Domain::Playback => a.playback.on_success(now),
        }
        let after = match domain {
            Domain::Sync => (a.sync.state, a.sync.factor),
            Domain::Playback => (a.playback.state, a.playback.factor),
        };
        if before != after {
            a.dirty = true;
        }
    }

    /// Report an upstream `429`. A playback `429` opens `Playback` **and**
    /// trips `Sync` (§5.2: playback throttling pauses background sync); a
    /// sync `429` touches `Sync` only — a scan being throttled never takes
    /// playback down with it. Cooldowns come from the account's policy
    /// (`sync_cooldown_secs` / `playback_cooldown_secs`).
    pub fn on_rate_limited(&self, account: AccountId, domain: Domain) {
        let mut accts = self.lock();
        let now = self.clock.now();
        let a = accts
            .entry(account)
            .or_insert_with(|| Acct::new(RateLimits::default()));
        let sync_cooldown = Duration::from_secs(a.limits.sync_cooldown_secs());
        let playback_cooldown = Duration::from_secs(a.limits.playback_cooldown_secs());
        match domain {
            Domain::Sync => a.sync.on_failure(now, sync_cooldown),
            Domain::Playback => {
                a.playback.on_failure(now, playback_cooldown);
                a.sync.on_failure(now, sync_cooldown);
            }
        }
        a.dirty = true;
    }

    /// Pause the sync breaker for the account's configured sync cooldown
    /// without counting a 429 or reducing the AIMD rate factor. Returns the
    /// remaining monotonic duration that callers should persist as the same
    /// wall-clock deadline.
    pub fn pause_sync(&self, account: AccountId) -> Duration {
        let mut accts = self.lock();
        let now = self.clock.now();
        let a = accts
            .entry(account)
            .or_insert_with(|| Acct::new(RateLimits::default()));
        let cooldown = Duration::from_secs(a.limits.sync_cooldown_secs());
        a.sync.pause_for(now, cooldown);
        a.dirty = true;
        a.sync
            .open_until
            .map_or(Duration::ZERO, |until| until.saturating_sub(now))
    }

    /// Install the fixed deadline of a known authorization incident. Repeated
    /// observations, including after restart, neither renew it nor replace an
    /// unconfirmed incident. A real 429 still creates its own generation.
    pub fn pause_sync_until(&self, account: AccountId, until: OffsetDateTime) {
        let _ = self.pause_sync_until_inner(account, until, false);
    }

    /// Keep observation protection while the Token service owns the paired
    /// refresh/sync write. Generic sync-only sinks must never commit half of it.
    pub(crate) fn hold_refresh_sync_until(
        &self,
        account: AccountId,
        until: OffsetDateTime,
    ) -> Option<CooldownWrite> {
        self.pause_sync_until_inner(account, until, true)
    }

    fn pause_sync_until_inner(
        &self,
        account: AccountId,
        until: OffsetDateTime,
        paired_refresh: bool,
    ) -> Option<CooldownWrite> {
        let now_wall = OffsetDateTime::now_utc();
        let Ok(remaining) = Duration::try_from(until - now_wall) else {
            return None;
        };
        if remaining.is_zero() {
            return None;
        }
        let mut accts = self.lock();
        let now = self.clock.now();
        let a = accts
            .entry(account)
            .or_insert_with(|| Acct::new(RateLimits::default()));
        if a.sync.wall_until.is_some_and(|current| current >= until) {
            return None;
        }
        let b = &mut a.sync;
        b.generation = Uuid::now_v7();
        b.open_until = Some(b.open_until.unwrap_or(now).max(now + remaining));
        b.wall_until = Some(until);
        b.state = BreakerState::Open;
        b.recovery_started = None;
        b.probe_inflight = false;
        b.cooldown_seeded = true;
        b.pending_cooldown = Some(PendingCooldown {
            incident: b.generation,
            until,
            paired_refresh,
        });
        let write = CooldownWrite {
            account,
            domain: Domain::Sync,
            incident: b.generation,
            until,
        };
        a.dirty = true;
        Some(write)
    }

    /// Breaker state of one domain.
    pub fn breaker_state(&self, account: AccountId, domain: Domain) -> BreakerState {
        let accts = self.lock();
        let Some(a) = accts.get(&account) else {
            return BreakerState::Closed;
        };
        match domain {
            Domain::Sync => a.sync.state,
            Domain::Playback => a.playback.state,
        }
    }

    /// Time until the breaker's half-open probe may run, `None` when it is
    /// not open. Callers persist the same deadline so database cooldowns and
    /// the in-memory breaker agree.
    #[must_use]
    pub fn retry_after(&self, account: AccountId, domain: Domain) -> Option<Duration> {
        let accts = self.lock();
        let now = self.clock.now();
        accts.get(&account).and_then(|a| {
            let b = match domain {
                Domain::Sync => &a.sync,
                Domain::Playback => &a.playback,
            };
            (b.state == BreakerState::Open).then(|| {
                b.open_until
                    .map_or(Duration::ZERO, |u| u.saturating_sub(now))
            })
        })
    }

    /// Current AIMD rate multiplier of one domain.
    #[must_use]
    pub fn factor(&self, account: AccountId, domain: Domain) -> f32 {
        let accts = self.lock();
        let now = self.clock.now();
        accts.get(&account).map_or(1.0, |a| match domain {
            Domain::Sync => a.sync.effective_factor(now),
            Domain::Playback => a.playback.effective_factor(now),
        })
    }

    /// `(minute, hour)` window occupancy.
    #[must_use]
    pub fn window_counts(&self, account: AccountId) -> (usize, usize) {
        let accts = self.lock();
        accts
            .get(&account)
            .map(|a| (a.minute.stamps.len(), a.hour.stamps.len()))
            .unwrap_or((0, 0))
    }

    /// JSONB snapshot for `account_quota_states.window_snapshot`.
    #[must_use]
    pub fn snapshot(&self, account: AccountId) -> Option<Value> {
        let accts = self.lock();
        accts
            .get(&account)
            .map(|a| snapshot_json(a, self.clock.now()))
    }

    /// Persist every dirty account through `sink`; returns how many were
    /// written. Snapshots are taken under the lock, written outside it, and a
    /// failed write leaves the account dirty for the next pass.
    pub async fn flush(&self, sink: &dyn SnapshotSink) -> usize {
        let pending: Vec<(AccountId, Value)> = {
            let mut accts = self.lock();
            accts
                .iter_mut()
                .filter_map(|(id, a)| {
                    std::mem::take(&mut a.dirty).then(|| (*id, snapshot_json(a, self.clock.now())))
                })
                .collect()
        };
        let mut written = 0;
        for (id, snap) in pending {
            match sink.persist(id, snap).await {
                Ok(()) => written += 1,
                Err(e) => {
                    tracing::warn!(account = %id, error = %e, "quota snapshot not persisted; retried next pass");
                    if let Some(a) = self.lock().get_mut(&id) {
                        a.dirty = true;
                    }
                }
            }
        }
        written
    }

    /// Whether the account has unwritten state.
    #[must_use]
    pub fn dirty(&self, account: AccountId) -> bool {
        self.lock().get(&account).is_some_and(|a| a.dirty)
    }
}

/// Which breaker a request of `class` consults.
#[must_use]
pub fn domain_of(class: QuotaClass) -> Domain {
    match class {
        QuotaClass::Playback => Domain::Playback,
        QuotaClass::Incremental | QuotaClass::Background => Domain::Sync,
    }
}

/// The persisted shape of one account's governor state.
fn snapshot_json(a: &Acct, now: Duration) -> Value {
    json!({
        "version": 1,
        "limits": a.limits.to_json().ok(),
        "windows": {"minute": a.minute.stamps.iter().rev().take_while(|t| now.saturating_sub(**t) < MINUTE).count(), "hour": a.hour.stamps.iter().rev().take_while(|t| now.saturating_sub(**t) < HOUR).count()},
        "last_p0_at_secs": a.last_p0.map(|t| t.as_secs_f64()),
        "breakers": {
            "sync": a.sync.json(now),
            "playback": a.playback.json(now)}})
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::account::QuotaParams;

    #[tokio::test(start_paused = true)]
    async fn wire_wait_rechecks_without_spending_or_double_acquiring() {
        use crate::traffic::{Gate, Lane, Traffic};
        use vane_core::resources::{ResourceParams, ResourcePolicy};
        let traffic = Traffic::new(
            ResourcePolicy::try_from(ResourceParams {
                cloud_background_in_flight: 1,
                ..Default::default()
            })
            .unwrap(),
        );
        let governor = Arc::new(QuotaGovernor::new(ManualClock::shared()));
        governor.set_traffic(traffic.clone());
        let gate = Gate::default();
        gate.install(traffic.clone());
        let account = acct();
        let busy = traffic.acquire().await.unwrap();
        let checks = AtomicU64::new(0);
        let ready = governor.acquire_checked(
            account,
            Channel::List,
            QuotaClass::Incremental,
            None,
            || async { Ok(checks.fetch_add(1, AtomicOrdering::SeqCst)) },
            |e| e,
        );
        tokio::pin!(ready);
        tokio::select! {
            biased;
            _ = &mut ready => panic!("capacity was occupied"),
            _ = tokio::task::yield_now() => {}
        }
        assert_eq!(traffic.snapshot().background_waiting, 1);
        assert!(
            governor
                .admit(account, Channel::List, QuotaClass::Incremental, false)
                .is_ok()
        );
        drop(busy);
        let (mut permit, version) = ready.await.unwrap();
        assert_eq!(version, 1);
        assert_eq!(traffic.snapshot().background_active, 1);
        drop(permit.send(gate.acquire(Lane::Read)).await.unwrap());
        permit.success();
        assert_eq!(traffic.snapshot().background_active, 0);
        assert!(
            governor
                .try_acquire(account, Channel::List, QuotaClass::Incremental)
                .is_err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn local_refusals_do_not_consume_quota_or_wait_for_impossible_slots() {
        use crate::traffic::Traffic;
        let traffic = Traffic::new(Default::default());
        let clock = ManualClock::shared();
        let governor = Arc::new(QuotaGovernor::new(clock.clone()));
        let account = acct();
        governor.set_traffic(traffic.clone());
        let class = QuotaClass::Incremental;
        let budget = Some(Duration::from_millis(10));
        let refused = governor
            .acquire_checked(
                account,
                Channel::List,
                class,
                budget,
                || async { Err::<(), _>("disabled") },
                |_| "quota",
            )
            .await;
        assert!(matches!(refused, Err("disabled")));
        governor.try_acquire(account, Channel::List, class).unwrap();
        let limited = governor
            .acquire_checked(
                account,
                Channel::List,
                class,
                budget,
                || async { Ok(()) },
                |e| e,
            )
            .await;
        assert!(matches!(limited, Err(AcquireError::RateLimited)));
        assert_eq!(clock.reading(), Duration::ZERO);
        traffic.close();
        let refused = governor
            .acquire_checked(
                account,
                Channel::Downurl,
                class,
                budget,
                || async { Ok(()) },
                |e| e,
            )
            .await;
        assert!(refused.is_err());
        governor
            .try_acquire(account, Channel::Downurl, class)
            .unwrap();
    }

    #[test]
    fn live_rate_changes_do_not_mint_an_immediate_admission() {
        let clock = Arc::new(ManualClock::new());
        let g = gov(&clock);
        let account = acct();
        g.configure(account, RateLimits::default());
        assert!(
            g.try_acquire(account, Channel::List, QuotaClass::Incremental)
                .is_ok()
        );
        g.configure(
            account,
            RateLimits::from_params(QuotaParams {
                list_qps: 0.5,
                ..QuotaParams::DEFAULT
            })
            .unwrap(),
        );
        assert!(
            g.try_acquire(account, Channel::List, QuotaClass::Incremental)
                .is_err()
        );
        clock.advance(Duration::from_secs(1));
        assert!(
            g.try_acquire(account, Channel::List, QuotaClass::Incremental)
                .is_err()
        );
        clock.advance(Duration::from_secs(1));
        assert!(
            g.try_acquire(account, Channel::List, QuotaClass::Incremental)
                .is_ok()
        );
    }

    /// QPS at the defensive maximum: one GCRA slot every 10 ms, so every
    /// request first steps the clock by one slot ([`hit`]) and the windows —
    /// not the QPS buckets — are what the tests exercise.
    const SLOT: Duration = Duration::from_millis(10);

    fn gov(clock: &Arc<ManualClock>) -> QuotaGovernor {
        QuotaGovernor::new(clock.clone())
    }

    fn acct() -> AccountId {
        AccountId::generate()
    }

    /// QPS at the maximum; windows small so they gate quickly. Reserve ratio
    /// 0.35 and P2 utilisation 0.5 are the defaults.
    fn limits(qpm: u32, qph: u32) -> RateLimits {
        RateLimits::from_params(QuotaParams {
            list_qps: RateLimits::MAX_QPS,
            downurl_qps: RateLimits::MAX_QPS,
            qpm,
            qph,
            ..QuotaParams::DEFAULT
        })
        .unwrap()
    }

    /// One-second breakers so half-open transitions need no long waits.
    fn short_cooldowns(qpm: u32, qph: u32) -> RateLimits {
        RateLimits::from_params(QuotaParams {
            list_qps: RateLimits::MAX_QPS,
            downurl_qps: RateLimits::MAX_QPS,
            qpm,
            qph,
            sync_cooldown_secs: 1,
            playback_cooldown_secs: 1,
            ..QuotaParams::DEFAULT
        })
        .unwrap()
    }

    /// Advance by one QPS slot, then try.
    fn hit(
        g: &QuotaGovernor,
        clock: &ManualClock,
        a: AccountId,
        api: Channel,
        class: QuotaClass,
    ) -> Result<(), Refusal> {
        clock.advance(SLOT);
        g.try_acquire(a, api, class)
    }

    fn ok(g: &QuotaGovernor, clock: &ManualClock, a: AccountId, api: Channel, class: QuotaClass) {
        assert_eq!(hit(g, clock, a, api, class), Ok(()));
    }

    fn retry(r: Result<(), Refusal>) -> Duration {
        match r.unwrap_err() {
            Refusal::RetryAt(d) => d,
            other => panic!("expected a retry, got {other:?}"),
        }
    }

    /// Wall-clock → monotonic conversion costs a fraction of a millisecond.
    fn near(actual: Option<Duration>, expected: Duration) {
        let d = actual.expect("open");
        assert!(
            d.saturating_sub(expected) < Duration::from_millis(50)
                && expected.saturating_sub(d) < Duration::from_millis(50),
            "{d:?} is not ≈ {expected:?}"
        );
    }

    /// The oldest stamp is inside its last second before leaving `window`.
    fn ages_out(d: Duration, window: Duration) {
        assert!(d <= window, "{d:?} > {window:?}");
        assert!(
            window - d < Duration::from_secs(1),
            "{d:?} is not the oldest stamp leaving a {window:?} window"
        );
    }

    #[test]
    fn p0_keeps_a_hard_reserve_and_p1_p2_stop_at_the_watermark() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure(a, limits(10, 1_000));
        // ⌈10 × 0.35⌉ = 4 reserved → P1 may use 6 of the 10-per-minute window.
        for _ in 0..6 {
            ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        }
        ages_out(
            retry(hit(
                &g,
                &clock,
                a,
                Channel::Downurl,
                QuotaClass::Incremental,
            )),
            MINUTE,
        );
        // P2 shares the same non-reserved cap.
        ages_out(
            retry(hit(&g, &clock, a, Channel::Downurl, QuotaClass::Background)),
            MINUTE,
        );
        // P0 is never stopped by the watermark: the whole window is its own.
        for _ in 0..4 {
            ok(&g, &clock, a, Channel::Downurl, QuotaClass::Playback);
        }
        ages_out(
            retry(hit(&g, &clock, a, Channel::Downurl, QuotaClass::Playback)),
            MINUTE,
        );
        assert_eq!(g.window_counts(a), (10, 10));
        clock.advance(MINUTE + SLOT);
        ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
    }

    #[test]
    fn p0_fails_fast_when_the_wait_exceeds_its_queue_and_waits_otherwise() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        g.configure(a, limits(2, 1_000));
        // Window of 2: P1 takes the non-reserved slot, P0 the second one.
        ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        ok(&g, &clock, a, Channel::Downurl, QuotaClass::Playback);
        // Full with fresh stamps: the next slot is ~a minute away, far beyond
        // the 3 s queue → fail fast (the proxy answers 503) without waiting.
        clock.advance(SLOT);
        let before = clock.reading();
        let err = rt
            .block_on(g.acquire(a, Channel::Downurl, QuotaClass::Playback))
            .unwrap_err();
        assert_eq!(err, AcquireError::RateLimited);
        assert_eq!(clock.reading(), before, "no pointless queueing");
        // Two seconds before the oldest stamp ages out the wait fits the
        // queue: the request waits and is admitted exactly when it frees.
        clock.advance(MINUTE - Duration::from_secs(2) - SLOT - before);
        let before = clock.reading();
        rt.block_on(g.acquire(a, Channel::Downurl, QuotaClass::Playback))
            .unwrap();
        assert_eq!(
            clock.reading(),
            MINUTE + SLOT,
            "admitted the moment the oldest stamp left"
        );
        assert!(clock.reading() - before <= g.config().p0_queue_timeout);
        // P1 has no deadline: it waits however long it takes.
        clock.advance(SLOT);
        let before = clock.reading();
        rt.block_on(g.acquire(a, Channel::Downurl, QuotaClass::Incremental))
            .unwrap();
        assert_eq!(clock.reading() - before, MINUTE - SLOT);
    }

    #[test]
    fn an_open_breaker_fails_every_class_fast_without_moving_the_clock() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        g.configure(a, short_cooldowns(1_000, 1_000));
        g.on_rate_limited(a, Domain::Playback);
        let before = clock.reading();
        for (api, class) in [
            (Channel::Downurl, QuotaClass::Playback),
            (Channel::List, QuotaClass::Incremental),
            (Channel::List, QuotaClass::Background),
        ] {
            assert!(matches!(
                rt.block_on(g.acquire(a, api, class)),
                Err(AcquireError::CircuitOpen { .. })
            ));
        }
        assert_eq!(
            clock.reading(),
            before,
            "fail fast: no queueing on an open breaker"
        );
    }

    #[test]
    fn same_instant_requests_are_paced_per_account() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let (a, b) = (acct(), acct());
        for account in [a, b] {
            g.configure(account, RateLimits::default());
        }
        let list = |account| g.try_acquire(account, Channel::List, QuotaClass::Incremental);
        assert_eq!(list(a), Ok(()));
        assert!(retry(list(a)) > Duration::ZERO);
        assert_eq!(list(b), Ok(()));
        // Only download-link requests consume the per-minute and per-hour quota.
        assert_eq!(g.window_counts(a), (0, 0));
        let link = |account| g.try_acquire(account, Channel::Downurl, QuotaClass::Playback);
        assert_eq!(link(a), Ok(()));
        assert!(retry(link(a)) > Duration::ZERO);
        assert_eq!(g.window_counts(b), (0, 0));
        assert_eq!(link(b), Ok(()));
        assert_eq!(g.window_counts(a), (1, 1));
        assert_eq!(g.window_counts(b), (1, 1));
    }

    #[test]
    fn p0_activity_suppresses_p2_until_it_goes_idle() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure(a, limits(1_000, 1_000));
        ok(&g, &clock, a, Channel::List, QuotaClass::Background);
        ok(&g, &clock, a, Channel::Downurl, QuotaClass::Playback);
        let d = retry(hit(&g, &clock, a, Channel::List, QuotaClass::Background));
        assert_eq!(
            d,
            g.config().p0_active_window - SLOT,
            "P2 yields the moment P0 is active"
        );
        // P1 is not suppressed by playback activity.
        ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        clock.advance(g.config().p0_active_window);
        ok(&g, &clock, a, Channel::List, QuotaClass::Background);
    }

    #[test]
    fn p2_yields_at_half_hour_utilisation_while_p1_continues() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        // qph 10 → P2 is admitted only below 5 in the hour; the non-reserved
        // hour cap for P1 is 10 − ⌈3.5⌉ = 6.
        g.configure(a, limits(1_000, 10));
        for _ in 0..5 {
            ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        }
        ages_out(
            retry(hit(&g, &clock, a, Channel::Downurl, QuotaClass::Background)),
            HOUR,
        );
        ages_out(
            retry(hit(&g, &clock, a, Channel::List, QuotaClass::Background)),
            HOUR,
        );
        ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        ages_out(
            retry(hit(
                &g,
                &clock,
                a,
                Channel::Downurl,
                QuotaClass::Incremental,
            )),
            HOUR,
        );
        clock.advance(HOUR + SLOT);
        ok(&g, &clock, a, Channel::List, QuotaClass::Background);
    }

    #[test]
    fn sync_breaker_never_takes_playback_down() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure(a, limits(1_000, 1_000));
        g.on_rate_limited(a, Domain::Sync);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        assert_eq!(g.breaker_state(a, Domain::Playback), BreakerState::Closed);
        for class in [QuotaClass::Incremental, QuotaClass::Background] {
            assert_eq!(
                g.try_acquire(a, Channel::List, class),
                Err(Refusal::CircuitOpen {
                    domain: Domain::Sync,
                    retry_after: Duration::from_secs(1_800)
                }),
                "sync traffic fails fast while the SyncBreaker is open"
            );
        }
        assert_eq!(
            g.retry_after(a, Domain::Sync),
            Some(Duration::from_secs(1_800))
        );
        assert_eq!(g.retry_after(a, Domain::Playback), None);
        ok(&g, &clock, a, Channel::Downurl, QuotaClass::Playback);
        assert_eq!(
            g.factor(a, Domain::Sync),
            0.5,
            "AIMD: the sync rate was halved"
        );
        assert_eq!(g.factor(a, Domain::Playback), 1.0);
    }

    #[test]
    fn playback_429_trips_the_sync_breaker_too() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure(a, limits(1_000, 1_000));
        g.on_rate_limited(a, Domain::Playback);
        assert_eq!(g.breaker_state(a, Domain::Playback), BreakerState::Open);
        assert_eq!(
            g.breaker_state(a, Domain::Sync),
            BreakerState::Open,
            "§5.2 linkage"
        );
        assert_eq!(
            g.try_acquire(a, Channel::Downurl, QuotaClass::Playback),
            Err(Refusal::CircuitOpen {
                domain: Domain::Playback,
                retry_after: Duration::from_secs(60)
            })
        );
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Background),
            Err(Refusal::CircuitOpen {
                domain: Domain::Sync,
                retry_after: Duration::from_secs(1_800)
            })
        );
        assert_eq!(
            (g.factor(a, Domain::Sync), g.factor(a, Domain::Playback)),
            (0.5, 0.5)
        );
    }

    #[test]
    fn sync_pause_uses_account_policy_without_recording_a_429() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        let custom = RateLimits::from_params(QuotaParams {
            sync_cooldown_secs: 317,
            ..QuotaParams::DEFAULT
        })
        .unwrap();
        g.configure(a, custom);

        assert_eq!(g.pause_sync(a), Duration::from_secs(317));
        assert_eq!(
            g.retry_after(a, Domain::Sync),
            Some(Duration::from_secs(317))
        );
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        assert_eq!(g.factor(a, Domain::Sync), 1.0);
        assert_eq!(g.breaker_state(a, Domain::Playback), BreakerState::Closed);
    }

    #[test]
    fn half_open_probe_waiting_for_qps_does_not_claim_the_only_slot() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure(a, short_cooldowns(1_000, 1_000));
        ok(&g, &clock, a, Channel::List, QuotaClass::Incremental);
        g.on_rate_limited(a, Domain::Sync);
        for write in g.pending_cooldowns(a) {
            g.acknowledge_cooldown(&write);
        }
        g.align_cooldowns(g.observe_cooldowns(a), None, None);
        assert_eq!(
            retry(g.try_acquire(a, Channel::List, QuotaClass::Incremental)),
            SLOT
        );
        clock.advance(SLOT);
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Incremental),
            Ok(())
        );
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Incremental),
            Err(Refusal::RetryAt(HALF_OPEN_RETRY))
        );
    }

    #[test]
    fn half_open_probe_then_aimd_halves_and_ramps_back() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        // A huge hour window keeps the minute window the only binding one.
        g.configure(a, short_cooldowns(1_000, 100_000));
        g.on_rate_limited(a, Domain::Sync);
        assert_eq!(g.factor(a, Domain::Sync), 0.5);
        // Cooldown over → exactly one probe; a concurrent request waits for it.
        clock.advance(Duration::from_secs(1));
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Incremental),
            Ok(()),
            "probe admitted"
        );
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::HalfOpen);
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Background),
            Err(Refusal::RetryAt(HALF_OPEN_RETRY)),
            "one probe at a time"
        );
        g.on_success(a, Domain::Sync);
        let recovered_at = clock.reading();
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Closed);
        assert_eq!(g.factor(a, Domain::Sync), 0.5, "closed at the halved rate");
        // Halved rate in effect: 1000 × 0.5 = 500 per window, of which
        // ⌈500 × 0.35⌉ = 175 stay reserved → P1 gets 325 instead of 650.
        for _ in 0..325 {
            ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        }
        // The 326th waits for the oldest of the 325 stamps (325 slots old).
        let d = retry(hit(
            &g,
            &clock,
            a,
            Channel::Downurl,
            QuotaClass::Incremental,
        ));
        assert_eq!(d, MINUTE - SLOT * 325, "P1 cap is 325 at the halved rate");
        // Ten quiet minutes after recovery started: still halved. Then a
        // linear ramp over ten more (absolute instants: the hits above have
        // already moved the clock past `recovered_at`).
        clock.advance(recovered_at + RECOVERY_QUIET - clock.reading());
        assert_eq!(g.factor(a, Domain::Sync), 0.5);
        clock.advance(RECOVERY_RAMP / 2);
        let mid = g.factor(a, Domain::Sync);
        assert!((mid - 0.75).abs() < 1e-6, "halfway back: {mid}");
        clock.advance(RECOVERY_RAMP / 2);
        assert!(
            (g.factor(a, Domain::Sync) - 1.0).abs() < 1e-6,
            "fully recovered"
        );
        // A fresh 429 halves the *current* rate (1.0 → 0.5), not the old baseline.
        g.on_rate_limited(a, Domain::Sync);
        assert_eq!(g.factor(a, Domain::Sync), 0.5);
        // A failed probe reopens and halves again.
        clock.advance(Duration::from_secs(1));
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Incremental),
            Ok(())
        );
        g.on_rate_limited(a, Domain::Sync);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        assert_eq!(g.factor(a, Domain::Sync), 0.25);
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Incremental),
            Err(Refusal::CircuitOpen {
                domain: Domain::Sync,
                retry_after: Duration::from_secs(1)
            })
        );
        // The floor keeps the account usable after many consecutive failures.
        for _ in 0..10 {
            clock.advance(Duration::from_secs(1));
            let _ = g.try_acquire(a, Channel::List, QuotaClass::Incremental);
            g.on_rate_limited(a, Domain::Sync);
        }
        assert_eq!(g.factor(a, Domain::Sync), FACTOR_FLOOR);
    }

    #[test]
    fn gcra_spaces_requests_and_the_manual_clock_jumps() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        let l = RateLimits::from_params(QuotaParams {
            list_qps: 2.0,
            downurl_qps: 2.0,
            qpm: 1_000,
            qph: 1_000,
            ..QuotaParams::DEFAULT
        })
        .unwrap();
        g.configure(a, l);
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Background),
            Ok(())
        );
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Background),
            Err(Refusal::RetryAt(Duration::from_millis(500)))
        );
        assert_eq!(
            g.try_acquire(a, Channel::Downurl, QuotaClass::Incremental),
            Ok(()),
            "independent buckets"
        );
        clock.advance(Duration::from_millis(500));
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Background),
            Ok(())
        );
        // A refused check consumes nothing.
        clock.advance(Duration::from_millis(250));
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Background),
            Err(Refusal::RetryAt(Duration::from_millis(250)))
        );
        // `sleep_until` on the manual clock jumps to the deadline.
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async { clock.sleep_until(Duration::from_secs(7)).await });
        assert_eq!(clock.reading(), Duration::from_secs(7));
    }

    #[test]
    fn configure_is_live_and_seeding_respects_an_open_breaker() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure(a, limits(10, 1_000));
        for _ in 0..6 {
            ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        }
        ages_out(
            retry(hit(
                &g,
                &clock,
                a,
                Channel::Downurl,
                QuotaClass::Incremental,
            )),
            MINUTE,
        );
        // Raising qpm to 20 lifts the P1 cap to 20 − 7 = 13 without a restart.
        g.configure(a, limits(20, 1_000));
        for _ in 0..7 {
            ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        }
        ages_out(
            retry(hit(
                &g,
                &clock,
                a,
                Channel::Downurl,
                QuotaClass::Incremental,
            )),
            MINUTE,
        );
        assert_eq!(g.limits(a).map(|l| l.qpm()), Some(20));
        // Seeding from an expired cooldown changes nothing; a live one opens.
        let now = OffsetDateTime::now_utc();
        g.seed_cooldowns(a, Some(now - time::Duration::minutes(1)), None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Closed);
        g.seed_cooldowns(a, Some(now + time::Duration::hours(1)), None);
        assert_eq!(
            g.breaker_state(a, Domain::Sync),
            BreakerState::Closed,
            "stale snapshots cannot reinitialize a seeded breaker"
        );
        let a = acct();
        g.seed_cooldowns(
            a,
            Some(now + time::Duration::minutes(5)),
            Some(now + time::Duration::seconds(30)),
        );
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        assert_eq!(g.breaker_state(a, Domain::Playback), BreakerState::Open);
        let playback_in = g.retry_after(a, Domain::Playback).unwrap();
        assert!(playback_in <= Duration::from_secs(30) && playback_in > Duration::from_secs(25));
        // An open breaker keeps its own verdict on a second seed.
        g.seed_cooldowns(a, Some(now + time::Duration::hours(2)), None);
        let sync_in = g.retry_after(a, Domain::Sync).unwrap();
        assert!(sync_in <= Duration::from_secs(5 * 60) && sync_in > Duration::from_secs(4 * 60));
    }

    #[derive(Default)]
    struct RecordingSink {
        writes: Mutex<Vec<(AccountId, Value)>>,
        fail: Mutex<bool>,
    }

    #[async_trait::async_trait]
    impl SnapshotSink for RecordingSink {
        async fn persist(&self, account: AccountId, snapshot: Value) -> Result<(), SnapshotError> {
            if *self.fail.lock().unwrap() {
                return Err(SnapshotError);
            }
            self.writes.lock().unwrap().push((account, snapshot));
            Ok(())
        }
    }

    #[tokio::test]
    async fn snapshot_and_flush_persist_dirty_accounts_only() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let sink = Arc::new(RecordingSink::default());
        let a = acct();
        g.configure(a, limits(10, 1_000));
        assert!(g.dirty(a));
        *sink.fail.lock().unwrap() = true;
        assert_eq!(g.flush(sink.as_ref()).await, 0);
        assert!(g.dirty(a), "a failed write stays dirty");
        *sink.fail.lock().unwrap() = false;
        assert_eq!(g.flush(sink.as_ref()).await, 1);
        assert!(!g.dirty(a));
        assert_eq!(g.flush(sink.as_ref()).await, 0, "nothing new to write");
        let writes = sink.writes.lock().unwrap().clone();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].0, a);
        let snap = &writes[0].1;
        assert_eq!(snap["version"], 1);
        assert_eq!(snap["limits"]["qpm"], 10);
        assert_eq!(snap["breakers"]["sync"]["state"], "closed");
        assert_eq!(snap["breakers"]["playback"]["factor"], 1.0);
        // A state transition marks the account dirty again and is persisted.
        g.on_rate_limited(a, Domain::Playback);
        assert!(g.dirty(a));
        assert_eq!(g.flush(sink.as_ref()).await, 1);
        let snap = g.snapshot(a).unwrap();
        assert_eq!(snap["breakers"]["playback"]["state"], "open");
        assert!(
            (snap["breakers"]["playback"]["open_for_secs"]
                .as_f64()
                .unwrap()
                - 60.0)
                .abs()
                < 1e-6
        );
        assert_eq!(snap["breakers"]["sync"]["state"], "open");
    }

    #[test]
    fn restore_replays_only_the_aimd_factor_never_the_open_state() {
        let clock = ManualClock::shared();
        let g1 = gov(&clock);
        let a = acct();
        g1.configure(a, short_cooldowns(1_000, 1_000));
        g1.on_rate_limited(a, Domain::Playback);
        let snap = g1.snapshot(a).unwrap();
        // A fresh governor (process restart) takes the halved rates…
        let g2 = gov(&clock);
        g2.configure(a, limits(1_000, 1_000));
        g2.restore(a, &snap);
        assert_eq!(g2.factor(a, Domain::Playback), 0.5);
        assert_eq!(g2.factor(a, Domain::Sync), 0.5);
        // …but not the open state: that is the cooldown columns' say, and a
        // stale snapshot must not re-close a breaker the database cleared.
        assert_eq!(g2.breaker_state(a, Domain::Playback), BreakerState::Closed);
        assert_eq!(g2.breaker_state(a, Domain::Sync), BreakerState::Closed);
        ok(&g2, &clock, a, Channel::Downurl, QuotaClass::Playback);
    }

    #[tokio::test]
    async fn stale_snapshot_cannot_restart_recovery_or_dirty_a_clean_account() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        let policy = limits(1_000, 1_000);
        let sink = RecordingSink::default();
        g.configure(a, policy);
        let old = json!({"breakers":{"sync":{"factor":0.5}}});
        g.restore(a, &old);
        clock.advance(RECOVERY_QUIET + RECOVERY_RAMP);
        g.on_success(a, Domain::Sync);
        assert_eq!(g.factor(a, Domain::Sync), 1.0);
        assert_eq!(g.flush(&sink).await, 1);
        g.configure(a, policy);
        g.restore(a, &old);
        assert_eq!(g.factor(a, Domain::Sync), 1.0);
        assert_eq!(g.flush(&sink).await, 0);
    }

    #[test]
    fn aligning_to_the_persisted_cooldowns_pins_or_releases_the_breakers() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure(a, short_cooldowns(1_000, 1_000));
        let now = OffsetDateTime::now_utc();
        // Nothing persisted, nothing open: a no-op.
        g.align_cooldowns(g.observe_cooldowns(a), None, None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Closed);
        // A live column opens (and pins) the breaker like a seed would.
        g.align_cooldowns(
            g.observe_cooldowns(a),
            Some(now + time::Duration::seconds(120)),
            None,
        );
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        // Wall-clock conversion costs a fraction of a millisecond.
        near(g.retry_after(a, Domain::Sync), Duration::from_secs(120));
        // Acknowledged incident writes may then be explicitly replaced or cleared.
        g.on_rate_limited(a, Domain::Playback);
        assert_eq!(
            g.retry_after(a, Domain::Playback),
            Some(Duration::from_secs(1))
        );
        for write in g.pending_cooldowns(a) {
            g.acknowledge_cooldown(&write);
        }
        g.align_cooldowns(
            g.observe_cooldowns(a),
            None,
            Some(now + time::Duration::seconds(30)),
        );
        near(g.retry_after(a, Domain::Playback), Duration::from_secs(30));
        // A cleared column releases the open sync breaker to half-open: the
        // next request is the probe, the halved rate stays.
        assert_eq!(g.factor(a, Domain::Sync), 0.5);
        g.align_cooldowns(g.observe_cooldowns(a), None, None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::HalfOpen);
        assert_eq!(g.factor(a, Domain::Sync), 0.5);
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Background),
            Ok(()),
            "probe admitted"
        );
        g.on_success(a, Domain::Sync);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Closed);
        assert_eq!(g.factor(a, Domain::Sync), 0.5);
        // A half-open probe in flight is never disturbed by an alignment.
        g.on_rate_limited(a, Domain::Sync);
        clock.advance(Duration::from_secs(1));
        assert_eq!(
            g.try_acquire(a, Channel::List, QuotaClass::Background),
            Ok(())
        );
        g.align_cooldowns(
            g.observe_cooldowns(a),
            Some(now + time::Duration::hours(2)),
            None,
        );
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::HalfOpen);
    }
    #[test]
    fn background_preflight_observes_all_gates_without_spending_or_claiming() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure(a, limits(10, 1000));
        for _ in 0..10 {
            assert_eq!(g.check_background(a), Ok(()));
        }
        assert_eq!(g.window_counts(a), (0, 0));
        ok(&g, &clock, a, Channel::Downurl, QuotaClass::Playback);
        assert!(g.check_background(a).is_err(), "P0 activity yields");
        clock.advance(Duration::from_secs(6));
        assert_eq!(g.check_background(a), Ok(()));
        for _ in 0..5 {
            ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        }
        assert!(
            g.check_background(a).is_err(),
            "reserved QPM is unavailable to background work"
        );
        clock.advance(Duration::from_secs(61));
        g.on_rate_limited(a, Domain::Sync);
        assert!(matches!(
            g.check_background(a),
            Err(Refusal::CircuitOpen { .. })
        ));
        clock.advance(Duration::from_secs(1801));
        assert_eq!(g.check_background(a), Ok(()));
        assert_eq!(
            g.check_background(a),
            Ok(()),
            "preflight did not claim half-open probe"
        );
        assert_eq!(
            g.try_acquire(a, Channel::Downurl, QuotaClass::Background),
            Ok(())
        );
        assert!(
            g.check_background(a).is_err(),
            "actual half-open probe is exclusive"
        );
    }
    #[tokio::test]
    async fn cancelled_old_probe_cannot_release_the_next_incidents_probe() {
        let clock = ManualClock::shared();
        let governor = Arc::new(QuotaGovernor::new(clock.clone()));
        let account = acct();
        governor.configure(account, short_cooldowns(1_000, 1_000));
        let next_probe = || async {
            governor.on_rate_limited(account, Domain::Sync);
            clock.advance(Duration::from_secs(1));
            governor
                .acquire_owned(account, Channel::List, QuotaClass::Incremental)
                .await
                .unwrap()
        };
        let old = next_probe().await;
        let current = next_probe().await;
        // Let the QPS bucket refill so only the probe can block admission.
        clock.advance(Duration::from_secs(2));
        drop(old);
        assert_eq!(
            governor.try_acquire(account, Channel::List, QuotaClass::Incremental),
            Err(Refusal::RetryAt(HALF_OPEN_RETRY))
        );
        drop(current);
        assert!(
            governor
                .try_acquire(account, Channel::List, QuotaClass::Incremental)
                .is_ok()
        );
    }

    #[tokio::test]
    async fn older_admission_cannot_close_or_release_a_newer_probe() {
        let clock = ManualClock::shared();
        let governor = Arc::new(QuotaGovernor::new(clock.clone()));
        let account = acct();
        governor.configure(account, short_cooldowns(1_000, 1_000));
        let old = governor
            .acquire_owned(account, Channel::List, QuotaClass::Incremental)
            .await
            .unwrap();
        governor.on_rate_limited(account, Domain::Sync);
        clock.advance(Duration::from_secs(1));
        let probe = governor
            .acquire_owned(account, Channel::List, QuotaClass::Incremental)
            .await
            .unwrap();
        old.success();
        assert_eq!(
            governor.breaker_state(account, Domain::Sync),
            BreakerState::HalfOpen
        );
        assert!(matches!(
            governor.try_acquire(account, Channel::List, QuotaClass::Incremental),
            Err(Refusal::RetryAt(_))
        ));
        probe.success();
        assert_eq!(
            governor.breaker_state(account, Domain::Sync),
            BreakerState::Closed
        );
        governor.on_rate_limited(account, Domain::Sync);
        clock.advance(Duration::from_secs(1));
        let cancelled = governor
            .acquire_owned(account, Channel::List, QuotaClass::Incremental)
            .await
            .unwrap();
        drop(cancelled);
        let retry = governor
            .acquire_owned(account, Channel::List, QuotaClass::Incremental)
            .await
            .unwrap();
        retry.success();
        assert_eq!(
            governor.factor(account, Domain::Sync),
            0.25,
            "cancellation does not count as another 429 or refund AIMD"
        );
    }

    #[test]
    fn stale_cooldown_reads_cannot_clear_new_incidents_or_reopen_completed_probes() {
        let clock = ManualClock::shared();
        let g = Arc::new(gov(&clock));
        let a = acct();
        g.configure(a, short_cooldowns(1_000, 1_000));
        let stale = g.observe_cooldowns(a);
        g.on_rate_limited(a, Domain::Sync);
        let incident = g.pending_cooldowns(a).pop().unwrap();
        g.acknowledge_cooldown(&incident);
        let now = OffsetDateTime::now_utc();
        g.align_cooldowns(stale, None, Some(now + time::Duration::seconds(30)));
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        assert_eq!(
            g.breaker_state(a, Domain::Playback),
            BreakerState::Open,
            "the unchanged domain still accepts the observation"
        );
        near(g.retry_after(a, Domain::Sync), Duration::from_secs(1));

        let before_probe = g.observe_cooldowns(a);
        clock.advance(Duration::from_secs(1));
        // The actual probe guard closes the incident. An old live column must
        // not resurrect it when the read completes after that success.
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let probe = rt
            .block_on(g.acquire_owned(a, Channel::List, QuotaClass::Incremental))
            .unwrap();
        probe.success();
        g.align_cooldowns(before_probe, Some(incident.until()), None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Closed);
        g.seed_cooldowns(a, Some(incident.until()), None);
        assert_eq!(
            g.breaker_state(a, Domain::Sync),
            BreakerState::Closed,
            "an old account snapshot cannot reseed the completed incident"
        );
    }

    #[test]
    fn fixed_authorization_deadline_survives_repeated_observation_and_restart() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        let until = OffsetDateTime::now_utc() + time::Duration::seconds(317);
        g.pause_sync_until(a, until);
        let first = g.pending_cooldowns(a);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].until(), until);
        near(g.retry_after(a, Domain::Sync), Duration::from_secs(317));
        clock.advance(Duration::from_secs(5));
        g.pause_sync_until(a, until);
        assert_eq!(g.pending_cooldowns(a), first);
        near(g.retry_after(a, Domain::Sync), Duration::from_secs(312));
        g.acknowledge_cooldown(&first[0]);
        g.pause_sync_until(a, until);
        assert!(g.pending_cooldowns(a).is_empty());
        assert_eq!(g.factor(a, Domain::Sync), 1.0);

        let restarted = gov(&ManualClock::shared());
        restarted.seed_cooldowns(a, Some(until), None);
        restarted.pause_sync_until(a, until);
        assert!(restarted.pending_cooldowns(a).is_empty());
        assert_eq!(restarted.factor(a, Domain::Sync), 1.0);

        let later = until + time::Duration::seconds(10);
        g.pause_sync_until(a, later);
        let next = g.pending_cooldowns(a);
        assert_eq!(next[0].until(), later);
        g.acknowledge_cooldown(&first[0]);
        assert_eq!(g.pending_cooldowns(a), next);
        g.on_rate_limited(a, Domain::Sync);
        assert_ne!(g.pending_cooldowns(a), next);
        assert_eq!(g.factor(a, Domain::Sync), 0.5);
    }

    #[test]
    fn pending_deadlines_and_reads_started_before_acknowledgement_keep_protection() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure(a, short_cooldowns(1_000, 1_000));
        g.on_rate_limited(a, Domain::Sync);
        let write = g.pending_cooldowns(a).pop().unwrap();
        g.align_cooldowns(g.observe_cooldowns(a), None, None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        let read_while_pending = g.observe_cooldowns(a);
        g.acknowledge_cooldown(&write);
        g.align_cooldowns(read_while_pending, None, None);
        assert_eq!(
            g.breaker_state(a, Domain::Sync),
            BreakerState::Open,
            "the read may precede the committed incident write"
        );
        g.align_cooldowns(g.observe_cooldowns(a), None, None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::HalfOpen);
        assert_eq!(
            g.factor(a, Domain::Sync),
            0.5,
            "explicit clearing does not undo AIMD"
        );
    }

    #[tokio::test]
    async fn paired_refresh_deadline_is_protected_from_sync_only_sinks_and_stale_reads() {
        let g = gov(&ManualClock::shared());
        let a = acct();
        let until = OffsetDateTime::now_utc() + time::Duration::seconds(317);
        let owner = g.hold_refresh_sync_until(a, until).unwrap();
        let sink = CooldownRecorder::default();
        assert_eq!(g.flush_cooldowns(&sink).await, 0);
        assert!(sink.writes.lock().unwrap().is_empty());
        assert!(g.pending_cooldowns(a).is_empty());
        let stale = g.observe_cooldowns(a);
        g.align_cooldowns(g.observe_cooldowns(a), None, None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        g.acknowledge_cooldown(&owner);
        g.align_cooldowns(stale, None, None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        g.align_cooldowns(g.observe_cooldowns(a), None, None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::HalfOpen);
        assert_eq!(g.factor(a, Domain::Sync), 1.0);

        let newer = g
            .hold_refresh_sync_until(a, until + time::Duration::seconds(10))
            .unwrap();
        g.on_rate_limited(a, Domain::Sync);
        let quota = g.pending_cooldowns(a);
        g.acknowledge_cooldown(&newer);
        assert_eq!(g.pending_cooldowns(a), quota);
        assert_eq!(g.factor(a, Domain::Sync), 0.5);
    }

    #[derive(Default)]
    struct CooldownRecorder {
        writes: Mutex<Vec<CooldownWrite>>,
        fail: Mutex<bool>,
    }
    #[async_trait::async_trait]
    impl CooldownSink for CooldownRecorder {
        async fn persist_cooldown(&self, write: &CooldownWrite) -> Result<(), CooldownError> {
            self.writes.lock().unwrap().push(write.clone());
            if *self.fail.lock().unwrap() {
                Err(CooldownError)
            } else {
                Ok(())
            }
        }
    }
    #[derive(Default)]
    struct BlockedCooldownSink {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait::async_trait]
    impl CooldownSink for BlockedCooldownSink {
        async fn persist_cooldown(&self, _write: &CooldownWrite) -> Result<(), CooldownError> {
            self.entered.notify_one();
            self.release.notified().await;
            Ok(())
        }
    }

    #[tokio::test]
    async fn cancelled_and_failed_cooldown_writes_retry_the_fixed_deadline() {
        let clock = ManualClock::shared();
        let g = Arc::new(gov(&clock));
        let a = acct();
        g.configure(a, short_cooldowns(1_000, 1_000));
        g.on_rate_limited(a, Domain::Sync);
        let original = g.pending_cooldowns(a);
        let blocked = Arc::new(BlockedCooldownSink::default());
        let task = tokio::spawn({
            let g = g.clone();
            let blocked = blocked.clone();
            async move { g.flush_cooldowns(blocked.as_ref()).await }
        });
        blocked.entered.notified().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(g.pending_cooldowns(a), original);
        let recorder = CooldownRecorder::default();
        *recorder.fail.lock().unwrap() = true;
        assert_eq!(g.flush_cooldowns(&recorder).await, 0);
        g.align_cooldowns(g.observe_cooldowns(a), None, None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        clock.advance(Duration::from_millis(500));
        *recorder.fail.lock().unwrap() = false;
        assert_eq!(g.flush_cooldowns(&recorder).await, 1);
        assert!(g.pending_cooldowns(a).is_empty());
        assert_eq!(
            *recorder.writes.lock().unwrap(),
            vec![original[0].clone(), original[0].clone()],
            "retrying persistence must not renew the deadline"
        );
    }

    #[tokio::test]
    async fn late_cooldown_acknowledgement_cannot_consume_a_new_incident() {
        let clock = ManualClock::shared();
        let g = Arc::new(gov(&clock));
        let a = acct();
        g.configure(a, short_cooldowns(1_000, 1_000));
        g.on_rate_limited(a, Domain::Sync);
        let old = g.pending_cooldowns(a);
        let blocked = Arc::new(BlockedCooldownSink::default());
        let task = tokio::spawn({
            let g = g.clone();
            let blocked = blocked.clone();
            async move { g.flush_cooldowns(blocked.as_ref()).await }
        });
        blocked.entered.notified().await;
        g.on_rate_limited(a, Domain::Sync);
        let newest = g.pending_cooldowns(a);
        assert_ne!(old[0].incident, newest[0].incident);
        blocked.release.notify_one();
        assert_eq!(task.await.unwrap(), 1);
        assert_eq!(g.pending_cooldowns(a), newest);
        g.align_cooldowns(g.observe_cooldowns(a), None, None);
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        assert_eq!(g.factor(a, Domain::Sync), 0.25);
        assert_eq!(g.flush_cooldowns(&CooldownRecorder::default()).await, 1);
        assert!(g.pending_cooldowns(a).is_empty());
    }

    #[test]
    fn policy_revision_rejects_invalid_restoration() {
        assert_eq!(PolicyRevision::new(0), Err(PolicyRevisionError));
        assert_eq!(
            PolicyRevision::new(i64::MAX as u64 + 1),
            Err(PolicyRevisionError)
        );
        assert_eq!(
            PolicyRevision::new(i64::MAX as u64).unwrap().get(),
            i64::MAX as u64
        );
    }

    #[test]
    fn stale_policies_cannot_replace_newer_limits_or_reset_consumed_quota() {
        let clock = ManualClock::shared();
        let g = gov(&clock);
        let a = acct();
        g.configure_versioned(a, PolicyRevision::INITIAL, limits(20, 1_000));
        for _ in 0..6 {
            ok(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental);
        }
        g.configure_versioned(a, PolicyRevision::new(3).unwrap(), limits(10, 1_000));
        g.configure_versioned(a, PolicyRevision::new(2).unwrap(), limits(100, 1_000));
        g.configure_versioned(a, PolicyRevision::new(3).unwrap(), limits(200, 1_000));
        g.configure(a, limits(300, 1_000));
        assert_eq!(g.limits(a).unwrap().qpm(), 10);
        assert!(matches!(
            hit(&g, &clock, a, Channel::Downurl, QuotaClass::Incremental),
            Err(Refusal::RetryAt(_))
        ));
        g.on_rate_limited(a, Domain::Sync);
        g.configure_versioned(a, PolicyRevision::INITIAL, limits(20, 1_000));
        assert_eq!(g.breaker_state(a, Domain::Sync), BreakerState::Open);
        assert_eq!(g.factor(a, Domain::Sync), 0.5);
    }
}
