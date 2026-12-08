//! Composition root (architecture.md §1.1, §7): bootstrap order, hot reload,
//! routing-table assembly, the run registry and graceful shutdown.
//!
//! Bootstrap: static config → master key (warnings logged, never the key) →
//! pool + migrations + `assert_server_capabilities` (PG 18 / `uuidv7()`) →
//! `vane_sync::reconcile_startup` → drivers → rate limiters → engine,
//! resolver and proxy state → routing table from the database.
//!
//! `SIGHUP` re-runs the config loader (CLI > env > TOML > defaults) and swaps
//! the static policy into every component lock-free; bootstrap-only fields
//! (listeners, database, master key) are reported as "restart required".

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use arc_swap::ArcSwap;
use sqlx::PgPool;
use time::OffsetDateTime;
use vane_core::{
    config::{ConfigError, ConfigLayer, EnvSource, StaticConfig},
    crypto::{CryptoError, KeySource, MasterKey, resolve_master_key},
    ids::TaskId,
    path::{LocalRoot, normalize_local_root},
};
use vane_db::{
    DbError,
    repos::{media_servers, route_config, settings, sync_tasks},
    rows::SyncRunRow,
};
use vane_drivers::{DriverError, DriverRegistry, Open115Driver};
use vane_proxy::{MediaServerRoute, ProxyConfig, ProxyState, ServerTable};
use vane_sync::{
    CredentialSource, Debouncer, HttpFetcher, QuotaGovernor, SyncEngine, SyncError, SyncPolicy,
    SystemClock,
};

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

/// Background sync runs (scheduler or Admin API) so shutdown can wait for
/// them or abort them after the grace period.
#[derive(Default)]
pub struct RunRegistry {
    state: Mutex<RunRegistryState>,
    active: Arc<AtomicUsize>,
}

#[derive(Default)]
struct RunRegistryState {
    closed: bool,
    handles: Vec<tokio::task::JoinHandle<()>>,
}

#[derive(Default)]
struct RouteRetryState {
    requested_epoch: AtomicU64,
    scheduled: AtomicBool,
    enabled: AtomicBool,
}

/// Decrements the active counter however the task ends (completion, panic or
/// abort), so shutdown accounting never leaks an "in flight" run.
struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl RunRegistry {
    /// Spawn unless admission has closed. A rejected future is dropped without
    /// polling; resource guards must therefore be created before this call.
    pub fn spawn<F>(&self, fut: F) -> bool
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.spawn_with(fut, std::convert::identity).is_ok()
    }

    /// Return the owned work on rejection so durable reservations can be
    /// settled while their advisory locks are still held.
    pub fn spawn_with<T, F, Fut>(&self, work: T, make: F) -> Result<(), T>
    where
        T: Send + 'static,
        F: FnOnce(T) -> Fut,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(work);
        }
        let fut = make(work);
        self.active.fetch_add(1, Ordering::SeqCst);
        let guard = ActiveGuard(Arc::clone(&self.active));
        state.handles.retain(|h| !h.is_finished());
        state.handles.push(tokio::spawn(async move {
            let _guard = guard;
            fut.await;
        }));
        Ok(())
    }

    /// Closing and spawning share one mutex; no task can arrive after drain.
    pub fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed
    }

    /// Runs currently executing.
    #[must_use]
    pub fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    /// Wait up to `grace` for running tasks; abort the rest. Returns how many
    /// were aborted (their advisory locks are released by session teardown).
    pub async fn drain(&self, grace: Duration) -> usize {
        self.drain_until(tokio::time::Instant::now() + grace).await
    }

    pub async fn drain_until(&self, deadline: tokio::time::Instant) -> usize {
        let handles = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            std::mem::take(&mut state.handles)
        };
        let mut aborted = 0;
        for h in handles {
            aborted += usize::from(join_until(h, deadline).await);
        }
        aborted
    }
}

/// Join within the shared shutdown budget, then cancel and join the task.
pub async fn join_until<T>(
    mut handle: tokio::task::JoinHandle<T>,
    deadline: tokio::time::Instant,
) -> bool {
    if tokio::time::timeout_at(deadline, &mut handle).await.is_ok() {
        return false;
    }
    handle.abort();
    let _ = handle.await;
    true
}

/// The running application shared by every listener.
pub struct App {
    pub(crate) background: crate::background::Background,
    pub(crate) traffic: Arc<vane_drivers::traffic::Traffic>,
    pub(crate) recovery_review: tokio::sync::Semaphore,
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
    /// Where the master key came from.
    pub key_source: KeySource,
    /// Concrete 115 adapter (device flow is not part of `StorageDriver`).
    pub open115: Arc<Open115Driver>,
    /// Drivers by kind.
    pub drivers: DriverRegistry,
    /// Three-channel quota governor + dual-domain breakers, shared by the
    /// sync engine and the link resolver (§5.3). Admin API quota changes go
    /// straight in; snapshots flush to `account_quota_states` every few
    /// seconds and on state changes.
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
    pub(crate) library_worker: Mutex<Option<vane_jobs::Worker>>,
    /// Sync engine.
    pub engine: Arc<SyncEngine>,
    /// Link resolver.
    pub resolver: Arc<DirectLinkResolver>,
    /// Reverse-proxy state.
    pub proxy: Arc<ProxyState>,
    pub nodes: Arc<crate::nodes::NodeRegistry>,
    /// Recent sanitized service and playback logs, never persisted to the DB.
    pub logs: Arc<crate::logs::LogStore>,
    pub(crate) profiles: crate::admin::profiles::Profiles,
    pub(crate) offline_quotas: crate::admin::offline_quota::Quotas,
    pub(crate) offline_tasks: crate::admin::offline_tasks::Tasks,
    /// Debounced library refresh.
    pub notifier: Arc<Debouncer>,
    /// Shared background media transport and admission.
    pub media_control: Arc<vane_media::http::MediaClient>,
    alerts: crate::alerts::AlertWorker,
    /// Device-code sessions.
    pub sessions: Arc<AuthSessions>,
    pub combined_auth: crate::combined_auth::Sessions,
    pub events: Arc<crate::events::EventService>,
    /// Background runs.
    pub runs: Arc<RunRegistry>,
    route_retry: Arc<RouteRetryState>,
    /// Entry rate limit of `POST /api/v1/sync/trigger-path`; shared by every
    /// router built over this process.
    pub webhook_limiter: Arc<WebhookLimiter>,
    /// Process start.
    pub started_at: OffsetDateTime,
}

/// Bootstrap failures.
#[derive(Debug, thiserror::Error)]
pub enum BootError {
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
    Sync(Box<SyncError>),
    /// Server component.
    #[error(transparent)]
    Server(#[from] ServerError),
    /// Reverse-proxy state could not be built.
    #[error(transparent)]
    Proxy(#[from] vane_proxy::ProxyInitError),
}

impl From<SyncError> for BootError {
    fn from(e: SyncError) -> Self {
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
    pub events: Option<Arc<crate::events::EventService>>,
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
                events: None,
                combined_auth: None,
                browser_sessions: None,
            },
            logs,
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
        Self::bootstrap_inner(cfg, source, deps, logs).await
    }

    async fn bootstrap_inner(
        cfg: StaticConfig,
        source: ReloadSource,
        deps: BootstrapDeps,
        logs: Arc<crate::logs::LogStore>,
    ) -> Result<Arc<Self>, BootError> {
        let BootstrapDeps {
            open115,
            storage_overrides,
            events,
            combined_auth,
            browser_sessions,
        } = deps;
        let key_material =
            resolve_master_key(cfg.master_key.as_ref().map(|k| k.expose()), &cfg.data_dir)?;
        for w in &key_material.warnings {
            tracing::warn!(warning = %w, "master key notice");
        }
        tracing::info!(source = ?key_material.source, "master key ready");

        let pool = vane_db::connect(cfg.database_url.expose()).await?;
        let recovery_lease = vane_db::repos::recovery::RuntimeLease::acquire(&pool).await?;
        vane_db::migrate(&pool).await?;
        let (major, minor) = vane_db::pool::assert_server_capabilities(&pool).await?;
        tracing::info!(major, minor, "PostgreSQL ready, migrations applied");

        vane_db::repos::recovery::verify_restore(&pool).await?;
        let locks = vane_db::PgLockManager::new(&pool);
        let reconcile = if vane_db::repos::recovery::allowed(&pool).await? {
            vane_sync::reconcile_startup(&pool, &locks, "process restart").await?
        } else {
            vane_sync::ReconcileReport::default()
        };
        if reconcile.paused + reconcile.aborted + reconcile.superseded + reconcile.orphan_staging
            > 0
        {
            tracing::info!(?reconcile, "startup reconciliation of sync runs");
        }

        let mut drivers = DriverRegistry::empty();
        drivers.register(Arc::clone(&open115) as Arc<dyn vane_drivers::StorageDriver>);
        for d in storage_overrides {
            drivers.register(d);
        }
        let governor = Arc::new(QuotaGovernor::new(SystemClock::shared()));
        let key = Arc::new(key_material.key);
        let (revision, table, overrides) = load_server_snapshot(&pool, &key).await?;
        let operator = crate::operator::Runtime::new(cfg.clone());
        let cfg = overrides.effective(&cfg);
        operator.overrides.store(Arc::new(overrides));

        let background = crate::background::Background::new(cfg.resources);
        let traffic = vane_drivers::traffic::Traffic::new(cfg.resources);
        open115.set_traffic(traffic.clone());
        let events = match events {
            Some(events) => events,
            None => {
                Arc::new(crate::events::EventService::new().map_err(|_| BootError::AlertClient)?)
            }
        };
        events.client.set_traffic(traffic.clone());
        let media_control = Arc::new(vane_media::http::MediaClient::new()?);
        let notifier = Debouncer::new(
            Duration::from_secs(45),
            Arc::new(crate::media::MediaLibraryNotifier::new(
                pool.clone(),
                Arc::clone(&key),
                media_control.clone(),
                background.refresh.clone(),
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
                OrchestratorConfig::default(),
            )
            .with_admission(pool.clone())
            .with_recovery(&cfg.data_dir, key.clone())
            .map_err(crate::token::OrchestrationError::from)?,
        );
        if vane_db::repos::recovery::allowed(&pool).await? {
            orchestrator.recover_pending().await?;
        }
        let upstream = crate::upstream::UpstreamCalls::new(
            Arc::clone(&account_directory),
            Arc::clone(&orchestrator),
            Arc::clone(&governor),
        );
        let engine = Arc::new(SyncEngine {
            creds: orchestrator.clone() as Arc<dyn CredentialSource>,
            fetcher: Arc::new(
                HttpFetcher::new(Duration::from_secs(60))?.with_traffic(traffic.clone()),
            ),
            capacity: background.sync.clone(),
            governor: Arc::clone(&governor),
            blocking_fs: vane_sync::BlockingFs::default(),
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
            Arc::clone(&governor),
            ResolverConfig::default(),
        )?);
        let proxy = Arc::new(ProxyState::new_versioned(
            proxy_config(&cfg),
            table,
            resolver.clone(),
            revision,
        )?);
        let alerts = crate::alerts::AlertWorker::spawn(pool.clone(), &cfg)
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
            recovery_review: tokio::sync::Semaphore::new(1),
            logs,
            profiles: crate::admin::profiles::Profiles::default(),
            offline_quotas: crate::admin::offline_quota::Quotas::default(),
            offline_tasks: crate::admin::offline_tasks::Tasks::default(),
            admin_http,
            cfg: ArcSwap::from_pointee(cfg),
            operator,
            browser_sessions: browser_sessions.unwrap_or_else(|| Arc::new(Default::default())),
            source,
            pool,
            locks,
            key,
            key_source: key_material.source,
            open115,
            drivers,
            governor,
            tokens: orchestrator,
            upstream,
            quota_flush: Mutex::new(None),
            operator_reload: Mutex::new(None),
            library_worker: Mutex::new(None),
            engine,
            resolver,
            proxy,
            nodes: Arc::new(crate::nodes::NodeRegistry::default()),
            notifier,
            media_control,
            sessions: Arc::new(AuthSessions::new(Duration::from_secs(10 * 60))),
            combined_auth: combined_auth.unwrap_or_default(),
            events,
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
        Ok(app)
    }

    /// Snapshot flush loop (§5.3 "异步周期/状态跳变落库"): every few seconds
    /// the governor's dirty accounts are written to
    /// `account_quota_states.window_snapshot` through `PgAccountDirectory` —
    /// standalone statements, never inside a transaction that does network
    /// I/O. Breaker transitions set the dirty flag, so a state change lands on
    /// the next tick; the cooldown columns themselves are written eagerly by
    /// whoever tripped the breaker.
    fn start_quota_flush(&self, pool: sqlx::PgPool) {
        let (stop, mut stopped) = tokio::sync::watch::channel(false);
        let governor = Arc::clone(&self.governor);
        let sink = PgAccountDirectory::new(pool);
        let handle = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(2));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        let n = governor.flush(&sink).await;
                        if n > 0 {
                            tracing::debug!(accounts = n, "quota snapshots persisted");
                        }
                    }
                    _ = stopped.changed() => break,
                }
            }
            // Final pass so the last state is not lost on shutdown.
            let _ = governor.flush(&sink).await;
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
        let weak = Arc::downgrade(self);
        let (stop, mut changes) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    changed = changes.changed() => if changed.is_err() || *changes.borrow() { break; },
                    () = tokio::time::sleep(Duration::from_secs(5)) => {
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
        resolver_isolation_mode: cfg.resolver_isolation_mode,
        playback_rules: cfg.playback_rules.clone(),
        direct_link_rewrites: cfg.direct_link_rewrites.clone(),
        ..ProxyConfig::default()
    }
}

/// Sync-engine policy derived from the static configuration.
#[must_use]
pub fn sync_policy(cfg: &StaticConfig) -> SyncPolicy {
    SyncPolicy {
        config: vane_sync::SyncConfig {
            classifier: vane_sync::Classifier::new(
                cfg.video_extensions.clone(),
                cfg.subtitle_extensions.clone(),
                cfg.image_extensions.clone(),
                cfg.nfo_extension.clone(),
            ),
            ..vane_sync::SyncConfig::default()
        },
        internal_base: cfg.internal_base.clone(),
        internal_base_aliases: cfg.internal_base_aliases.clone(),
    }
}

/// Build the routing table: every enabled media server with its task scope
/// (`task_media_servers`) and the roots of **all** tasks for `Item.Path`
/// inference (architecture.md §3.3).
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
    let overrides =
        crate::operator::Overrides::decode(settings::policies_in_tx(&mut tx).await?, key)?;
    let tasks = sync_tasks::list_in_tx(&mut tx).await?;
    let roots: Vec<(TaskId, LocalRoot)> = tasks
        .iter()
        .map(|t| (t.id(), t.local_root().clone()))
        .collect();
    let task_roots: Arc<[(TaskId, LocalRoot)]> = roots.into();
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
            resolver_host: server.resolver_host().map(str::to_owned),
            resolver_allow_cidrs: Arc::from(server.resolver_allow_cidrs().to_vec()),
            listen_port: server.listen_port(),
            allowed_tasks: Arc::new(allowed),
            task_roots: Arc::clone(&task_roots),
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
