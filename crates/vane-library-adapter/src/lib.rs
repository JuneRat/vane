//! `vane-library-adapter` — listing, storage and managed-file adapters for Vane library work.
//!
//! Library owns fixed-request admission, completion/recovery qualification,
//! task/file entities and materialization orchestration. This crate supplies
//! bounded listings with page checkpoints, PostgreSQL observations, task locks,
//! write-ahead file effects and POSIX atomic operations under `dirfd`. Explicit
//! repair and delete approval retain their current-ownership checks; low-level
//! execution fixtures are restricted to test hooks. See docs/features.md for the current contracts.
//!
//! Boundaries (AGENTS.md §2): adapts library ports using shared core primitives,
//! db/drivers, cloud access and jobs capacity. Token refresh belongs to cloud:
//! the engine obtains credentials through [`CredentialSource`] and asks it
//! again on `AuthExpired`. No HTTP call is ever issued inside an open
//! database transaction.

pub mod approval;
pub mod deletes;
mod directory;
pub mod error;
pub mod events;
pub mod fsops;
pub mod incremental;
pub mod materialize;
pub mod notify;
pub mod path_trigger;
pub mod pipeline;
pub mod progress;
pub mod quota;
pub mod repair;
pub mod strm_migrate;

use std::{sync::Arc, time::Duration};

use arc_swap::ArcSwap;

use async_trait::async_trait;
use sqlx::PgPool;
use vane_cloud::credentials::{CredentialStore, Credentials};
use vane_core::ids::{AccountId, TaskId};
use vane_db::{LockDomain, PgAdvisoryLockGuard, PgLockManager};
use vane_drivers::DriverRegistry;

pub use approval::{ApprovalReport, ApprovalSelection};
pub use error::{AdapterError, Result};
pub use fsops::{BlockingFs, RootDir};
pub use notify::{Debouncer, RefreshNotifier};
pub use pipeline::{PathRequestAdmission, RunOptions, RunOutcome, RunReport, RunStats};
pub use quota::{
    AcquireError, BreakerState, Channel, Clock, Domain, GovernorConfig, ManualClock, QuotaGovernor,
    SnapshotError, SnapshotSink, SystemClock, domain_of,
};
pub use strm_migrate::{
    StrmMigrationProgress, StrmMigrationReport, StrmMigrationRequest, TaskStrmMigration,
};
use vane_library::names::Classifier;

/// Execution-adapter tunables; request and materialization rules belong to library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeConfig {
    /// Concurrent directory fetches per run (`1..=2`).
    pub max_concurrent_dir_fetches: u8,
    /// Maximum remote directory depth (guards against directory loops).
    pub max_depth: u32,
    /// Per-page timeout for `list_dir`.
    pub page_timeout: Duration,
    /// Page size requested from the driver (drivers clamp to their ceiling).
    pub page_size: u64,
    /// Retries for transient listing failures (backoff doubles each time).
    pub retry_attempts: u32,
    /// Initial backoff between retries.
    pub retry_backoff: Duration,
    /// Cooldown written on HTTP 429.
    pub cooldown: Duration,
    /// Extension whitelists.
    pub classifier: Classifier,
    /// `User-Agent` used for metadata downloads (CDN links are UA-bound).
    pub download_user_agent: String,
    /// Timeout for one metadata download.
    pub download_timeout: Duration,
    /// Delay before media servers are asked to refresh their libraries.
    pub notify_delay: Duration,
    /// How far below the incremental watermark an `INCREMENTAL` run keeps
    /// listing: absorbs late-indexed uploads and clock
    /// skew between Vane and the netdisk (`1 s..=1 h`).
    pub incremental_safety_margin: Duration,
    /// Upper bound on directories a `PATH_TRIGGER` run lists (`1..=10 000`);
    /// beyond it the subtree is truncated and the rest left to the next scan.
    pub path_trigger_max_dirs: u32,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            max_concurrent_dir_fetches: 1,
            max_depth: 64,
            page_timeout: Duration::from_secs(60),
            page_size: 1000,
            retry_attempts: 3,
            retry_backoff: Duration::from_secs(1),
            cooldown: Duration::from_secs(30 * 60),
            classifier: Classifier::new(
                exts(vane_core::config::DEFAULT_VIDEO_EXTS),
                exts(vane_core::config::DEFAULT_SUBTITLE_EXTS),
                exts(vane_core::config::DEFAULT_IMAGE_EXTS),
                vane_core::ids::Ext::new("nfo").unwrap_or_default(),
            ),
            download_user_agent: "vane-library-adapter/0.1 (+https://github.com/vane)".to_owned(),
            download_timeout: Duration::from_secs(60),
            notify_delay: Duration::from_secs(45),
            incremental_safety_margin: Duration::from_secs(10 * 60),
            path_trigger_max_dirs: 256,
        }
    }
}

fn exts(raw: &[&str]) -> Vec<vane_core::ids::Ext> {
    raw.iter()
        .filter_map(|e| vane_core::ids::Ext::new(e).ok())
        .collect()
}

impl RuntimeConfig {
    /// Clamp the fields with documented ranges.
    #[must_use]
    pub fn normalized(self) -> Self {
        Self {
            max_concurrent_dir_fetches: self.max_concurrent_dir_fetches.clamp(1, 2),
            page_size: self.page_size.clamp(1, 1000),
            retry_attempts: self.retry_attempts.min(10),
            incremental_safety_margin: self
                .incremental_safety_margin
                .clamp(Duration::from_secs(1), Duration::from_secs(60 * 60)),
            path_trigger_max_dirs: self.path_trigger_max_dirs.clamp(1, 10_000),
            ..self
        }
    }
}

/// Source of account credentials. The composition root adapts the shared cloud
/// orchestration behind this. Every attempt asks after quota admission, and
/// again after `AuthExpired`; a run must not cache a credential pair.
#[async_trait]
pub trait CredentialSource: Send + Sync {
    /// Current usable token pair for `account_id` (implementations may refresh
    /// first). Production sources also reject unavailable accounts.
    async fn load(&self, account_id: AccountId) -> Result<Credentials>;

    /// The pair last returned by `load` was refused with `AuthExpired`
    /// although it looked valid (kicked by a newer login, clock skew): refresh
    /// *that* pair and return its successor. Called once per failed request —
    /// never budgeted per run, so a scan longer than the token's lifetime
    /// simply refreshes again. A source without refresh logic answers `load`.
    async fn refresh_rejected(
        &self,
        account_id: AccountId,
        rejected: &Credentials,
    ) -> Result<Credentials> {
        let _ = rejected;
        self.load(account_id).await
    }

    /// The refresh token is dead (`ReauthRequired`): flag the account so the
    /// scheduler and every caller stop retrying until it is re-authorised.
    /// A source without an account directory has nothing to mark.
    async fn mark_reauth_required(&self, account_id: AccountId) -> Result<()> {
        let _ = account_id;
        Ok(())
    }
}

/// Credential source backed by a `CredentialStore` with no refresh logic.
pub struct StoreCredentialSource {
    store: Arc<dyn CredentialStore>,
}

impl StoreCredentialSource {
    /// Wrap a store.
    #[must_use]
    pub fn new(store: Arc<dyn CredentialStore>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl CredentialSource for StoreCredentialSource {
    async fn load(&self, account_id: AccountId) -> Result<Credentials> {
        self.store
            .load(account_id)
            .await
            .map(|s| s.into_credentials())
            .map_err(|e| AdapterError::Credentials(e.to_string()))
    }
}

/// Downloads a metadata object from a UA-bound CDN URL.
#[async_trait]
pub trait Fetcher: Send + Sync {
    /// GET `url` sending exactly `user_agent`; at most `max_bytes` are buffered.
    async fn fetch(&self, url: &str, user_agent: &str, max_bytes: u64) -> Result<Vec<u8>>;
}

/// `reqwest`-based [`Fetcher`]: rustls, redirects disabled, hard timeout,
/// size-capped streaming.
pub struct HttpFetcher {
    client: reqwest::Client,
    traffic: vane_drivers::traffic::Gate,
}

impl HttpFetcher {
    pub fn with_traffic(self, traffic: Arc<vane_drivers::traffic::Traffic>) -> Self {
        self.traffic.install(traffic);
        self
    }

    /// Build the client (`redirect::Policy::none()`: CDN URLs are final).
    pub fn new(timeout: Duration) -> Result<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(timeout)
            .build()
            .map_err(|e| AdapterError::Credentials(format!("building HTTP client: {e}")))?;
        Ok(Self {
            client,
            traffic: Default::default(),
        })
    }
}

#[async_trait]
impl Fetcher for HttpFetcher {
    async fn fetch(&self, url: &str, user_agent: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let _permit = self
            .traffic
            .acquire(vane_drivers::traffic::Lane::Content)
            .await
            .map_err(|_| AdapterError::Credentials("cloud request admission unavailable".into()))?;
        let mut resp = self
            .client
            .get(url)
            .header(reqwest::header::USER_AGENT, user_agent)
            .send()
            .await
            .map_err(|e| AdapterError::Credentials(format!("download: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AdapterError::Credentials(format!(
                "download failed with HTTP {}",
                status.as_u16()
            )));
        }
        if resp.content_length().is_some_and(|len| len > max_bytes) {
            return Err(AdapterError::Credentials(
                "download exceeds size cap".into(),
            ));
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| AdapterError::Credentials(format!("download: {e}")))?
        {
            if body.len() as u64 + chunk.len() as u64 > max_bytes {
                return Err(AdapterError::Credentials(
                    "download exceeds size cap".into(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

/// Hot-reloadable engine policy: tunables plus the `.strm` bases. Swapped
/// lock-free by [`LibraryRuntime::set_policy`] on `SIGHUP`; a run in flight keeps
/// the snapshot it started with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncPolicy {
    /// Tunables.
    pub config: RuntimeConfig,
    /// Canonical `.strm` base.
    pub internal_base: vane_core::strm::InternalBase,
    /// Historical bases still accepted by the adoption fingerprint.
    pub internal_base_aliases: Vec<vane_core::strm::InternalBase>,
}

/// Shared execution adapter for library requests and managed-file operations.
/// Cheap to clone behind an `Arc`; one instance serves every task.
pub struct LibraryRuntime {
    /// Shared bounded sync execution capacity, acquired before any session lock.
    pub capacity: Arc<vane_jobs::capacity::Capacity>,
    /// Database.
    pub pool: PgPool,
    /// Shared process-wide admission for session locks.
    pub locks: PgLockManager,
    /// Drivers by kind.
    pub drivers: DriverRegistry,
    /// Credential source (refresh orchestration lives behind it).
    pub creds: Arc<dyn CredentialSource>,
    /// Three-channel quota governor and dual-domain breakers, shared with
    /// the playback resolver through the shared cloud capability.
    pub governor: Arc<QuotaGovernor>,
    /// Bounded blocking worker for disk operations performed by sync runs.
    pub blocking_fs: BlockingFs,
    /// Metadata downloader.
    pub fetcher: Arc<dyn Fetcher>,
    /// Current policy snapshot.
    pub policy: ArcSwap<SyncPolicy>,
    /// Optional debounced library-refresh scheduler.
    pub notifier: Option<Arc<Debouncer>>,
}

impl std::fmt::Debug for LibraryRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryRuntime")
            .field("policy", &self.policy.load())
            .finish_non_exhaustive()
    }
}

impl LibraryRuntime {
    /// Check only the selected output. Re-read the mount under the task lock
    /// and retain that lock in the bounded worker even if the caller leaves.
    pub async fn probe_output(
        &self,
        id: TaskId,
        expected_root: &str,
    ) -> Result<fsops::OutputProbe> {
        use fsops::{OutputProbe, ProbeStep};
        let Some(guard) = self
            .locks
            .try_acquire(LockDomain::SyncTask, id.as_uuid())
            .await?
        else {
            return Ok(OutputProbe::Busy);
        };
        fsops::with_task_lock(guard, async {
            let current = vane_db::repos::sync_tasks::get(&self.pool, id)
                .await?
                .ok_or(AdapterError::TaskNotFound(id))?;
            if current.retired_at().is_some() || current.local_root().as_str() != expected_root {
                return Ok(OutputProbe::Changed);
            }
            let Some(expected_identity) =
                vane_db::repos::sync_tasks::root_identity(&self.pool, id, expected_root).await?
            else {
                return Ok(OutputProbe::Changed);
            };
            let path = current.local_root().as_str().to_owned();
            Ok(self
                .blocking_fs
                .run(move || Ok(fsops::probe_root(&path, expected_identity)))
                .await
                .unwrap_or_else(|_| OutputProbe::failed(ProbeStep::Worker)))
        })
        .await
    }

    /// Check both the opened directory and its current name against the
    /// admitted identity. Never fall back to observing an unknown root.
    pub async fn open_task_root(&self, id: TaskId, path: &str) -> Result<RootDir> {
        let conflict = || {
            AdapterError::LocalOwnershipConflict(format!(
                "sync task {id} needs local root verification"
            ))
        };
        let expected = vane_db::repos::sync_tasks::root_identity(&self.pool, id, path)
            .await?
            .ok_or_else(conflict)?;
        let path = path.to_owned();
        let diagnostic_path = path.clone();
        #[cfg(feature = "test-hooks")]
        let hook = self.blocking_fs.root_open_hook.clone();
        self.blocking_fs
            .run(move || {
                let root = RootDir::open(&path)?;
                #[cfg(feature = "test-hooks")]
                if let Some(hook) = hook {
                    hook(&path);
                }
                Ok(root.ensure_identity(expected).ok().map(|()| root))
            })
            .await
            .map_err(|error| AdapterError::LocalRootUnavailable(diagnostic_path, error))?
            .ok_or_else(conflict)
    }

    /// Read a no-follow root identity and recheck its configured name on one
    /// bounded filesystem worker; a replaced or inaccessible root is refused.
    pub async fn observe_root_identity(&self, path: &str) -> Result<(u64, u64)> {
        let path = path.to_owned();
        let diagnostic_path = path.clone();
        self.blocking_fs
            .run(move || RootDir::open(&path)?.observed_identity())
            .await
            .map_err(|error| AdapterError::LocalRootUnavailable(diagnostic_path, error))
    }

    /// Current policy snapshot.
    #[must_use]
    pub fn policy(&self) -> Arc<SyncPolicy> {
        self.policy.load_full()
    }

    /// Configuration fingerprint shared by request admission and cleanup.
    pub fn library_revision(&self) -> String {
        vane_library::cleanup::policy_revision(&self.policy())
    }

    /// Swap the policy (`SIGHUP`): classifier whitelist, bases and tunables
    /// apply to runs started afterwards.
    pub fn set_policy(&self, policy: SyncPolicy) {
        self.policy.store(Arc::new(policy));
    }
}

/// Startup reconciliation summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct ReconcileReport {
    /// `RUNNING` rows turned into `PAUSED_COOLDOWN` (had a checkpoint).
    pub paused: u64,
    /// `RUNNING` rows turned into `ABORTED_ERROR`.
    pub aborted: u64,
    /// Orphaned `sync_run_items` rows deleted.
    pub orphan_staging: u64,
}

/// Startup storage reconciliation: archive stale `RUNNING` runs, preserve
/// the original identity of every paused run and drop terminal staging.
/// Must run before the scheduler starts.
pub async fn reconcile_startup(
    pool: &PgPool,
    locks: &PgLockManager,
    reason: &str,
) -> Result<ReconcileReport> {
    let (paused, aborted) =
        vane_db::repos::sync_runs::reconcile_stale_running(pool, locks, reason).await?;
    let orphan_staging = vane_db::repos::sync_runs::purge_orphan_staging(pool).await?;
    Ok(ReconcileReport {
        paused,
        aborted,
        orphan_staging,
    })
}

/// Acquire the task-level advisory lock shared by sync runs, delete approvals
/// and task management changes (database.md §5.2). The guard must be
/// explicitly `unlock()`ed on the happy path; drop detaches the session.
pub(crate) async fn lock_task(
    locks: &PgLockManager,
    task_id: TaskId,
) -> Result<PgAdvisoryLockGuard> {
    Ok(locks
        .acquire(LockDomain::SyncTask, task_id.as_uuid())
        .await?)
}
