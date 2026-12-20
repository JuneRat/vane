//! `vane` — modular monolith entry point (architecture.md §1.1, §7).
//!
//! ```text
//! vane [all] [OPTIONS]          run everything (default command)
//! vane admin [OPTIONS] COMMAND manage an existing all/core over REST
//! vane healthcheck [--url URL]  GET /healthz; exit 0 only on HTTP 200
//! vane version | help
//! ```
//!
//! Exit codes: `0` ok, `1` runtime/configuration failure, `2` malformed
//! command line (unknown argument, missing value, value that does not parse —
//! nothing silently falls back to a default).
//!
//! Startup order: CLI > env > TOML config → structured logs → [`App::bootstrap`]
//! → listeners (`:8097` plus every `media_servers.listen_port`, `:19798`,
//! `:19799`) → scheduler. `SIGHUP` re-runs the config loader and swaps the
//! static policy; `SIGTERM`/`SIGINT` stop accepting requests, let running sync
//! runs finish within the grace period (abort the rest — their advisory locks
//! are released by the session teardown) and close the pool.

use std::{process::ExitCode, sync::Arc, time::Duration};

use tokio::{net::TcpListener, sync::watch};
use vane_core::config::{ConfigLayer, DEFAULT_CONFIG_PATHS, StaticConfig};
use vane_proxy::PRouteScope;
use vane_server::{
    App, ReloadSource, SchedulerConfig, admin, app::BootError, scheduler::Scheduler,
};

mod admin_cli;
mod migrate;
mod prepare_recovery;
mod verify_restore;

/// How long in-flight sync runs may take to finish after SIGTERM/SIGINT.
const GRACE: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match Cli::parse(&args) {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("{e}; try `vane help`");
            return ExitCode::from(2);
        }
    };
    match cli.command {
        Command::Version => {
            println!(
                "vane {} ({})",
                env!("CARGO_PKG_VERSION"),
                vane_server::BUILD_REVISION
            );
            ExitCode::SUCCESS
        }
        Command::Help => {
            print!("{}", HELP);
            ExitCode::SUCCESS
        }
        Command::Healthcheck => healthcheck(cli.healthcheck_url.as_deref()).await,
        Command::Migrate => migrate::run().await,
        Command::Admin(invocation) => admin_cli::run(invocation).await,
        Command::PrepareRecovery => match prepare_recovery::run().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("{message}");
                ExitCode::FAILURE
            }
        },
        Command::VerifyRestore => match verify_restore::run().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("restore verification failed: {message}");
                ExitCode::FAILURE
            }
        },
        Command::ResetPassword => run_reset_password(cli.layer.data_dir),
        Command::All => run(cli.layer, false).await,
        Command::Core => run(cli.layer, true).await,
        Command::Proxy => run_proxy(cli.layer).await,
    }
}

enum Command {
    All,
    Core,
    Proxy,
    Healthcheck,
    Admin(admin_cli::Invocation),
    VerifyRestore,
    PrepareRecovery,
    ResetPassword,
    Migrate,
    Version,
    Help,
}

struct Cli {
    command: Command,
    layer: ConfigLayer,
    healthcheck_url: Option<String>,
}

/// A malformed command line: unknown argument, missing value or a value
/// that does not parse. Nothing falls back to a default silently.
#[derive(Debug, PartialEq, Eq)]
struct CliError(String);

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

const HELP: &str = "vane — netdisk media library sync + 302 direct-link playback

USAGE:
    vane [all] [OPTIONS]          run the modular monolith (default)
    vane core [OPTIONS]         run control plane and optional internal resolver
    vane proxy [OPTIONS]        run stateless proxy (core-url + sidecar-token)
    vane admin [OPTIONS] COMMAND manage an existing all/core; see `vane admin help`
    vane healthcheck [--url URL]  GET the admin /healthz; exit 0 only on HTTP 200
    vane prepare-recovery         arm maintenance pause before starting a restored database
    vane reset-password           clear the stored admin password file (requires VANE_DATA_DIR
                                  or --data-dir); next login uses VANE_SETUP_CODE to set a new one
    vane verify-restore           check restored credentials offline (VANE_DATABASE_URL,
                                  VANE_DATA_DIR and optional VANE_MASTER_KEY)
    vane migrate                  apply schema migrations; optionally provision vane_runtime
                                  with VANE_PG_RUNTIME_PASSWORD (initializer login only)
                                  or grant to VANE_PG_EXISTING_ROLE without changing its password
    vane version
    vane help

OPTIONS (override VANE_* env > TOML > defaults; see docs/deployment.md):
    --node-id <ID>                  controlled process identity (1–64 ASCII characters)
    --metrics-listen <ADDR>         proxy operations (default 127.0.0.1:19800)
    --metrics-enabled <BOOL>        enable proxy operations listener
    --metrics-token <TOKEN>         independent proxy metrics bearer token
    --metrics-unauthenticated <BOOL> allow metrics without bearer authentication
    --core-url <URL>                core HTTP(S) control-plane base (proxy only)
    --sidecar-token <TOKEN>          dedicated internal protocol token
    --sidecar-poll-secs <N>          snapshot interval 1–60 (default 5)
    --resolver-enabled <BOOL>        enable dedicated /p/ listener (default: false; /p/ is served on admin port)
    --config <PATH>                 TOML config file
    --log-level <LEVEL>             trace|debug|info|warn|error
    --data-dir <DIR>                data directory (master key lives here)
    --database-url <URL>            PostgreSQL 15+ connection string
    --admin-token <TOKEN>           admin bearer token
    --master-key <SPEC>             hex:/base64: key or passphrase
    --internal-base <URL>           canonical base written into every .strm
    --internal-base-aliases <CSV>   historical bases still matched
    --proxy-listen <ADDR>           playback proxy (default 0.0.0.0:10032)
    --resolver-listen <ADDR>        optional dedicated /p/ resolver (default 127.0.0.1:20000)
    --admin-listen <ADDR>           Admin UI + LAN /p/ resolver (default 127.0.0.1:20001)
    --resolver-isolation-mode <MODE> shared|strict (default strict)
    --trusted-proxy-hops <N>        reverse-proxy hops in front of Vane

SIGNALS:
    SIGHUP     reload static policy (config, bases, whitelists, hops, admin
               token, webhook secret, metrics auth switch)
    SIGTERM    graceful shutdown: stop accepting, finish runs (<=5 s), close pool
    SIGINT     same as SIGTERM
";

/// Parse a typed option value; never silently falls back to a default.
fn parsed<T: std::str::FromStr>(flag: &'static str, raw: String) -> Result<T, CliError>
where
    T::Err: std::fmt::Display,
{
    raw.parse()
        .map_err(|e| CliError(format!("invalid value for {flag} {raw:?}: {e}")))
}

impl Cli {
    fn parse(args: &[String]) -> Result<Self, CliError> {
        let mut cli = Self {
            command: Command::All,
            layer: ConfigLayer::default(),
            healthcheck_url: None,
        };
        if args.first().is_some_and(|s| s == "admin") {
            cli.command = Command::Admin(admin_cli::Invocation::parse(&args[1..])?);
            return Ok(cli);
        }
        let mut iter = args.iter().enumerate();
        if args.first().is_some_and(|s| s == "migrate") {
            if args.len() != 1 {
                return Err(CliError(
                    "migrate accepts no arguments; use database environment settings".into(),
                ));
            }
            cli.command = Command::Migrate;
            return Ok(cli);
        }
        if args.first().is_some_and(|s| s == "prepare-recovery") {
            if args.len() != 1 {
                return Err(CliError("prepare-recovery accepts no arguments".into()));
            }
            cli.command = Command::PrepareRecovery;
            return Ok(cli);
        }
        if args.first().is_some_and(|s| s == "verify-restore") {
            if args.len() != 1 {
                return Err(CliError("verify-restore accepts no arguments".into()));
            }
            cli.command = Command::VerifyRestore;
            return Ok(cli);
        }
        if args.first().is_some_and(|s| s == "reset-password") {
            match &args[1..] {
                [] => {}
                [flag, value] if flag == "--data-dir" => {
                    cli.layer.data_dir = Some(value.into());
                }
                _ => {
                    return Err(CliError(
                        "reset-password accepts only optional --data-dir <DIR>".into(),
                    ));
                }
            }
            cli.command = Command::ResetPassword;
            return Ok(cli);
        }
        while let Some((i, a)) = iter.next() {
            let flag = a.as_str();
            let mut value = || {
                iter.next()
                    .map(|(_, v)| v.clone())
                    .ok_or_else(|| CliError(format!("missing value for {flag}")))
            };
            match flag {
                "all" if i == 0 => {}
                "core" if i == 0 => cli.command = Command::Core,
                "proxy" if i == 0 => cli.command = Command::Proxy,
                "healthcheck" if i == 0 => cli.command = Command::Healthcheck,
                "version" | "--version" | "-V" => cli.command = Command::Version,
                "help" | "--help" | "-h" => cli.command = Command::Help,
                "--node-id" => cli.layer.node_id = Some(value()?),
                "--metrics-listen" => {
                    cli.layer.metrics_listen = Some(parsed("--metrics-listen", value()?)?)
                }
                "--metrics-enabled" => {
                    cli.layer.metrics_enabled = Some(parsed("--metrics-enabled", value()?)?)
                }
                "--metrics-token" => {
                    cli.layer.metrics_token = Some(vane_core::secret::SecretString::new(value()?))
                }
                "--metrics-unauthenticated" => {
                    cli.layer.metrics_unauthenticated =
                        Some(parsed("--metrics-unauthenticated", value()?)?)
                }
                "--core-url" => cli.layer.core_url = Some(value()?),
                "--sidecar-token" => {
                    cli.layer.sidecar_token = Some(vane_core::secret::SecretString::new(value()?))
                }
                "--sidecar-poll-secs" => {
                    cli.layer.sidecar_poll_secs = Some(parsed("--sidecar-poll-secs", value()?)?)
                }
                "--resolver-enabled" => {
                    cli.layer.resolver_enabled = Some(parsed("--resolver-enabled", value()?)?)
                }
                "--url" => cli.healthcheck_url = Some(value()?),
                "--config" => cli.layer.config_path = Some(value()?.into()),
                "--log-level" => cli.layer.log_level = Some(parsed("--log-level", value()?)?),
                "--data-dir" => cli.layer.data_dir = Some(value()?.into()),
                "--database-url" => {
                    cli.layer.database_url = Some(vane_core::config::DatabaseUrl::new(&value()?))
                }
                "--admin-token" => {
                    cli.layer.admin_token = Some(vane_core::secret::SecretString::new(&value()?))
                }
                "--master-key" => {
                    cli.layer.master_key = Some(vane_core::secret::SecretString::new(&value()?))
                }
                "--internal-base" => cli.layer.internal_base = Some(value()?),
                "--internal-base-aliases" => {
                    cli.layer.internal_base_aliases = Some(
                        value()?
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    )
                }
                "--proxy-listen" => {
                    cli.layer.proxy_listen = Some(parsed("--proxy-listen", value()?)?)
                }
                "--resolver-listen" => {
                    cli.layer.resolver_listen = Some(parsed("--resolver-listen", value()?)?)
                }
                "--admin-listen" => {
                    cli.layer.admin_listen = Some(parsed("--admin-listen", value()?)?)
                }
                "--resolver-isolation-mode" => {
                    cli.layer.resolver_isolation_mode =
                        Some(parsed("--resolver-isolation-mode", value()?)?)
                }
                "--trusted-proxy-hops" => {
                    cli.layer.trusted_proxy_hops = Some(parsed("--trusted-proxy-hops", value()?)?)
                }
                other => return Err(CliError(format!("unknown argument {other:?}"))),
            }
        }
        Ok(cli)
    }
}

fn init_tracing(level: vane_core::enums::LogLevel, logs: &Arc<vane_server::logs::LogStore>) {
    use tracing_subscriber::{EnvFilter, prelude::*};
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level.as_str()));
    tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_target(false)
                .compact(),
        )
        .with(logs.layer())
        .init();
}

async fn run(cli: ConfigLayer, core_only: bool) -> ExitCode {
    let cfg = match StaticConfig::load_with_for_role(
        &cli,
        &vane_core::config::SystemEnv,
        DEFAULT_CONFIG_PATHS,
        if core_only {
            vane_core::node::NodeRole::Core
        } else {
            vane_core::node::NodeRole::All
        },
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("configuration error: {e}");
            return ExitCode::from(1);
        }
    };
    let logs = vane_server::logs::LogStore::new(cfg.node_id.clone());
    init_tracing(cfg.log_level, &logs);
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        node_id = cfg.node_id.as_str(),
        role = cfg.role.as_str(),
        "vane starting"
    );

    let source = ReloadSource {
        cli,
        env: Box::new(vane_core::config::SystemEnv),
        default_paths: DEFAULT_CONFIG_PATHS.to_vec(),
    };
    let app = match App::bootstrap_with_logs(cfg, source, logs).await {
        Ok(a) => a,
        Err(e) => {
            match e {
                BootError::Config(c) => tracing::error!(error = %c, "configuration rejected"),
                BootError::Db(error) => {
                    tracing::error!(error = error.startup_hint(), "database startup failed")
                }
                other => tracing::error!(error = %other, "bootstrap failed"),
            }
            return ExitCode::from(1);
        }
    };
    let cfg = app.cfg();
    tracing::info!(
        proxy = %cfg.proxy_listen,
        resolver = %if cfg.resolver_enabled {
            cfg.resolver_listen.to_string()
        } else {
            format!("{} (shared with admin)", cfg.admin_listen)
        },
        admin = %cfg.admin_listen,
        extra_ports = ?app.extra_listen_ports(),
        servers = app.proxy.servers().servers().len(),
        "listening"
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut servers = Vec::new();
    let proxy = Arc::clone(&app.proxy);
    if !core_only {
        // Reverse proxy; the real bound port becomes `LocalPort`.
        if let Err(e) = bind(
            cfg.proxy_listen,
            shutdown_rx.clone(),
            &mut servers,
            move |port| proxy.proxy_router(port),
        )
        .await
        {
            tracing::error!(addr = %cfg.proxy_listen, error = %e, "cannot bind proxy listener");
            return ExitCode::from(1);
        }
    }
    // Optional dedicated internal /p/ resolver.
    if cfg.resolver_enabled {
        let resolver = Arc::clone(&app.proxy);
        if let Err(e) = bind(
            cfg.resolver_listen,
            shutdown_rx.clone(),
            &mut servers,
            move |_| resolver.p_router(PRouteScope::Configured),
        )
        .await
        {
            tracing::error!(addr = %cfg.resolver_listen, error = %e, "cannot bind resolver listener");
            return ExitCode::from(1);
        }
    }
    // Admin UI + embedded LAN /p/ resolver.
    let admin_app = Arc::clone(&app);
    if let Err(e) = bind(
        cfg.admin_listen,
        shutdown_rx.clone(),
        &mut servers,
        move |_| admin::router(Arc::clone(&admin_app)),
    )
    .await
    {
        tracing::error!(addr = %cfg.admin_listen, error = %e, "cannot bind admin listener");
        return ExitCode::from(1);
    }

    let scheduler = Scheduler::spawn(
        Arc::clone(&app),
        SchedulerConfig::default(),
        shutdown_rx.clone(),
    );
    let prewarm = vane_server::prewarm::spawn(Arc::clone(&app), shutdown_rx.clone());
    let dedicated = (!core_only).then(|| {
        let mut reserved = vec![cfg.admin_listen.port()];
        if cfg.resolver_enabled {
            reserved.push(cfg.resolver_listen.port());
        }
        vane_server::listeners::ListenerManager::new(
            app.proxy.clone(),
            cfg.proxy_listen.ip(),
            cfg.proxy_listen.port(),
            reserved,
        )
        .spawn(shutdown_rx.clone())
    });

    // SIGHUP reloads the static policy; SIGTERM/SIGINT shut down.
    let mut signals = Signals::install();
    let reason = loop {
        tokio::select! {
            s = recv_terminated(&mut signals.terminate, &mut signals.interrupt) => break s,
            s = recv(&mut signals.hangup) => {
                if s {
                    match app.reload_config() {
                        Ok(new) => tracing::info!(internal_base = %new.internal_base, "static policy reloaded (SIGHUP); listener/database/key changes need a restart"),
                        Err(e) => tracing::error!(error = %e, "SIGHUP reload failed; keeping the running configuration")}
                }
            }
        }
    };
    tracing::info!(signal = %reason, "shutting down: no new requests, finishing runs");
    let deadline = tokio::time::Instant::now() + GRACE;
    app.begin_shutdown();
    let _ = shutdown_tx.send(true);
    servers.push(scheduler);
    servers.push(prewarm);
    if let Some(handle) = dedicated {
        servers.push(handle);
    }
    for handle in servers {
        if vane_server::app::join_until(handle, deadline).await {
            tracing::warn!("listener or producer exceeded the shutdown deadline and was cancelled");
        }
    }
    let aborted = app.shutdown_until(deadline).await;
    tracing::info!(aborted_runs = aborted, "shutdown complete");
    ExitCode::SUCCESS
}

async fn run_proxy(cli: ConfigLayer) -> ExitCode {
    use vane_core::config::ProxyBootstrapConfig;
    use vane_server::sidecar::{PendingPlaybacks, RemoteLinkResolver, SnapshotSync};
    let cfg = match ProxyBootstrapConfig::load(&cli, &vane_core::config::SystemEnv) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("configuration error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let logs = vane_server::logs::LogStore::new(cfg.node_id.clone());
    init_tracing(cfg.log_level, &logs);
    let remote = match RemoteLinkResolver::new(cfg.clone()) {
        Ok(remote) => remote,
        Err(e) => {
            tracing::error!(error = %e, "proxy initialization failed");
            return ExitCode::FAILURE;
        }
    };
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut servers = Vec::new();
    let health = Arc::new(vane_server::sidecar::SnapshotHealth::default());
    let operations = vane_server::sidecar::ProxyOperations::new(remote.clone(), health.clone());
    let operations_router = operations.clone();
    if let Some(addr) = cfg.metrics_listen
        && let Err(e) = bind(addr, shutdown_rx.clone(), &mut servers, move |_| {
            operations_router.router()
        })
        .await
    {
        tracing::error!(error=%e,"cannot bind proxy operations listener");
        return ExitCode::FAILURE;
    }
    let sync = match SnapshotSync::bootstrap_with_health(remote.clone(), health).await {
        Ok(sync) => sync,
        Err(e) => {
            tracing::error!(error = %e, "first core snapshot failed; proxy is not ready");
            return ExitCode::FAILURE;
        }
    };
    let proxy = sync.proxy();
    operations.attach_proxy(proxy.clone());
    let pending = Arc::new(PendingPlaybacks::default());
    proxy.playback().set_observer(pending.clone());
    for addr in [cfg.proxy_listen] {
        let proxy = proxy.clone();
        if let Err(e) = bind(addr, shutdown_rx.clone(), &mut servers, move |port| {
            let router = proxy.proxy_router(port);
            #[cfg(feature = "capacity-tests")]
            if addr.ip().is_loopback()
                && std::env::var("VANE_CAPACITY_TIMING").as_deref() == Ok("1")
            {
                return router.layer(axum::middleware::from_fn(
                    vane_server::capacity_timing::measure,
                ));
            }
            router
        })
        .await
        {
            tracing::error!(error = %e, "cannot bind proxy listener");
            return ExitCode::FAILURE;
        }
    }
    if let Some(addr) = cfg.resolver_listen {
        let proxy = proxy.clone();
        if let Err(e) = bind(addr, shutdown_rx.clone(), &mut servers, move |_| {
            proxy.p_router(PRouteScope::Configured)
        })
        .await
        {
            tracing::error!(error = %e, "cannot bind proxy resolver listener");
            return ExitCode::FAILURE;
        }
    }
    let polling = sync.spawn(shutdown_rx.clone());
    let dedicated = vane_server::listeners::ListenerManager::new(
        proxy.clone(),
        cfg.proxy_listen.ip(),
        cfg.proxy_listen.port(),
        cfg.metrics_listen
            .iter()
            .chain(cfg.resolver_listen.iter())
            .map(|addr| addr.port()),
    )
    .spawn(shutdown_rx.clone());
    let log_reporting =
        vane_server::sidecar::spawn_log_reporter(remote.clone(), logs, shutdown_rx.clone());
    let reporting = pending.spawn(remote.clone(), shutdown_rx);
    tracing::info!(
        node_id = cfg.node_id.as_str(),
        role = "proxy",
        "stateless proxy ready with validated core snapshot"
    );
    let mut signals = Signals::install();
    loop {
        tokio::select! {
            _ = recv_terminated(&mut signals.terminate, &mut signals.interrupt) => break,
            received = recv(&mut signals.hangup) => if received {
                match ProxyBootstrapConfig::load(&cli, &vane_core::config::SystemEnv) {
                    Ok(new) => {
                        remote.reload(new);
                        match sync.poll().await {
                            Ok(_) => tracing::info!("proxy configuration reloaded; listener changes require restart"),
                            Err(e) => tracing::warn!(error = %e, "proxy reload snapshot failed; retaining validated snapshot")}
                    }
                    Err(e) => tracing::warn!(error = %e, "proxy SIGHUP rejected; retaining configuration")}
            }
        }
    }
    let _ = shutdown_tx.send(true);
    let _ = polling.await;
    let _ = reporting.await;
    let _ = log_reporting.await;
    let _ = dedicated.await;
    let deadline = tokio::time::Instant::now() + GRACE;
    for mut handle in servers {
        if tokio::time::timeout_at(deadline, &mut handle)
            .await
            .is_err()
        {
            handle.abort();
        }
    }
    tracing::info!("proxy shutdown complete");
    ExitCode::SUCCESS
}

/// Bind `addr`, build the router with the **actual** port and serve until
/// `shutdown` flips; binding errors are returned to the caller.
async fn bind(
    addr: std::net::SocketAddr,
    shutdown: watch::Receiver<bool>,
    servers: &mut Vec<tokio::task::JoinHandle<()>>,
    router: impl FnOnce(u16) -> axum::Router,
) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    let router = router(local.port());
    tracing::debug!(%local, "listener bound");
    servers.push(tokio::spawn(async move {
        if let Err(e) = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let mut shutdown = shutdown;
            let _ = shutdown.changed().await;
        })
        .await
        {
            tracing::error!(error = %e, "listener stopped with an error");
        }
    }));
    Ok(())
}

/// Unix signal hub (`SIGHUP` / `SIGTERM` / `SIGINT`).
struct Signals {
    hangup: Option<tokio::signal::unix::Signal>,
    terminate: Option<tokio::signal::unix::Signal>,
    interrupt: Option<tokio::signal::unix::Signal>,
}

impl Signals {
    fn install() -> Self {
        use tokio::signal::unix::{SignalKind, signal};
        Self {
            hangup: signal(SignalKind::hangup()).ok(),
            terminate: signal(SignalKind::terminate()).ok(),
            interrupt: signal(SignalKind::interrupt()).ok(),
        }
    }
}

/// Wait for one signal; `false` when the stream closed (or signals are unavailable).
async fn recv(sig: &mut Option<tokio::signal::unix::Signal>) -> bool {
    match sig {
        Some(s) => s.recv().await.is_some(),
        None => std::future::pending().await,
    }
}

/// Resolves with the name of the termination signal received.
async fn recv_terminated(
    terminate: &mut Option<tokio::signal::unix::Signal>,
    interrupt: &mut Option<tokio::signal::unix::Signal>,
) -> &'static str {
    tokio::select! {
    _ = recv(terminate) => "SIGTERM",
    _ = recv(interrupt) => "SIGINT"}
}

fn run_reset_password(explicit_dir: Option<std::path::PathBuf>) -> ExitCode {
    let Some(data_dir) = explicit_dir.or_else(|| {
        std::env::var_os("VANE_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    }) else {
        eprintln!("VANE_DATA_DIR or --data-dir is required");
        return ExitCode::FAILURE;
    };
    match vane_server::admin::reset_password_file(&data_dir) {
        Ok(true) => {
            println!(
                "admin password file removed; reopen the Web console with VANE_SETUP_CODE to set a new password"
            );
            ExitCode::SUCCESS
        }
        Ok(false) => {
            println!(
                "no admin password file found; reopen the Web console with VANE_SETUP_CODE to set a password"
            );
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("password reset failed: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn healthcheck(url: Option<&str>) -> ExitCode {
    let url = url.unwrap_or("http://127.0.0.1:20001/healthz");
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
    else {
        return ExitCode::from(2);
    };
    match client.get(url).send().await {
        Ok(r) if r.status().is_success() => ExitCode::SUCCESS,
        Ok(r) => {
            eprintln!(
                "healthcheck failed: HTTP {} from {url}",
                r.status().as_u16()
            );
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("healthcheck failed: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_password_parses_optional_data_dir_and_rejects_unknown_args() {
        assert!(matches!(
            Cli::parse(&["reset-password".into()]).unwrap().command,
            Command::ResetPassword
        ));
        let parsed =
            Cli::parse(&["reset-password".into(), "--data-dir".into(), "/data".into()]).unwrap();
        assert!(matches!(parsed.command, Command::ResetPassword));
        assert_eq!(
            parsed.layer.data_dir,
            Some(std::path::PathBuf::from("/data"))
        );
        assert!(Cli::parse(&["reset-password".into(), "--extra".into()]).is_err());
    }

    #[test]
    fn recovery_preparation_rejects_extra_arguments() {
        assert!(matches!(
            Cli::parse(&["prepare-recovery".into()]).unwrap().command,
            Command::PrepareRecovery
        ));
        for args in [
            vec!["prepare-recovery", "--restore-id", "secret-not-a-uuid"],
            vec!["prepare-recovery", "--master-key", "secret"],
        ] {
            let err = Cli::parse(&args.into_iter().map(str::to_owned).collect::<Vec<_>>())
                .err()
                .unwrap();
            assert!(!err.0.contains("secret"));
        }
    }

    #[test]
    fn invalid_and_missing_values_are_refused_not_defaulted() {
        for args in [
            vec!["--open115-app-id", "not-a-number"],
            vec!["--open115-app-id", "100197369"],
            vec!["--proxy-listen", "999.0.0.1:80"],
            vec!["--admin-listen"],
            vec!["--log-level", "loud"],
            vec!["--trusted-proxy-hops", "-1"],
            vec!["--frobnicate"],
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
            let err = Cli::parse(&args)
                .err()
                .unwrap_or_else(|| panic!("{args:?} accepted"));
            assert!(
                err.0.starts_with("invalid value")
                    || err.0.starts_with("missing value")
                    || err.0.starts_with("unknown argument"),
                "{err}"
            );
        }
    }
}
