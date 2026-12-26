//! Composition root (architecture.md §1.1, §7): bootstrap order, hot reload,
//! routing-table assembly, the run registry and graceful shutdown.
//!
//! Bootstrap: static config → master key (warnings logged, never the key) →
//! pool + migrations + `assert_server_capabilities` (PG 15+) →
//! `vane_library_adapter::reconcile_startup` → drivers → rate limiters → engine,
//! resolver and proxy state → routing table from the database.
//!
//! `SIGHUP` re-runs the config loader (CLI > env > TOML > defaults) and swaps
//! the static policy into every component lock-free; bootstrap-only fields
//! (listeners, database, master key) are reported as "restart required".

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

pub use vane_jobs::{RunRegistry, join_until};

use arc_swap::ArcSwap;
use sqlx::PgPool;
use time::OffsetDateTime;
use vane_core::{
    config::{ConfigError, ConfigLayer, EnvSource, StaticConfig},
    crypto::{CryptoError, MasterKey, load_existing_master_key, resolve_master_key},
    ids::TaskId,
    path::{LocalRoot, normalize_local_root},
};
use vane_db::{
    DbError,
    repos::{media_servers, route_config, settings, sync_tasks},
    rows::SyncRunRow,
};
use vane_drivers::{DriverError, DriverRegistry, Open115Driver};
use vane_library_adapter::{
    AdapterError, CredentialSource, Debouncer, HttpFetcher, LibraryRuntime, QuotaGovernor,
    SyncPolicy, SystemClock,
};
use vane_proxy::{MediaServerRoute, ProxyConfig, ProxyState, ServerTable};

use vane_db::PgCredentialStore;

use crate::{
    DirectLinkResolver, OrchestratorConfig, PgAccountDirectory, PgManagedLookup, ResolverConfig,
    ServerError, TokenOrchestrator, WebhookLimiter, auth_sessions::AuthSessions,
};

/// Everything `SIGHUP` needs to re-run the loader that produced the running
/// configuration.
pub struct ReloadSource {
    /// CLI overrides (fixed for the process lifetime).
    pub cli: ConfigLayer,
    /// Environment reader (`SystemEnv` in production, a map in tests).
    pub env: Box<dyn EnvSource + Send + Sync>,
    /// Default TOML probe paths.
    pub default_paths: Vec<&'static str>,
}

#[derive(Default)]
struct RouteRetryState {
    requested_epoch: AtomicU64,
    scheduled: AtomicBool,
    enabled: AtomicBool,
}

/// The running application shared by every listener.
pub struct App {
    pub(crate) background: crate::background::Background,
    pub(crate) traffic: Arc<vane_drivers::traffic::Traffic>,
    recovery_lease: Mutex<Option<vane_db::repos::recovery::RuntimeLease>>,
    /// Static configuration; swapped by [`App::reload_config`].
    pub cfg: ArcSwap<StaticConfig>,
    /// Persisted operator overrides and the unchanged startup fallback.
    pub operator: crate::operator::Runtime,
    pub browser_sessions: Arc<crate::browser_sessions::BrowserSessions>,
    /// Reload inputs.
    pub source: ReloadSource,
    /// Database.
    pub pool: PgPool,
    /// Shared bounded advisory-lock admission, independent of query sessions.
    pub locks: vane_db::PgLockManager,
    /// Reused bounded HTTP transport for administrator probes.
    pub(crate) admin_http: reqwest::Client,
    /// Master key.
    pub key: Arc<MasterKey>,
    /// Concrete 115 adapter (device flow is not part of `StorageDriver`).
    pub open115: Arc<Open115Driver>,
    /// Drivers by kind.
    pub drivers: DriverRegistry,
    /// Three-channel quota governor + dual-domain breakers, shared by the
    /// sync engine and the link resolver (§5.3). Admin API quota changes go
    /// straight in; ordinary snapshots flush to `account_quota_states` every
    /// 30 seconds, independently of cooldown persistence.
    pub governor: Arc<QuotaGovernor>,
    pub(crate) tokens: Arc<TokenOrchestrator>,
    /// Shared upstream quota, retry, auth recovery and cooldown service.
    pub(crate) upstream: crate::upstream::UpstreamCalls,
    /// Stop signal + handle of the snapshot flush loop.
    quota_flush: Mutex<
        Option<(
            tokio::sync::watch::Sender<bool>,
            tokio::task::JoinHandle<()>,
        )>,
    >,
    operator_reload: Mutex<
        Option<(
            tokio::sync::watch::Sender<bool>,
            tokio::task::JoinHandle<()>,
        )>,
    >,
    pub(crate) refresh_signal: Arc<tokio::sync::Notify>,
    pub(crate) prewarm_signal: Arc<tokio::sync::Notify>,
    pub(crate) library_worker: Mutex<Option<vane_jobs::Worker>>,
    pub(crate) refresh_worker: Mutex<Option<crate::media::RefreshWorker>>,
    /// Sync engine.
    pub engine: Arc<LibraryRuntime>,
    /// Link resolver.
    pub resolver: Arc<DirectLinkResolver>,
    /// Reverse-proxy state.
    pub proxy: Arc<ProxyState>,
    /// Recent sanitized service and playback logs, never persisted to the DB.
    pub logs: Arc<crate::logs::LogStore>,
    pub(crate) organizer_drafts:
        moka::future::Cache<uuid::Uuid, (uuid::Uuid, Arc<vane_organizer::OrganizerPlan>)>,
    pub(crate) organizing: crate::organizer_execution::ActiveAccounts,
    pub(crate) profiles: crate::admin::profiles::Profiles,
    pub(crate) offline_quotas: crate::admin::offline_quota::Quotas,
    pub(crate) offline_tasks: crate::admin::offline_tasks::Tasks,
    pub(crate) strm_migration: crate::admin::settings::StrmMigrationJobs,
    /// Debounced library refresh.
    pub notifier: Arc<Debouncer>,
    /// Shared background media transport and admission.
    pub media_control: Arc<vane_media::http::MediaClient>,
    alerts: vane_alerts::AlertWorker,
    /// Device-code sessions.
    pub sessions: Arc<AuthSessions>,
    pub combined_auth: crate::combined_auth::Sessions,
    pub events: Arc<crate::events::EventService>,
    pub web115: Arc<vane_drivers::drive115::web::WebClient>,
    /// Background runs.
    pub runs: Arc<RunRegistry>,
    route_retry: Arc<RouteRetryState>,
    /// Entry rate limit of task-scoped library requests; shared by every
    /// router built over this process.
    pub webhook_limiter: Arc<WebhookLimiter>,
    /// Process start.
    pub started_at: OffsetDateTime,
}

/// Bootstrap failures.
#[derive(Debug, thiserror::Error)]
pub enum BootError {
    #[error("media refresh dispatcher unavailable")]
    MediaDispatch,
    #[error(transparent)]
    MediaControl(#[from] vane_media::control::ControlError),
    #[error(transparent)]
    TokenRecovery(#[from] crate::token::OrchestrationError),
    /// Configuration.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// Master key resolution.
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error("could not build operator alert HTTP client")]
    AlertClient,
    #[error("could not build 115 web client")]
    Web115Client,
    #[error("could not build administrator HTTP client")]
    AdminClient,
    /// Database.
    #[error(transparent)]
    Db(#[from] DbError),
    /// Driver construction.
    #[error(transparent)]
    Driver(#[from] DriverError),
    /// Sync engine (boxed: the error is large and the variant is rare).
    #[error(transparent)]
    Sync(Box<AdapterError>),
    /// Server component.
    #[error(transparent)]
    Server(#[from] ServerError),
    /// Reverse-proxy state could not be built.
    #[error(transparent)]
    Proxy(#[from] vane_proxy::ProxyInitError),
}

impl From<AdapterError> for BootError {
    fn from(e: AdapterError) -> Self {
        Self::Sync(Box::new(e))
    }
}

/// Injectable drivers for bootstrap (tests point 115 at wiremock and replace
/// the `StorageDriver` used for listings/links).
pub struct BootstrapDeps {
    /// Concrete 115 adapter (device flow).
    pub open115: Arc<Open115Driver>,
    /// Registered after the 115 adapter, overriding it per driver kind.
    pub storage_overrides: Vec<Arc<dyn vane_drivers::StorageDriver>>,
    /// Optional protocol service injection before background workers start.
    pub web115: Option<Arc<vane_drivers::drive115::web::WebClient>>,
    pub combined_auth: Option<crate::combined_auth::Sessions>,
    pub browser_sessions: Option<Arc<crate::browser_sessions::BrowserSessions>>,
}

impl App {
    /// Production bootstrap: official 115 hosts, no overrides.
    pub async fn bootstrap(
        cfg: StaticConfig,
        source: ReloadSource,
    ) -> Result<Arc<Self>, BootError> {
        let logs = crate::logs::LogStore::new(cfg.node_id.clone());
        Self::bootstrap_with_logs(cfg, source, logs).await
    }

    /// Use the collector installed before bootstrap so startup events are retained.
    pub async fn bootstrap_with_logs(
        cfg: StaticConfig,
        source: ReloadSource,
        logs: Arc<crate::logs::LogStore>,
    ) -> Result<Arc<Self>, BootError> {
        Self::bootstrap_inner(
            cfg,
            source,
            BootstrapDeps {
                open115: Arc::new(Open115Driver::new()?),
                storage_overrides: Vec::new(),
                web115: None,
                combined_auth: None,
                browser_sessions: None,
            },
            logs,
            None,
        )
        .await
    }

    /// Bootstrap with injectable drivers.
    pub async fn bootstrap_with(
        cfg: StaticConfig,
        source: ReloadSource,
        deps: BootstrapDeps,
    ) -> Result<Arc<Self>, BootError> {
        let logs = crate::logs::LogStore::new(cfg.node_id.clone());
        Self::bootstrap_inner(cfg, source, deps, logs, None).await
    }

    /// Keep the real assembly while controlling quota waits in regression tests.
    #[cfg(feature = "test-hooks")]
    pub async fn bootstrap_with_clock(
        cfg: StaticConfig,
        source: ReloadSource,
        deps: BootstrapDeps,
        clock: Arc<dyn vane_cloud::quota::Clock>,
    ) -> Result<Arc<Self>, BootError> {
        let logs = crate::logs::LogStore::new(cfg.node_id.clone());
        Self::bootstrap_inner(
            cfg,
            source,
            deps,
            logs,
            Some(Arc::new(QuotaGovernor::new(clock))),
        )
        .await
    }

    async fn bootstrap_inner(
        cfg: StaticConfig,
        source: ReloadSource,
        deps: BootstrapDeps,
        logs: Arc<crate::logs::LogStore>,
        governor: Option<Arc<QuotaGovernor>>,
    ) -> Result<Arc<Self>, BootError> {
        let BootstrapDeps {
            open115,
            storage_overrides,
            web115,
            combined_auth,
            browser_sessions,
        } = deps;

        let pool = vane_db::pool::connect_runtime(cfg.database_url.expose()).await?;
        let recovery_lease = vane_db::repos::recovery::RuntimeLease::acquire(&pool).await?;
        let (major, minor) = vane_db::pool::assert_server_capabilities(&pool).await?;
        vane_db::migrate(&pool).await?;
        let bound = vane_db::repos::recovery::master_key_bound(&pool).await?;
        let key = if bound {
            let key = load_existing_master_key(&cfg.data_dir)?;
            vane_db::repos::recovery::verify_master_key(&pool, &key).await?;
            key
        } else {
            let (key, generated) = resolve_master_key(&cfg.data_dir)?;
            if generated {
                tracing::warn!("generated master.key; back up the data directory");
            }
            vane_db::repos::recovery::bind_master_key(&pool, &key).await?;
            key
        };
        let key = Arc::new(key);
        tracing::info!("master key ready");
        tracing::info!(major, minor, "PostgreSQL ready, migrations applied");

        let locks = vane_db::PgLockManager::new(&pool);
        let reconcile = if vane_db::repos::recovery::allowed(&pool).await? {
            vane_library_adapter::reconcile_startup(&pool, &locks, "process restart").await?
        } else {
            vane_library_adapter::ReconcileReport::default()
        };
        if reconcile.paused + reconcile.aborted + reconcile.orphan_staging > 0 {
            tracing::info!(?reconcile, "startup reconciliation of sync runs");
        }

        let mut drivers = DriverRegistry::empty();
        drivers.register(Arc::clone(&open115) as Arc<dyn vane_drivers::StorageDriver>);
        for d in storage_overrides {
            drivers.register(d);
        }
        let governor =
            governor.unwrap_or_else(|| Arc::new(QuotaGovernor::new(SystemClock::shared())));
        let (revision, table, overrides) = load_server_snapshot(&pool, &key).await?;
        let operator = crate::operator::Runtime::new(cfg.clone());
        let cfg = overrides.effective(&cfg);
        operator.overrides.store(Arc::new(overrides));

        let background = crate::background::Background::new(cfg.resources);
        let traffic = vane_drivers::traffic::Traffic::new(cfg.resources);
        governor.set_traffic(traffic.clone());
        open115.set_traffic(traffic.clone());
        let events = Arc::new(crate::events::EventService::default());
        let web115 = match web115 {
            Some(client) => client,
            None => Arc::new(
                vane_drivers::drive115::web::WebClient::new()
                    .map_err(|_| BootError::Web115Client)?,
            ),
        };
        web115.set_traffic(traffic.clone());
        let media_control = Arc::new(vane_media::http::MediaClient::new()?);
        let refresh_signal = Arc::new(tokio::sync::Notify::new());
        let notifier = Debouncer::new(
            Duration::from_secs(45),
            Arc::new(crate::media::MediaLibraryNotifier::new(
                pool.clone(),
                refresh_signal.clone(),
            )),
        );
        // One refresh orchestrator serves both the sync engine and the resolver.
        let account_directory: Arc<dyn crate::AccountDirectory> =
            Arc::new(PgAccountDirectory::new(pool.clone()));
        let orchestrator = Arc::new(
            TokenOrchestrator::new(
                Arc::new(PgCredentialStore::new(pool.clone(), Arc::clone(&key))),
                drivers.clone(),
                Arc::clone(&account_directory),
                Some(locks.clone()),
                Arc::clone(&governor),
                OrchestratorConfig::default(),
            )
            .with_admission(pool.clone()),
        );
        let upstream = crate::upstream::UpstreamCalls::new(
            Arc::clone(&account_directory),
            orchestrator.service(),
        );
        let engine = Arc::new(LibraryRuntime {
            creds: orchestrator.clone() as Arc<dyn CredentialSource>,
            fetcher: Arc::new(
                HttpFetcher::new(Duration::from_secs(60))?.with_traffic(traffic.clone()),
            ),
            capacity: background.sync.clone(),
            governor: Arc::clone(&governor),
            blocking_fs: vane_library_adapter::BlockingFs::default(),
            policy: ArcSwap::from_pointee(sync_policy(&cfg)),
            notifier: Some(Arc::clone(&notifier)),
            pool: pool.clone(),
            locks: locks.clone(),
            drivers: drivers.clone(),
        });
        let resolver = Arc::new(DirectLinkResolver::new(
            Arc::new(PgManagedLookup::new(pool.clone())),
            Arc::new(PgAccountDirectory::new(pool.clone())),
            orchestrator.clone(),
            drivers.clone(),
            ResolverConfig::default(),
        )?);
        let proxy = Arc::new(ProxyState::new_versioned(
            proxy_config(&cfg),
            table,
            resolver.clone(),
            revision,
        )?);
        let alerts = vane_alerts::AlertWorker::spawn(pool.clone(), &cfg)
            .map_err(|_| BootError::AlertClient)?;
        let admin_http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| BootError::AdminClient)?;
        let app = Arc::new(Self {
            background,
            traffic,
            recovery_lease: Mutex::new(Some(recovery_lease)),
            logs,
            organizer_drafts: moka::future::Cache::builder()
                .max_capacity(8)
                .eviction_policy(moka::policy::EvictionPolicy::lru())
                .time_to_live(Duration::from_secs(15 * 60))
                .build(),
            organizing: Default::default(),
            profiles: crate::admin::profiles::Profiles::default(),
            offline_quotas: crate::admin::offline_quota::Quotas::default(),
            offline_tasks: crate::admin::offline_tasks::Tasks::default(),
            strm_migration: crate::admin::settings::StrmMigrationJobs::default(),
            admin_http,
            cfg: ArcSwap::from_pointee(cfg),
            operator,
            browser_sessions: browser_sessions.unwrap_or_else(|| Arc::new(Default::default())),
            source,
            pool,
            locks,
            key,
            open115,
            drivers,
            governor,
            tokens: orchestrator,
            upstream,
            quota_flush: Mutex::new(None),
            operator_reload: Mutex::new(None),
            refresh_signal,
            prewarm_signal: Arc::default(),
            library_worker: Mutex::new(None),
            refresh_worker: Mutex::new(None),
            engine,
            resolver,
            proxy,
            notifier,
            media_control,
            sessions: Arc::new(AuthSessions::new(Duration::from_secs(10 * 60))),
            combined_auth: combined_auth.unwrap_or_default(),
            events,
            web115,
            runs: Arc::new(RunRegistry::default()),
            route_retry: Arc::new(RouteRetryState::default()),
            webhook_limiter: Arc::new(WebhookLimiter::default()),
            alerts,
            started_at: OffsetDateTime::now_utc(),
        });
        app.route_retry.enabled.store(true, Ordering::SeqCst);
        app.start_quota_flush(app.pool.clone());
        app.start_operator_reload();
        *app.library_worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(
            vane_jobs::Worker::spawn(Arc::new(crate::library::Source(Arc::downgrade(&app)))),
        );
        *app.refresh_worker.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(crate::media::RefreshWorker::spawn(&app).map_err(|_| BootError::MediaDispatch)?);
        Ok(app)
    }

    /// Persist dirty snapshots every 30 seconds and retry unconfirmed protection
    /// writes independently every two seconds. Incident deadlines are still
    /// written eagerly by their owners, without renewing or shortening them.
    fn start_quota_flush(&self, pool: sqlx::PgPool) {
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let governor = Arc::clone(&self.governor);
        let tokens = Arc::clone(&self.tokens);
        let sink = PgAccountDirectory::new(pool);
        let handle = tokio::spawn(async move {
            crate::quota_flush::run(
                stopped,
                || async {
                    tokens.persist_refresh_refusals().await;
                    let _ = governor.flush_cooldowns(&sink).await;
                },
                || async {
                    let _ = governor.flush(&sink).await;
                },
            )
            .await;
        });
        if let Ok(mut slot) = self.quota_flush.lock() {
            *slot = Some((stop, handle));
        }
    }

    /// Current static configuration.
    #[must_use]
    pub fn cfg(&self) -> Arc<StaticConfig> {
        self.cfg.load_full()
    }

    /// Rebuild the routing table from `media_servers` / `task_media_servers` /
    /// Enqueue an optional daily summary after a sync run completes with changes.
    pub(crate) fn wake_library(&self) {
        if let Some(worker) = self
            .library_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            worker.wake();
        }
    }

    pub(crate) fn notify_sync_completed(&self, notice: vane_alerts::SyncCompletedNotice) {
        self.alerts.notify_sync_completed(notice);
    }

    /// Enqueue an optional daily summary after a live organizer execution completes.
    pub(crate) fn notify_organizer_completed(&self, notice: vane_alerts::OrganizerCompletedNotice) {
        self.alerts.notify_organizer_completed(notice);
    }

    /// `sync_tasks` and swap it in without blocking requests. Called after any
    /// Admin API write and at startup.
    pub async fn reload_servers(self: &Arc<Self>) -> Result<usize, ServerError> {
        match load_server_snapshot(&self.pool, &self.key).await {
            Ok((revision, table, overrides)) => {
                let n = table.servers().len();
                self.publish_runtime(revision, table, overrides);
                Ok(n)
            }
            Err(e) => {
                self.schedule_route_retry();
                Err(e)
            }
        }
    }

    fn publish_runtime(
        &self,
        revision: u64,
        table: ServerTable,
        overrides: crate::operator::Overrides,
    ) {
        let _gate = self.operator.gate.lock().unwrap_or_else(|e| e.into_inner());
        let cfg = Arc::new(overrides.effective(&self.operator.startup()));
        if !self
            .proxy
            .set_snapshot_versioned(proxy_config(&cfg), table, revision)
        {
            return;
        }
        self.engine.set_policy(sync_policy(&cfg));
        self.background.configure(cfg.resources);
        self.traffic.configure(cfg.resources);
        self.alerts.configure(&cfg);
        self.operator.overrides.store(Arc::new(overrides));
        self.cfg.store(cfg);
    }

    fn start_operator_reload(self: &Arc<Self>) {
        // Local saves publish immediately. Split nodes retain fast convergence.
        let interval = match self.cfg().role {
            vane_core::node::NodeRole::All => Duration::from_secs(30),
            _ => Duration::from_secs(5),
        };
        let weak = Arc::downgrade(self);
        let (stop, mut changes) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    changed = changes.changed() => if changed.is_err() || *changes.borrow() { break; },
                    () = tokio::time::sleep(interval) => {
                        let Some(app) = weak.upgrade() else { break; };
                        let current: Result<i64, _> = sqlx::query_scalar("SELECT revision FROM route_config_state WHERE singleton = TRUE").fetch_one(&app.pool).await;
                        if current.is_ok_and(|revision| u64::try_from(revision).ok() != Some(app.proxy.snapshot().config_revision))
                            && let Err(error) = app.reload_servers().await {
                            tracing::warn!(error = %error, "operator policy refresh deferred");
                        }
                    }
                }
            }
        });
        *self
            .operator_reload
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((stop, handle));
    }

    fn schedule_route_retry(self: &Arc<Self>) {
        if !self.route_retry.enabled.load(Ordering::SeqCst) {
            return;
        }
        self.route_retry
            .requested_epoch
            .fetch_add(1, Ordering::SeqCst);
        if self
            .route_retry
            .scheduled
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let retry = Arc::clone(&self.route_retry);
        if !self.runs.spawn(async move {
            loop {
                if !retry.enabled.load(Ordering::SeqCst) {
                    retry.scheduled.store(false, Ordering::SeqCst);
                    break;
                }
                let Some(app) = weak.upgrade() else {
                    break;
                };
                let epoch = retry.requested_epoch.load(Ordering::SeqCst);
                match load_server_snapshot(&app.pool, &app.key).await {
                    Ok((revision, table, overrides)) => {
                        app.publish_runtime(revision, table, overrides);
                        if epoch == retry.requested_epoch.load(Ordering::SeqCst) {
                            retry.scheduled.store(false, Ordering::SeqCst);
                            if epoch == retry.requested_epoch.load(Ordering::SeqCst) {
                                break;
                            }
                            if retry
                                .scheduled
                                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "routing snapshot refresh failed; retrying");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }
        }) {
            self.route_retry.scheduled.store(false, Ordering::SeqCst);
        }
    }

    /// Re-run the configuration loader and apply the static policy live.
    /// Returns the new configuration; listen addresses, the database URL, the
    /// data directory and the master key only take effect after a restart.
    pub fn reload_config(&self) -> Result<Arc<StaticConfig>, ConfigError> {
        let startup = StaticConfig::load_with_for_role(
            &self.source.cli,
            self.source.env.as_ref(),
            &self.source.default_paths,
            self.cfg().role,
        )?;
        let _gate = self.operator.gate.lock().unwrap_or_else(|e| e.into_inner());
        let new = Arc::new(self.operator.overrides.load().effective(&startup));
        if new.admin_token != self.cfg().admin_token {
            self.browser_sessions.revoke_all();
        }
        self.proxy.set_config(proxy_config(&new));
        self.engine.set_policy(sync_policy(&new));
        self.background.configure(new.resources);
        self.traffic.configure(new.resources);
        self.alerts.configure(&new);
        self.operator.startup.store(Arc::new(startup));
        self.cfg.store(Arc::clone(&new));
        Ok(new)
    }

    /// Dedicated listen ports of media servers (other than the main proxy).
    #[must_use]
    pub fn extra_listen_ports(&self) -> Vec<u16> {
        let main = self.cfg().proxy_listen.port();
        let mut ports: Vec<u16> = self
            .proxy
            .servers()
            .servers()
            .iter()
            .filter_map(|s| s.listen_port)
            .filter(|p| *p != main)
            .collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    /// Close admission before signalling listeners and background producers.
    pub fn begin_shutdown(&self) {
        self.background.close();
        self.traffic.close();
        self.runs.close();
        if let Some(worker) = self
            .library_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            worker.stop();
        }
        self.resolver.close_fetches();
        self.tokens.close_refreshes();
        self.route_retry.enabled.store(false, Ordering::SeqCst);
        self.combined_auth.shutdown();
        self.browser_sessions.close();
        self.alerts.stop();
        if let Some((stop, _)) = self
            .operator_reload
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = stop.send(true);
        }
        self.notifier.shutdown();
        if let Some(worker) = self
            .refresh_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            worker.stop();
        }
    }

    pub async fn shutdown(&self, grace: Duration) -> usize {
        self.shutdown_until(tokio::time::Instant::now() + grace)
            .await
    }

    /// Complete shutdown using the same deadline as listeners and producers.
    pub async fn shutdown_until(&self, deadline: tokio::time::Instant) -> usize {
        self.begin_shutdown();
        let library_worker = self
            .library_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(worker) = library_worker {
            worker.join(deadline).await;
        }
        let refresh_worker = self
            .refresh_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(worker) = refresh_worker {
            worker.join(deadline).await;
        }
        let operator = self
            .operator_reload
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((_, handle)) = operator {
            join_until(handle, deadline).await;
        }
        let (aborted_runs, aborted_fetches, aborted_refreshes, (), ()) = tokio::join!(
            self.runs.drain_until(deadline),
            self.resolver.drain_fetches_until(deadline),
            self.tokens.drain_refreshes_until(deadline),
            self.alerts.join_until(deadline),
            self.notifier.shutdown_until(deadline),
        );
        let aborted = aborted_runs + aborted_fetches + aborted_refreshes;
        if aborted > 0 {
            tracing::warn!(
                aborted_runs,
                aborted_fetches,
                aborted_refreshes,
                "aborted background work that exceeded the shutdown grace period"
            );
        }
        let flush = self
            .quota_flush
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((stop, handle)) = flush {
            let _ = stop.send(true);
            if join_until(handle, deadline).await {
                tracing::warn!("final quota flush exceeded the shutdown deadline");
            }
        }
        if tokio::time::timeout_at(deadline, async {
            tokio::join!(self.locks.close(), self.pool.close());
        })
        .await
        .is_err()
        {
            tracing::warn!("database pools still draining at the shutdown deadline");
        }
        let lease = self
            .recovery_lease
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(lease) = lease {
            let _ = lease.close().await;
        }
        aborted
    }
}

/// Reverse-proxy policy derived from the static configuration.
#[must_use]
pub fn proxy_config(cfg: &StaticConfig) -> ProxyConfig {
    ProxyConfig {
        internal_bases: std::iter::once(cfg.internal_base.clone())
            .chain(cfg.internal_base_aliases.iter().cloned())
            .collect(),
        trusted_proxy_hops: cfg.trusted_proxy_hops,
        resolver_mode: cfg.resolver_mode,
        resolver_sources: cfg.resolver_sources.clone(),
        playback_rules: cfg.playback_rules.clone(),
        direct_link_rewrites: cfg.direct_link_rewrites.clone(),
        ..ProxyConfig::default()
    }
}

/// Sync-engine policy derived from the static configuration.
#[must_use]
pub fn sync_policy(cfg: &StaticConfig) -> SyncPolicy {
    SyncPolicy {
        config: vane_library_adapter::RuntimeConfig {
            classifier: vane_library::names::Classifier::new(
                cfg.video_extensions.clone(),
                cfg.subtitle_extensions.clone(),
                cfg.image_extensions.clone(),
                cfg.nfo_extension.clone(),
            ),
            ..vane_library_adapter::RuntimeConfig::default()
        },
        internal_base: cfg.internal_base.clone(),
        internal_base_aliases: cfg.internal_base_aliases.clone(),
    }
}

/// Load enabled media routes and bindings for usage reporting.
pub async fn load_server_table(pool: &PgPool, key: &MasterKey) -> Result<ServerTable, ServerError> {
    Ok(load_server_snapshot(pool, key).await?.1)
}

async fn load_server_snapshot(
    pool: &PgPool,
    key: &MasterKey,
) -> Result<(u64, ServerTable, crate::operator::Overrides), ServerError> {
    let mut tx = pool.begin().await.map_err(DbError::from)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;
    let revision = route_config::revision_in_tx(&mut tx).await?;
    let mut overrides =
        crate::operator::Overrides::decode(settings::policies_in_tx(&mut tx).await?, key)?;
    overrides.nas = settings::nas_address(&mut tx)
        .await?
        .map(crate::operator::NasAddress::decode)
        .transpose()?;
    overrides.api_keys = settings::api_keys_in_tx(&mut tx)
        .await?
        .map(crate::admin::api_keys::decode_stored)
        .transpose()?
        .unwrap_or_default();
    let bindings = media_servers::bindings_all_in_tx(&mut tx).await?;
    let mut allowed_by_server: HashMap<uuid::Uuid, HashSet<TaskId>> = HashMap::new();
    for binding in bindings {
        allowed_by_server
            .entry(binding.media_server_id)
            .or_default()
            .insert(TaskId::from_uuid(binding.task_id));
    }
    let mut routes = Vec::new();
    for row in media_servers::list_in_tx(&mut tx).await? {
        if !row.enabled {
            continue;
        }
        let (id, name) = (row.id, row.name.clone());
        // A row sealed under another master key (key rotation gone wrong)
        // cannot be served; skip it loudly instead of refusing to boot.
        let server = match row.into_domain(key) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(server = %id, name = %name, error = %e, "media server api key cannot be decrypted with the running master key; its routes are disabled");
                continue;
            }
        };
        let allowed = allowed_by_server
            .remove(&server.id().as_uuid())
            .unwrap_or_default();
        routes.push(MediaServerRoute {
            id: server.id(),
            kind: server.server_kind(),
            upstream: server.upstream_url().clone(),
            route_host: server.route_host().map(str::to_owned),
            listen_port: server.listen_port(),
            bound_tasks: Arc::new(allowed),
            path_prefix_map: Arc::from(server.path_prefix_map().to_vec()),
        });
    }
    tx.commit().await.map_err(DbError::from)?;
    Ok((revision, ServerTable::new(routes), overrides))
}

/// Recent runs across tasks (Admin API listing), newest first.
pub async fn recent_runs(pool: &PgPool, limit: i64) -> Result<Vec<SyncRunRow>, ServerError> {
    let mut all = Vec::new();
    for task in sync_tasks::list(pool).await? {
        all.extend(sync_runs_list(pool, task.id(), limit).await?);
    }
    all.sort_by_key(|r| std::cmp::Reverse(r.started_at));
    all.truncate(usize::try_from(limit).unwrap_or(all.len()));
    Ok(all)
}

async fn sync_runs_list(
    pool: &PgPool,
    task: TaskId,
    limit: i64,
) -> Result<Vec<SyncRunRow>, ServerError> {
    Ok(vane_db::repos::sync_runs::list_for_task(pool, task, limit).await?)
}

/// Normalize a configured root for the disjointness checks.
pub fn normalize_root(raw: &str) -> Result<LocalRoot, ServerError> {
    normalize_local_root(raw).map_err(|e| ServerError::Inconsistent(e.to_string()))
}

/// Whether two remote roots are equal or nested (component-wise).
#[must_use]
pub fn remote_overlaps(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_end_matches('/'), b.trim_end_matches('/'));
    a == b
        || (a.is_empty() && !b.is_empty())
        || (b.is_empty() && !a.is_empty())
        || a.strip_prefix(b).is_some_and(|r| r.starts_with('/'))
        || b.strip_prefix(a).is_some_and(|r| r.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_overlap_is_component_wise() {
        assert!(remote_overlaps("/media", "/media"));
        assert!(remote_overlaps("/media", "/media/movies"));
        assert!(remote_overlaps("/media/movies", "/media"));
        assert!(remote_overlaps("/", "/anything"));
        assert!(!remote_overlaps("/media", "/media2"));
        assert!(!remote_overlaps("/media/movies", "/media/shows"));
        assert!(remote_overlaps("/media/", "/media"));
    }

    #[test]
    fn policy_derivation_follows_the_static_config() {
        let cfg = StaticConfig::resolve(
            vane_core::config::ConfigLayer {
                database_url: Some(vane_core::config::DatabaseUrl::new("x")),
                data_dir: Some(std::path::PathBuf::from("/data")),
                admin_token: Some(vane_core::secret::SecretString::new("t")),
                internal_base: Some("http://vane:19798".into()),
                internal_base_aliases: Some(vec!["http://old:19798".into()]),
                trusted_proxy_hops: Some(2),
                video_extensions: Some(vec!["mkv".into()]),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        let proxy = proxy_config(&cfg);
        assert_eq!(proxy.internal_bases.len(), 2);
        assert_eq!(
            proxy.internal_bases[0].as_str(),
            "http://vane:19798",
            "canonical first"
        );
        assert_eq!(proxy.trusted_proxy_hops, 2);
        let sync = sync_policy(&cfg);
        assert_eq!(sync.internal_base, cfg.internal_base);
        assert_eq!(sync.internal_base_aliases.len(), 1);
        assert!(sync.config.classifier.category("A.mkv").is_some());
        assert!(
            sync.config.classifier.category("A.mp4").is_none(),
            "whitelist follows the static config"
        );
    }

    #[tokio::test]
    async fn run_registry_drains_finished_and_aborts_stuck_runs() {
        let registry = RunRegistry::default();
        registry.spawn(async {});
        registry.spawn(async { tokio::time::sleep(Duration::from_secs(30)).await });
        assert_eq!(registry.active(), 2);
        let aborted = registry.drain(Duration::from_millis(100)).await;
        assert_eq!(aborted, 1, "only the stuck run is aborted");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(registry.active(), 0);
        let executed = Arc::new(AtomicBool::new(false));
        let late = executed.clone();
        assert!(!registry.spawn(async move {
            late.store(true, Ordering::SeqCst);
        }));
        tokio::task::yield_now().await;
        assert!(!executed.load(Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_joins_share_one_deadline_and_cancel_every_handle() {
        let one = tokio::spawn(tokio::time::sleep(Duration::from_secs(60)));
        let two = tokio::spawn(tokio::time::sleep(Duration::from_secs(60)));
        let start = tokio::time::Instant::now();
        let deadline = start + Duration::from_secs(1);
        assert!(join_until(one, deadline).await);
        assert!(join_until(two, deadline).await);
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }
}
