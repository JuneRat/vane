//! Token orchestration and the deterministic error-code state machine
//! (architecture.md §5.1–§5.2, database.md §5.1). Shared by the
//! `DirectLinkResolver` (playback) and `vane-library-adapter` (listings) through the
//! the credential adapter implemented at the composition root.
//!
//! Hard rules:
//! - the refresh HTTP call **never** happens inside an open transaction or
//!   while holding a DB connection: the advisory lock guard owns a session,
//!   the token pair is refreshed with `StorageDriver::refresh` (stateless),
//!   then persisted with a short CAS (`store_refreshed`);
//! - the same `token_version` is refreshed **at most once**: after taking the
//!   per-account in-process mutex and the cross-process advisory lock, the
//!   stored version is re-read and a concurrent winner's tokens are reused;
//! - `40140117` (RefreshThrottled) is not treated as rate limiting until the
//!   stored `token_version` proves nobody else refreshed;
//! - refreshes never extend `refresh_token_expires_at`;
//! - received pairs are retained before the first CAS await; production also
//!   fsyncs an encrypted recovery record. DB retries, caller cancellation,
//!   and bounded shutdown leave that record available for restart replay;
//! - the pair handed to a caller is always coherent with its `token_version`:
//!   a `VersionConflict` adopter uses the winner's pair under the winner's
//!   version, never its own unsaved pair.

use crate::enums::AccountStatus;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::credentials::{CredentialStore, CredentialStoreError, Credentials, StoredCredentials};
use crate::driver::{DriverError, DriverRegistry, ErrorKind};
use crate::quota::{CooldownWrite, QuotaGovernor};
use async_trait::async_trait;
use time::OffsetDateTime;
use tokio::sync::Mutex as AsyncMutex;
use vane_core::{enums::DriverKind, ids::AccountId};

use crate::account::{AccountDirectory, AccountError, AccountResult};

/// Fixed errors exclude plaintext, provider messages and storage paths.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error("token recovery storage is unavailable or already in use")]
    Storage,
    #[error("token recovery record is invalid, conflicting, or cannot be decrypted")]
    Invalid,
}
#[async_trait]
pub trait RefreshLease: Send + Sync {
    async fn release(self: Box<Self>) -> AccountResult<()>;
}
#[async_trait]
pub trait RefreshControl: Send + Sync {
    async fn allowed(&self) -> AccountResult<bool>;
    async fn lock(&self, account: AccountId) -> AccountResult<Option<Box<dyn RefreshLease>>>;
}
pub trait RotationJournal: Send + Sync {
    fn load(&self) -> Result<HashMap<AccountId, PendingPersist>, RecoveryError>;
    fn preflight(&self) -> Result<(), RecoveryError>;
    fn save(&self, id: AccountId, record: &PendingPersist) -> Result<(), RecoveryError>;
    fn remove(&self, id: AccountId, record: &PendingPersist) -> Result<(), RecoveryError>;
    /// A completed receipt and all retained files must prove this exact record
    /// retired. Ordinary removal cannot substitute for that evidence.
    fn verify_retired(
        &self,
        _id: AccountId,
        _record: &PendingPersist,
    ) -> Result<(), RecoveryError> {
        Err(RecoveryError::Invalid)
    }
}

/// Knobs of the state machine (documented defaults).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestratorConfig {
    /// Cooldown written on a *real* `40140117` (version unchanged).
    pub refresh_cooldown: Duration,
    /// Retries for `RefreshFailed` / `Retryable` / transport errors (backoff doubles).
    pub retry_attempts: u32,
    /// Initial backoff between retries.
    pub retry_backoff: Duration,
    /// Bounded retries when persisting fresh tokens hits a transient DB error.
    pub persist_attempts: u32,
    /// Backoff between persistence retries.
    pub persist_backoff: Duration,
}

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            refresh_cooldown: Duration::from_secs(10 * 60),
            retry_attempts: 3,
            retry_backoff: Duration::from_millis(500),
            persist_attempts: 5,
            persist_backoff: Duration::from_millis(200),
        }
    }
}

/// What a guarded call ended with.
#[derive(thiserror::Error)]
pub enum OrchestrationError {
    #[error("token refresh admission is closed")]
    ShuttingDown,
    #[error(transparent)]
    Recovery(#[from] RecoveryError),
    /// Upstream failure after the state machine ran its course.
    #[error("cloud provider request failed")]
    Driver(DriverError),
    /// The refresh channel is cooling down (real `40140117`); retry after `until`.
    #[error("refresh channel cooling down until {until}")]
    InCooldown {
        /// End of the cooldown.
        until: OffsetDateTime,
        /// True only when this call recorded a new provider refusal. Reading
        /// an existing deadline must not apply a changed sync policy to it.
        newly_recorded: bool,
    },
    /// Credentials could not be obtained or persisted.
    #[error("credential storage unavailable")]
    Store(#[from] CredentialStoreError),
    /// The account is not usable (`REAUTH_REQUIRED` / `DISABLED`).
    #[error("account {0} is not usable")]
    AccountUnavailable(AccountId),
    /// No driver registered for the account's kind.
    #[error("no driver for {0}")]
    NoDriver(DriverKind),
    /// Account row missing or unreadable.
    #[error("account directory: {0}")]
    Directory(#[from] AccountError),
    /// The shared upstream quota gate refused this attempt before HTTP.
    #[error("upstream quota admission refused")]
    AdmissionDenied,
    /// A rejected fresh pair is still the only copy after a failed CAS write.
    #[error("refreshed credentials for account {0} are awaiting persistence")]
    PersistencePending(AccountId),
}

impl std::fmt::Debug for OrchestrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

/// Result of a guarded call.
pub type OrchestratorResult<T> = std::result::Result<T, OrchestrationError>;

type AccountLocks = Mutex<HashMap<AccountId, Arc<AsyncMutex<()>>>>;

/// Holds the ordinary in-process and cross-process refresh serialization while
/// recovery inspects a log. Filesystem workers may retain it across cancellation.
pub struct RecoveryLease {
    _serial: tokio::sync::OwnedMutexGuard<()>,
    lease: Option<Box<dyn RefreshLease>>,
}
impl RecoveryLease {
    pub async fn release(self) -> AccountResult<()> {
        if let Some(lease) = self.lease {
            lease.release().await?;
        }
        Ok(())
    }
}

enum RefreshReason {
    Version(u64),
    Rejected(Credentials),
}

#[derive(Clone, PartialEq, Eq)]
struct RefreshRefusal {
    incident: uuid::Uuid,
    refresh_until: OffsetDateTime,
    sync_until: OffsetDateTime,
    sync_write: Option<CooldownWrite>,
}

/// Received tokens pending database persistence, keyed by account and their
/// input version. The journal protects this state across process restarts.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingPersist {
    expected_version: u64,
    credentials: Credentials,
}

impl PendingPersist {
    pub fn new(expected_version: u64, credentials: Credentials) -> Result<Self, RecoveryError> {
        if expected_version == 0 || expected_version >= i64::MAX as u64 {
            return Err(RecoveryError::Invalid);
        }
        Ok(Self {
            expected_version,
            credentials,
        })
    }
    pub fn expected_version(&self) -> u64 {
        self.expected_version
    }
    pub fn credentials(&self) -> &Credentials {
        &self.credentials
    }
}

/// Orchestrates refreshes and runs the error-code state machine.
#[derive(Clone)]
pub struct TokenOrchestrator {
    control: Option<Arc<dyn RefreshControl>>,
    store: Arc<dyn CredentialStore>,
    drivers: DriverRegistry,
    directory: Arc<dyn AccountDirectory>,
    cfg: OrchestratorConfig,
    locks: Arc<AccountLocks>,
    pending: Arc<Mutex<HashMap<AccountId, PendingPersist>>>,
    refreshes: Arc<vane_jobs::RunRegistry>,
    journal: Option<Arc<dyn RotationJournal>>,
    governor: Arc<QuotaGovernor>,
    refusals: Arc<Mutex<HashMap<AccountId, RefreshRefusal>>>,
}

impl std::fmt::Debug for TokenOrchestrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenOrchestrator")
            .field("config", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl TokenOrchestrator {
    /// Build the orchestrator. `control = None` keeps refresh serialisation
    /// in-process only (single instance deployments, tests).
    pub fn new(
        store: Arc<dyn CredentialStore>,
        drivers: DriverRegistry,
        directory: Arc<dyn AccountDirectory>,
        control: Option<Arc<dyn RefreshControl>>,
        governor: Arc<QuotaGovernor>,
        cfg: OrchestratorConfig,
    ) -> Self {
        Self {
            store,
            drivers,
            directory,
            cfg,
            locks: Arc::new(Mutex::new(HashMap::new())),
            pending: Arc::new(Mutex::new(HashMap::new())),
            refreshes: Arc::new(vane_jobs::RunRegistry::default()),
            journal: None,
            control,
            governor,
            refusals: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_control(mut self, control: Arc<dyn RefreshControl>) -> Self {
        self.control = Some(control);
        self
    }

    /// All callers share this service's account resource governor.
    pub fn governor(&self) -> Arc<QuotaGovernor> {
        Arc::clone(&self.governor)
    }
    /// Load only the encrypted adapter's checked records, before any refresh.
    pub fn with_journal(
        mut self,
        journal: Arc<dyn RotationJournal>,
    ) -> Result<Self, RecoveryError> {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = journal.load()?;
        self.journal = Some(journal);
        Ok(self)
    }

    pub fn close_refreshes(&self) {
        self.refreshes.close();
    }

    /// Refresh tasks outlive all request/sync callers, but use the app's single
    /// shutdown deadline. Fresh pairs are journalled before the first CAS await.
    pub async fn drain_refreshes_until(&self, deadline: tokio::time::Instant) -> usize {
        self.refreshes.drain_until(deadline).await
    }

    /// Replay before starting producers, without contacting the netdisk.
    /// A failed DB write keeps the encrypted record for a later load/restart.
    pub async fn recover_pending(&self) -> OrchestratorResult<()> {
        if let Some(control) = &self.control
            && !control.allowed().await?
        {
            return Err(OrchestrationError::AdmissionDenied);
        }
        let ids: Vec<_> = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        for id in ids {
            let lock = self.account_lock(id);
            let _guard = lock.lock().await;
            match self.try_persist_pending(id).await {
                Ok(_) | Err(OrchestrationError::Store(CredentialStoreError::NotFound(_))) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Current credentials, refreshing proactively when the access token has
    /// expired. Never calls the netdisk when the stored token is still valid.
    pub async fn load(&self, account_id: AccountId) -> OrchestratorResult<Credentials> {
        Ok(self.load_stored(account_id).await?.0)
    }

    /// [`TokenOrchestrator::load`] plus the `token_version` the pair was read
    /// under (the CAS token the state machine reasons about). A pair buffered
    /// from a failed persist is served from memory with the version it was
    /// produced from — no store round-trip that a still-broken DB would fail.
    pub fn pending_count(&self) -> usize {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
    pub fn pending_accounts(&self) -> Vec<AccountId> {
        let mut ids: Vec<_> = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        ids.sort_by_key(|id| id.as_uuid());
        ids
    }
    pub fn pending_record(&self, account: AccountId) -> Option<PendingPersist> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&account)
            .cloned()
    }
    /// Disk and memory must describe the same logs before recovery can open.
    pub fn verify_journal(&self) -> std::result::Result<(), RecoveryError> {
        let Some(journal) = &self.journal else {
            return if self.pending_count() == 0 {
                Ok(())
            } else {
                Err(RecoveryError::Storage)
            };
        };
        let current = journal.load()?;
        if *self.pending.lock().unwrap_or_else(|e| e.into_inner()) != current {
            return Err(RecoveryError::Invalid);
        }
        Ok(())
    }
    /// Settle a durable terminal receipt without removing any files. A late
    /// receipt cannot clear a newer rotation retained by this process.
    pub fn settle_retired_pending(
        &self,
        account: AccountId,
        expected: &PendingPersist,
    ) -> std::result::Result<bool, RecoveryError> {
        self.journal
            .as_ref()
            .ok_or(RecoveryError::Storage)?
            .verify_retired(account, expected)?;
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.get(&account) == Some(expected) {
            pending.remove(&account);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub async fn recovery_lock(&self, account: AccountId) -> OrchestratorResult<RecoveryLease> {
        let serial = self.account_lock(account).lock_owned().await;
        let lease = match &self.control {
            Some(control) => control.lock(account).await?,
            None => None,
        };
        Ok(RecoveryLease {
            _serial: serial,
            lease,
        })
    }

    pub async fn load_stored(
        &self,
        account_id: AccountId,
    ) -> OrchestratorResult<(Credentials, u64)> {
        let lock = self.account_lock(account_id);
        let serialised = lock.lock().await;
        self.ensure_usable(account_id).await?;
        self.persist_refresh_refusal(account_id).await?;
        if let Some(buffered) = self.try_persist_pending(account_id).await? {
            return Ok(buffered);
        }
        let stored = self.store.load(account_id).await?;
        if !stored
            .credentials()
            .access_token_expired(OffsetDateTime::now_utc())
        {
            return Ok(stored.into_parts());
        }
        drop(serialised);
        self.refresh_locked(account_id, stored.token_version())
            .await
    }

    /// Run `op` with valid credentials, applying the §5.2 state machine to
    /// its error: `AuthExpired` → one locked refresh + one replay;
    /// `RefreshThrottled` → re-read `token_version` (advanced → replay with
    /// the winner's tokens, unchanged → 10-minute cooldown);
    /// `ReauthRequired` → mark the account; `AppMisconfigured` → alert only;
    /// `RefreshFailed`/`Retryable`/transport → bounded backoff;
    /// `RateLimited`/`Permanent` → surfaced to the caller untouched.
    pub async fn call<T, F, Fut>(&self, account_id: AccountId, op: F) -> OrchestratorResult<T>
    where
        F: Fn(Credentials) -> Fut,
        Fut: std::future::Future<Output = std::result::Result<T, DriverError>>,
    {
        self.call_with_admission(account_id, || async { true }, op)
            .await
    }

    /// Run the token state machine with a quota/admission gate before every
    /// upstream attempt, including auth replays and transient retries. A local
    /// refusal exits immediately and is never mistaken for an upstream error.
    pub async fn call_with_admission<T, F, Fut, G, GFut>(
        &self,
        account_id: AccountId,
        admission: G,
        op: F,
    ) -> OrchestratorResult<T>
    where
        F: Fn(Credentials) -> Fut,
        Fut: std::future::Future<Output = std::result::Result<T, DriverError>>,
        G: Fn() -> GFut,
        GFut: std::future::Future<Output = bool>,
    {
        self.call_with_retry_policy(account_id, admission, op, true)
            .await
    }

    /// Mutations retain definitive auth recovery but never retry an uncertain
    /// transport, protocol or server failure that may already have taken effect.
    pub async fn call_mutation_with_admission<T, F, Fut, G, GFut>(
        &self,
        account_id: AccountId,
        admission: G,
        op: F,
    ) -> OrchestratorResult<T>
    where
        F: Fn(Credentials) -> Fut,
        Fut: std::future::Future<Output = std::result::Result<T, DriverError>>,
        G: Fn() -> GFut,
        GFut: std::future::Future<Output = bool>,
    {
        self.call_with_retry_policy(account_id, admission, op, false)
            .await
    }

    async fn call_with_retry_policy<T, F, Fut, G, GFut>(
        &self,
        account_id: AccountId,
        admission: G,
        op: F,
        retry_transient: bool,
    ) -> OrchestratorResult<T>
    where
        F: Fn(Credentials) -> Fut,
        Fut: std::future::Future<Output = std::result::Result<T, DriverError>>,
        G: Fn() -> GFut,
        GFut: std::future::Future<Output = bool>,
    {
        self.ensure_usable(account_id).await?;
        let (creds, mut version_used) = self.load_stored(account_id).await?;
        let mut last = match gated_attempt(self, account_id, &admission, &op, creds.clone()).await?
        {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        // One refresh per call, tracked apart from the transient-retry budget:
        // a `Retryable` blip before the `AuthExpired` must not consume it.
        let mut refreshed = false;
        let mut attempt: u32 = 0;
        loop {
            match &last {
                DriverError::AdmissionDenied => return Err(OrchestrationError::AdmissionDenied),
                DriverError::Upstream {
                    kind: ErrorKind::AuthExpired,
                    ..
                } if !refreshed => {
                    // One locked refresh (no-op if someone else already won)
                    // and exactly one replay — never a second refresh for the
                    // same token_version.
                    refreshed = true;
                    let (fresh, v) = self.refresh_locked(account_id, version_used).await?;
                    version_used = v;
                    match gated_attempt(self, account_id, &admission, &op, fresh).await? {
                        Ok(v) => return Ok(v),
                        Err(e) => last = e,
                    }
                }
                DriverError::Upstream {
                    kind: ErrorKind::RefreshThrottled,
                    ..
                } => {
                    // Not throttling until the stored version proves it.
                    let latest = self.store.load(account_id).await?;
                    if latest.token_version() != version_used {
                        tracing::info!(account = %account_id, "40140117 with advanced token_version: replaying with the winner's tokens, no cooldown");
                        version_used = latest.token_version();
                        match gated_attempt(
                            self,
                            account_id,
                            &admission,
                            &op,
                            latest.credentials().clone(),
                        )
                        .await?
                        {
                            Ok(v) => return Ok(v),
                            Err(e) => last = e,
                        }
                        continue;
                    }
                    let until = self.record_refresh_refusal(account_id, OffsetDateTime::now_utc());
                    self.persist_refresh_refusal(account_id).await?;
                    tracing::warn!(account = %account_id, %until, "40140117 with unchanged token_version: real throttling, refresh channel cooled down");
                    return Err(OrchestrationError::InCooldown {
                        until,
                        newly_recorded: true,
                    });
                }
                DriverError::Upstream {
                    kind: ErrorKind::ReauthRequired,
                    code,
                    message: _,
                } => {
                    self.directory
                        .set_status(account_id, AccountStatus::ReauthRequired)
                        .await?;
                    tracing::error!(account = %account_id, code, "refresh token dead: account marked REAUTH_REQUIRED, automatic retries stopped");
                    return Err(OrchestrationError::AccountUnavailable(account_id));
                }
                DriverError::Upstream {
                    kind: ErrorKind::AppMisconfigured,
                    code,
                    message: _,
                } => {
                    tracing::error!(account = %account_id, code, "115 application misconfigured (check the App ID in global settings and its approval/expiry); account state left untouched");
                    return Err(OrchestrationError::Driver(last));
                }
                DriverError::Upstream {
                    kind: ErrorKind::RateLimited,
                    ..
                }
                | DriverError::Upstream {
                    kind: ErrorKind::Permanent,
                    ..
                } => return Err(OrchestrationError::Driver(last)),
                DriverError::Upstream {
                    kind: ErrorKind::AuthExpired,
                    ..
                } => return Err(OrchestrationError::Driver(last)),
                DriverError::Upstream {
                    kind: ErrorKind::RefreshFailed,
                    ..
                }
                | DriverError::Upstream {
                    kind: ErrorKind::Retryable,
                    ..
                }
                | DriverError::Protocol(_)
                | DriverError::Transport(_) => {
                    if !retry_transient || attempt >= self.cfg.retry_attempts {
                        return Err(OrchestrationError::Driver(last));
                    }
                    attempt += 1;
                    tokio::time::sleep(self.cfg.retry_backoff.saturating_mul(1 << attempt.min(6)))
                        .await;
                    let (creds, v) = self.load_stored(account_id).await?;
                    version_used = v;
                    match gated_attempt(self, account_id, &admission, &op, creds).await? {
                        Ok(v) => return Ok(v),
                        Err(e) => last = e,
                    }
                }
            }
        }
    }

    fn record_refresh_refusal(
        &self,
        account: AccountId,
        observed: OffsetDateTime,
    ) -> OffsetDateTime {
        let mut refresh_until = observed + duration(self.cfg.refresh_cooldown);
        let limits = self.governor.limits(account).unwrap_or_default();
        let mut sync_until = observed + time::Duration::seconds(limits.sync_cooldown_secs() as i64);
        let mut refusals = self.refusals.lock().unwrap_or_else(|e| e.into_inner());
        let previous = refusals.get(&account);
        if let Some(previous) = previous {
            refresh_until = refresh_until.max(previous.refresh_until);
            sync_until = sync_until.max(previous.sync_until);
        }
        let sync_write = self
            .governor
            .hold_refresh_sync_until(account, sync_until)
            .or_else(|| previous.and_then(|p| p.sync_write.clone()));
        refusals.insert(
            account,
            RefreshRefusal {
                incident: uuid::Uuid::now_v7(),
                refresh_until,
                sync_until,
                sync_write,
            },
        );
        refresh_until
    }

    /// Retry the original incident, including after caller cancellation or a
    /// storage error. Acknowledgement is conditional on the exact saved event.
    pub async fn persist_refresh_refusal(&self, account: AccountId) -> AccountResult<()> {
        let pending = self
            .refusals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&account)
            .cloned();
        let Some(pending) = pending else {
            return Ok(());
        };
        self.directory
            .extend_refresh_refusal(account, pending.refresh_until, pending.sync_until)
            .await?;
        let mut refusals = self.refusals.lock().unwrap_or_else(|e| e.into_inner());
        if refusals
            .get(&account)
            .is_some_and(|current| current.incident == pending.incident)
        {
            if let Some(write) = &pending.sync_write {
                self.governor.acknowledge_cooldown(write);
            }
            refusals.remove(&account);
        }
        Ok(())
    }

    /// Background and shutdown retry path for paired incident writes.
    pub async fn persist_refresh_refusals(&self) {
        let accounts: Vec<_> = self
            .refusals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        for account in accounts {
            if let Err(error) = self.persist_refresh_refusal(account).await {
                tracing::warn!(%account, %error, "persisting refresh refusal failed");
            }
        }
    }

    /// The pair last handed out was refused with `AuthExpired` although it
    /// looked valid (kicked by a newer login, clock skew): refresh it right
    /// away. The refresh is double-checked under the locks like any other, so
    /// a concurrent winner's pair is reused and the same `token_version` is
    /// never refreshed twice. Pending persistence is resolved first; a refused
    /// pending pair cannot fall back to the database's older pair.
    pub async fn refresh_rejected(
        &self,
        account_id: AccountId,
        rejected: &Credentials,
    ) -> OrchestratorResult<Credentials> {
        Ok(self
            .refresh_managed(account_id, RefreshReason::Rejected(rejected.clone()))
            .await?
            .0)
    }

    async fn ensure_usable(&self, account_id: AccountId) -> OrchestratorResult<()> {
        let info = self.directory.info(account_id).await?;
        if info.id() != account_id {
            return Err(AccountError::Invalid.into());
        }
        if info.status() != AccountStatus::Active {
            return Err(OrchestrationError::AccountUnavailable(account_id));
        }
        if self.drivers.get(info.driver_kind()).is_none() {
            return Err(OrchestrationError::NoDriver(info.driver_kind()));
        }
        self.governor
            .configure_versioned(account_id, info.quota_revision(), info.limits());
        self.governor.seed_cooldowns(
            account_id,
            info.sync_cooldown_until(),
            info.playback_cooldown_until(),
        );
        Ok(())
    }

    fn account_lock(&self, account_id: AccountId) -> Arc<AsyncMutex<()>> {
        self.locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(account_id)
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Refresh under the per-account mutex (and the cross-process advisory
    /// lock when a pool is configured). Returns the pair together with the
    /// `token_version` it is stored under; a concurrent winner's tokens are
    /// reused without calling the netdisk.
    async fn refresh_locked(
        &self,
        account_id: AccountId,
        expected_version: u64,
    ) -> OrchestratorResult<(Credentials, u64)> {
        self.refresh_managed(account_id, RefreshReason::Version(expected_version))
            .await
    }

    async fn refresh_managed(
        &self,
        account_id: AccountId,
        reason: RefreshReason,
    ) -> OrchestratorResult<(Credentials, u64)> {
        let owned = self.clone();
        let (send, receive) = tokio::sync::oneshot::channel();
        let class = crate::traffic::current_class();
        if !self.refreshes.spawn(async move {
            let result =
                crate::traffic::scope(class, owned.refresh_serialized(account_id, reason)).await;
            let _ = send.send(result);
        }) {
            return Err(OrchestrationError::ShuttingDown);
        }
        receive
            .await
            .map_err(|_| OrchestrationError::ShuttingDown)?
    }

    async fn refresh_serialized(
        &self,
        account_id: AccountId,
        reason: RefreshReason,
    ) -> OrchestratorResult<(Credentials, u64)> {
        let lock = self.account_lock(account_id);
        let _serialised = lock.lock().await;
        let advisory = match &self.control {
            Some(control) => control.lock(account_id).await?,
            None => None,
        };
        let out = self.refresh_under_lock(account_id, reason).await;
        // database.md §5.2 #3: release the lock explicitly so the session
        // goes back to the pool. Dropping the guard would detach and destroy
        // a connection on every refresh.
        if let Some(guard) = advisory
            && let Err(e) = guard.release().await
        {
            tracing::error!(error = %e, "advisory unlock failed after token refresh; session detached");
        }
        out
    }

    /// The refresh itself; the caller holds both locks.
    async fn refresh_under_lock(
        &self,
        account_id: AccountId,
        reason: RefreshReason,
    ) -> OrchestratorResult<(Credentials, u64)> {
        if let Some(control) = &self.control
            && !control.allowed().await?
        {
            return Err(OrchestrationError::AdmissionDenied);
        }
        self.ensure_usable(account_id).await?;
        self.persist_refresh_refusal(account_id).await?;
        let buffered = self.try_persist_pending(account_id).await?;
        let latest = if let Some((credentials, token_version)) = buffered {
            match &reason {
                RefreshReason::Version(_) => return Ok((credentials, token_version)),
                RefreshReason::Rejected(rejected) => {
                    if credentials.access_token().expose() != rejected.access_token().expose() {
                        return Ok((credentials, token_version));
                    }
                    if self
                        .pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains_key(&account_id)
                    {
                        return Err(OrchestrationError::PersistencePending(account_id));
                    }
                }
            }
            StoredCredentials::new(credentials, token_version)
                .map_err(|e| CredentialStoreError::Backend(Box::new(e)))?
        } else {
            self.store.load(account_id).await?
        };
        // Double check under both locks: only an advanced token_version proves
        // a concurrent winner — an access token can be refused by 115 while
        // still looking unexpired (kicked by a newer login).
        let changed = match reason {
            RefreshReason::Version(expected) => latest.token_version() != expected,
            RefreshReason::Rejected(rejected) => {
                latest.credentials().access_token().expose() != rejected.access_token().expose()
            }
        };
        if changed {
            return Ok(latest.into_parts());
        }
        if latest.token_version() >= i64::MAX as u64 {
            return Err(CredentialStoreError::InvalidVersion(latest.token_version()).into());
        }
        if let Some(until) = self.directory.refresh_cooldown_until(account_id).await?
            && until > OffsetDateTime::now_utc()
        {
            return Err(OrchestrationError::InCooldown {
                until,
                newly_recorded: false,
            });
        }
        let info = self.directory.info(account_id).await?;
        let driver = self
            .drivers
            .get(info.driver_kind())
            .ok_or(OrchestrationError::NoDriver(info.driver_kind()))?;
        if let Some(journal) = &self.journal {
            journal.preflight()?;
        }
        // Outside any transaction: the stateless refresh call.
        let refreshed = match driver.refresh(latest.credentials().refresh_token()).await {
            Ok(t) => t,
            Err(DriverError::Upstream {
                kind: ErrorKind::ReauthRequired,
                code,
                message: _,
            }) => {
                self.directory
                    .set_status(account_id, AccountStatus::ReauthRequired)
                    .await?;
                tracing::error!(account = %account_id, code, "refresh token rejected: account marked REAUTH_REQUIRED");
                return Err(OrchestrationError::AccountUnavailable(account_id));
            }
            Err(DriverError::Upstream {
                kind: ErrorKind::RefreshThrottled,
                ..
            }) => {
                let observed = OffsetDateTime::now_utc();
                // Re-read: if someone else advanced the version, adopt theirs.
                let after = self.store.load(account_id).await?;
                if after.token_version() != latest.token_version() {
                    return Ok(after.into_parts());
                }
                let until = self.record_refresh_refusal(account_id, observed);
                self.persist_refresh_refusal(account_id).await?;
                tracing::warn!(account = %account_id, %until, "refresh throttled with unchanged token_version: cooled down");
                return Err(OrchestrationError::InCooldown {
                    until,
                    newly_recorded: true,
                });
            }
            Err(DriverError::Upstream {
                kind: ErrorKind::AppMisconfigured,
                code,
                message,
            }) => {
                tracing::error!(account = %account_id, code, "115 application misconfigured during refresh; account state left untouched");
                return Err(OrchestrationError::Driver(DriverError::Upstream {
                    code,
                    message: message.clone(),
                    kind: ErrorKind::AppMisconfigured,
                }));
            }
            Err(e) => return Err(OrchestrationError::Driver(e)),
        };
        let now = OffsetDateTime::now_utc();
        // The refresh token's absolute expiry is fixed at first authorization
        // and never extended (Wave 0).
        let fresh = Credentials::new(
            refreshed.access_token.clone(),
            refreshed.refresh_token.clone(),
            now + time::Duration::seconds(i64::try_from(refreshed.expires_in).unwrap_or(7200)),
            latest.credentials().refresh_token_expires_at(),
        )
        .map_err(|e| CredentialStoreError::Backend(Box::new(e)))?;
        // The pair handed back is always coherent with its version: our own
        // fresh pair under the version it was stored at, or — when another
        // writer won the CAS — that winner's pair under the winner's version.
        self.persist(account_id, latest.token_version(), fresh)
            .await
    }

    /// CAS-persist fresh tokens with bounded retries and report the pair to
    /// use together with the `token_version` it is known under. `Applied` is
    /// the stored successor (`expected + 1`); on a persistent DB failure the
    /// pair is buffered in memory (old refresh token already dead) and
    /// reported under `expected`, re-attempted on the next load; on
    /// `VersionConflict` the winner's stored pair is re-read and reported
    /// under the winner's version — never our unsaved pair under a version it
    /// was never stored at.
    async fn persist(
        &self,
        account_id: AccountId,
        expected_version: u64,
        fresh: Credentials,
    ) -> OrchestratorResult<(Credentials, u64)> {
        let pending = PendingPersist::new(expected_version, fresh.clone())?;
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(account_id, pending.clone());
        // No await between receiving the pair, retaining it, and fsync. Caller
        // cancellation cannot interrupt this handoff; process/disk failure
        // before fsync remains an explicit boundary.
        let journal_error = self.save_pending(account_id, &pending).err();
        let mut attempt = 0;
        loop {
            match self
                .store
                .store_refreshed(account_id, expected_version, &fresh)
                .await
            {
                Ok(()) => {
                    self.clear_pending(account_id, &pending)?;
                    vane_core::metrics::token("refreshed");
                    return Ok((fresh, expected_version + 1));
                }
                Err(CredentialStoreError::VersionConflict { .. }) => {
                    vane_core::metrics::token("cas_conflict");
                    // Another writer won the race; its tokens are at least as
                    // new and are what everyone will refresh from.
                    let winner = self.pending_winner(account_id, &pending).await?;
                    return Ok(winner.into_parts());
                }
                Err(CredentialStoreError::NotFound(id)) => {
                    self.clear_pending(account_id, &pending)?;
                    return Err(CredentialStoreError::NotFound(id).into());
                }
                Err(_) => {
                    attempt += 1;
                    tracing::error!(account = %account_id, attempt, "persisting refreshed tokens failed (old refresh token already invalid)");
                    if attempt >= self.cfg.persist_attempts {
                        vane_core::metrics::token("buffered");
                        tracing::error!(account = %account_id, "fresh tokens awaiting database persistence; recovery record retained");
                        if let Some(error) = journal_error {
                            return Err(error.into());
                        }
                        return Ok((fresh, expected_version));
                    }
                    tokio::time::sleep(
                        self.cfg.persist_backoff.saturating_mul(1 << attempt.min(6)),
                    )
                    .await;
                }
            }
        }
    }

    fn save_pending(
        &self,
        id: AccountId,
        pending: &PendingPersist,
    ) -> std::result::Result<(), RecoveryError> {
        if let Some(journal) = &self.journal
            && let Err(error) = journal.save(id, pending)
        {
            tracing::error!(account = %id, "could not save token recovery record; retained in memory, database persistence still attempted");
            return Err(error);
        }
        Ok(())
    }

    fn clear_pending(
        &self,
        id: AccountId,
        pending: &PendingPersist,
    ) -> std::result::Result<(), RecoveryError> {
        if let Some(journal) = &self.journal {
            journal.remove(id, pending)?;
        }
        let mut current = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if current.get(&id) == Some(pending) {
            current.remove(&id);
        }
        Ok(())
    }

    async fn pending_winner(
        &self,
        id: AccountId,
        pending: &PendingPersist,
    ) -> OrchestratorResult<StoredCredentials> {
        match self.store.load(id).await {
            Ok(winner) if winner.token_version() > pending.expected_version => {
                self.clear_pending(id, pending)?;
                Ok(winner)
            }
            Ok(_) => Err(RecoveryError::Invalid.into()),
            Err(CredentialStoreError::NotFound(missing)) => {
                self.clear_pending(id, pending)?;
                Err(CredentialStoreError::NotFound(missing).into())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Re-attempt a buffered persistence; `Some((pair, version))` when a pair
    /// was pending — the stored successor when it landed, the buffered pair
    /// under its original version while the store still refuses it. The
    /// buffer is dropped on `VersionConflict` only after the winner is read.
    /// Every caller holds the account mutex through selection and publication.
    async fn try_persist_pending(
        &self,
        account_id: AccountId,
    ) -> OrchestratorResult<Option<(Credentials, u64)>> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&account_id)
            .cloned();
        let Some(p) = pending else { return Ok(None) };
        if let Some(control) = &self.control
            && !control.allowed().await?
        {
            return Ok(None);
        }

        let journal_error = self.save_pending(account_id, &p).err();
        match self
            .store
            .store_refreshed(account_id, p.expected_version, &p.credentials)
            .await
        {
            Ok(()) => {
                vane_core::metrics::token("refreshed");
                self.clear_pending(account_id, &p)?;
                tracing::info!(account = %account_id, version = p.expected_version + 1, "buffered tokens persisted");
                Ok(Some((p.credentials, p.expected_version + 1)))
            }
            Err(CredentialStoreError::VersionConflict { .. }) => {
                vane_core::metrics::token("cas_conflict");
                let winner = self.pending_winner(account_id, &p).await?;
                Ok(Some(winner.into_parts()))
            }
            Err(CredentialStoreError::NotFound(id)) => {
                self.clear_pending(account_id, &p)?;
                Err(CredentialStoreError::NotFound(id).into())
            }
            Err(_) => {
                // Still cannot persist: keep using the fresh pair from memory
                // under the version it was produced from; no store read.
                if let Some(error) = journal_error {
                    return Err(error.into());
                }
                Ok(Some((p.credentials, p.expected_version)))
            }
        }
    }
}

async fn gated_attempt<T, F, Fut, G, GFut>(
    service: &TokenOrchestrator,
    account: AccountId,
    admission: &G,
    op: &F,
    credentials: Credentials,
) -> OrchestratorResult<std::result::Result<T, DriverError>>
where
    F: Fn(Credentials) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, DriverError>>,
    G: Fn() -> GFut,
    GFut: std::future::Future<Output = bool>,
{
    if !admission().await {
        return Err(OrchestrationError::AdmissionDenied);
    }
    service.ensure_usable(account).await?;
    Ok(op(credentials).await)
}

fn duration(d: Duration) -> time::Duration {
    time::Duration::try_from(d).unwrap_or(time::Duration::seconds(
        i64::try_from(d.as_secs()).unwrap_or(0),
    ))
}
