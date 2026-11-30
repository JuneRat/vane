//! `vane` — modular monolith entry point (architecture.md §1.1, §7).
//!
//! ```text
//! vane [all] [OPTIONS]          run everything (default command)
//! vane healthcheck [--url URL]  GET /healthz; exit 0 only on HTTP 200
//! vane version | help
//! ```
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

/// How long in-flight sync runs may take to finish after SIGTERM/SIGINT.
const GRACE: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = Cli::parse(&args);
    match cli.command {
        Command::Version => {
            println!("vane {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Command::Help => {
            print!("{}", HELP);
            ExitCode::SUCCESS
        }
        Command::Healthcheck => healthcheck(cli.healthcheck_url.as_deref()).await,
        Command::All => run(cli.layer).await,
    }
}

enum Command {
    All,
    Healthcheck,
    Version,
    Help,
}

struct Cli {
    command: Command,
    layer: ConfigLayer,
    healthcheck_url: Option<String>,
}

const HELP: &str = "vane — netdisk media library sync + 302 direct-link playback

USAGE:
    vane [all] [OPTIONS]          run the modular monolith (default)
    vane healthcheck [--url URL]  GET the admin /healthz; exit 0 only on HTTP 200
    vane version
    vane help

OPTIONS (override VANE_* env > TOML > defaults; see docs/architecture.md §7.1):
    --config <PATH>                 TOML config file
    --log-level <LEVEL>             trace|debug|info|warn|error
    --data-dir <DIR>                data directory (master key lives here)
    --database-url <URL>            PostgreSQL 18 connection string
    --admin-token <TOKEN>           :19799 bearer token
    --master-key <SPEC>             hex:/base64: key or passphrase
    --open115-app-id <ID>           115 Open Platform App ID
    --internal-base <URL>           canonical base written into every .strm
    --internal-base-aliases <CSV>   historical bases still matched
    --proxy-listen <ADDR>           :8097 (default 0.0.0.0:8097)
    --resolver-listen <ADDR>        :19798 (default 127.0.0.1:19798)
    --admin-listen <ADDR>           :19799 (default 127.0.0.1:19799)
    --trusted-proxy-hops <N>        reverse-proxy hops in front of :8097

SIGNALS:
    SIGHUP     reload static policy (config, bases, whitelists, hops, admin token)
    SIGTERM    graceful shutdown: stop accepting, finish runs (<=5 s), close pool
    SIGINT     same as SIGTERM
";

impl Cli {
    fn parse(args: &[String]) -> Self {
        let mut cli = Self {
            command: Command::All,
            layer: ConfigLayer::default(),
            healthcheck_url: None,
        };
        let mut iter = args.iter().enumerate();
        while let Some((i, a)) = iter.next() {
            let mut value = || iter.next().map(|(_, v)| v.clone());
            match a.as_str() {
                "all" if i == 0 => {}
                "healthcheck" if i == 0 => cli.command = Command::Healthcheck,
                "version" | "--version" | "-V" => cli.command = Command::Version,
                "help" | "--help" | "-h" => cli.command = Command::Help,
                "--url" => cli.healthcheck_url = value(),
                "--config" => cli.layer.config_path = value().map(Into::into),
                "--log-level" => cli.layer.log_level = value().and_then(|v| v.parse().ok()),
                "--data-dir" => cli.layer.data_dir = value().map(Into::into),
                "--database-url" => {
                    cli.layer.database_url = value().map(vane_core::config::DatabaseUrl::new)
                }
                "--admin-token" => {
                    cli.layer.admin_token = value().map(vane_core::secret::SecretString::new)
                }
                "--master-key" => {
                    cli.layer.master_key = value().map(vane_core::secret::SecretString::new)
                }
                "--open115-app-id" => {
                    cli.layer.open115_app_id = value().and_then(|v| v.parse().ok())
                }
                "--internal-base" => cli.layer.internal_base = value(),
                "--internal-base-aliases" => {
                    cli.layer.internal_base_aliases = value().map(|v| {
                        v.split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    })
                }
                "--proxy-listen" => cli.layer.proxy_listen = value().and_then(|v| v.parse().ok()),
                "--resolver-listen" => {
                    cli.layer.resolver_listen = value().and_then(|v| v.parse().ok())
                }
                "--admin-listen" => cli.layer.admin_listen = value().and_then(|v| v.parse().ok()),
                "--trusted-proxy-hops" => {
                    cli.layer.trusted_proxy_hops = value().and_then(|v| v.parse().ok())
                }
                other => {
                    eprintln!("unknown argument {other:?}; try `vane help`");
                    std::process::exit(2);
                }
            }
        }
        cli
    }
}

fn init_tracing(level: vane_core::enums::LogLevel) {
    use tracing_subscriber::EnvFilter;
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level.as_str()));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();
}

async fn run(cli: ConfigLayer) -> ExitCode {
    let cfg = match StaticConfig::load(&cli, &vane_core::config::SystemEnv) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("configuration error: {e}");
            return ExitCode::from(1);
        }
    };
    init_tracing(cfg.log_level);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "vane starting");

    let source = ReloadSource {
        cli,
        env: Box::new(vane_core::config::SystemEnv),
        default_paths: DEFAULT_CONFIG_PATHS.to_vec(),
    };
    let app = match App::bootstrap(cfg, source).await {
        Ok(a) => a,
        Err(e) => {
            match e {
                BootError::Config(c) => tracing::error!(error = %c, "configuration rejected"),
                other => tracing::error!(error = %other, "bootstrap failed"),
            }
            return ExitCode::from(1);
        }
    };
    let cfg = app.cfg();
    tracing::info!(
        proxy = %cfg.proxy_listen,
        resolver = %cfg.resolver_listen,
        admin = %cfg.admin_listen,
        extra_ports = ?app.extra_listen_ports(),
        servers = app.proxy.servers().servers().len(),
        "listening"
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut servers = Vec::new();
    let proxy = Arc::clone(&app.proxy);
    // :8097 — reverse proxy; the real bound port becomes `LocalPort`.
    if let Err(e) = bind(
        cfg.proxy_listen,
        shutdown_rx.clone(),
        &mut servers,
        move |port| proxy.proxy_router(port),
    )
    .await
    {
        tracing::error!(addr = %cfg.proxy_listen, error = %e, "cannot bind :8097 listener");
        return ExitCode::from(1);
    }
    // Dedicated media-server ports share the :8097 interface.
    let iface = cfg.proxy_listen.ip();
    for port in app.extra_listen_ports() {
        let proxy = Arc::clone(&app.proxy);
        if let Err(e) = bind(
            std::net::SocketAddr::new(iface, port),
            shutdown_rx.clone(),
            &mut servers,
            move |port| proxy.proxy_router(port),
        )
        .await
        {
            tracing::error!(port, error = %e, "cannot bind media-server listener");
            return ExitCode::from(1);
        }
    }
    // :19798 — shared internal /p/ resolver.
    let resolver = Arc::clone(&app.proxy);
    if let Err(e) = bind(
        cfg.resolver_listen,
        shutdown_rx.clone(),
        &mut servers,
        move |_| resolver.p_router(PRouteScope::Shared),
    )
    .await
    {
        tracing::error!(addr = %cfg.resolver_listen, error = %e, "cannot bind :19798 listener");
        return ExitCode::from(1);
    }
    // :19799 — Admin API.
    let admin_app = Arc::clone(&app);
    if let Err(e) = bind(
        cfg.admin_listen,
        shutdown_rx.clone(),
        &mut servers,
        move |_| admin::router(Arc::clone(&admin_app)),
    )
    .await
    {
        tracing::error!(addr = %cfg.admin_listen, error = %e, "cannot bind :19799 listener");
        return ExitCode::from(1);
    }

    Scheduler::spawn(
        Arc::clone(&app),
        SchedulerConfig::default(),
        shutdown_rx.clone(),
    );

    // SIGHUP reloads the static policy; SIGTERM/SIGINT shut down.
    let mut signals = Signals::install();
    let reason = loop {
        tokio::select! {
            s = recv_terminated(&mut signals.terminate, &mut signals.interrupt) => break s,
            s = recv(&mut signals.hangup) => {
                if s {
                    match app.reload_config() {
                        Ok(new) => tracing::info!(internal_base = %new.internal_base, "static policy reloaded (SIGHUP); listener/database/key changes need a restart"),
                        Err(e) => tracing::error!(error = %e, "SIGHUP reload failed; keeping the running configuration"),
                    }
                }
            }
        }
    };
    tracing::info!(signal = %reason, "shutting down: no new requests, finishing runs");
    let _ = shutdown_tx.send(true);
    let deadline = tokio::time::Instant::now() + GRACE;
    for handle in servers {
        if tokio::time::timeout_at(deadline, handle).await.is_err() {
            tracing::warn!("listener did not drain within the grace period");
        }
    }
    let aborted = app.shutdown(GRACE).await;
    tracing::info!(aborted_runs = aborted, "shutdown complete");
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
        _ = recv(interrupt) => "SIGINT",
    }
}

async fn healthcheck(url: Option<&str>) -> ExitCode {
    let url = url.unwrap_or("http://127.0.0.1:19799/healthz");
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
