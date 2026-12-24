#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Opt-in release capacity experiment. No real provider, media server or existing database is used.
mod common;
#[path = "capacity/dataset.rs"]
mod dataset;
#[path = "capacity/measure.rs"]
mod measure;
#[path = "capacity/mock.rs"]
mod mock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::ConnectOptions;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::net::TcpListener;
use vane_cloud::account::Account;
use vane_core::{
    config::StaticConfig,
    enums::DriverKind,
    ids::{FileId, TaskId},
};
use vane_db::repos::{accounts, sync_tasks};
use vane_drivers::{Open115Driver, drive115::openapi::Open115Bases};
use vane_library::entity::SyncTask;
use vane_server::{App, BootstrapDeps, ReloadSource};

#[derive(Serialize, Deserialize, Clone)]
struct Config {
    database: String,
    root: PathBuf,
    wire: String,
    #[serde(with = "task_id")]
    task: TaskId,
    rule: String,
    admin: String,
    control: String,
    #[serde(default)]
    full_window: bool,
}
mod task_id {
    use super::*;
    pub fn serialize<S: serde::Serializer>(id: &TaskId, s: S) -> Result<S::Ok, S::Error> {
        id.as_uuid().serialize(s)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<TaskId, D::Error> {
        uuid::Uuid::deserialize(d).map(TaskId::from_uuid)
    }
}
async fn boot(c: &Config) -> Arc<App> {
    std::fs::create_dir_all(c.root.join("data")).unwrap();
    let env = common::test_env(&c.root.join("data"), &c.database);
    std::fs::write(c.root.join("data/master.key"), [9; 32]).unwrap();
    env.set("VANE_PROXY_LISTEN", "127.0.0.1:0");
    let cfg = StaticConfig::load_with(&Default::default(), &env, &[]).unwrap();
    let app = App::bootstrap_with(
        cfg,
        ReloadSource {
            cli: Default::default(),
            env: Box::new(env),
            default_paths: vec![],
        },
        BootstrapDeps {
            open115: Arc::new(Open115Driver::with_bases(Open115Bases::all(&c.wire), 1000).unwrap()),
            storage_overrides: vec![],
            web115: None,
            combined_auth: None,
            browser_sessions: None,
        },
    )
    .await
    .unwrap();
    if c.full_window {
        vane_server::library::suspend_for_test(&app).await;
    }
    app
}
async fn serve(listener: TcpListener, router: axum::Router) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    })
}
async fn api(app: &Arc<App>, method: &str, path: &str, body: Option<Value>) -> Value {
    let (status, value) =
        common::admin_call(app.clone(), method, path, Some("test-token"), body).await;
    assert!(
        (200..300).contains(&status),
        "{method} {path}: {status} {value}"
    );
    value
}

/// Child process isolates core RSS from dataset generation, mocks and load clients.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "capacity worker; launched only by offline_capacity"]
async fn capacity_core_worker() {
    tracing_subscriber::fmt()
        .with_env_filter("vane_library::materialize=debug,vane_library_adapter::materialize=debug,vane_db::repos::media_files=debug")
        .with_ansi(false)
        .without_time()
        .try_init()
        .unwrap();
    let config = std::env::var("VANE_CAPACITY_CHILD")
        .expect("only the capacity harness launches this worker");
    let c: Config = serde_json::from_slice(&std::fs::read(config).unwrap()).unwrap();
    let app = boot(&c).await;
    let mut playback = Vec::new();
    for addr in std::env::var("VANE_CAPACITY_LISTEN").unwrap().split(',') {
        let listener = TcpListener::bind(addr).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        playback.push(serve(listener, app.proxy.proxy_router(port)).await);
    }
    let admin = TcpListener::bind(&c.admin).await.unwrap();
    let admin_job = serve(
        admin,
        vane_server::admin::router(app.clone()).layer(axum::middleware::from_fn(
            vane_server::capacity_timing::measure,
        )),
    )
    .await;
    let control = TcpListener::bind(&c.control).await.unwrap();
    let queue =
        vane_library_adapter::Debouncer::new(Duration::from_secs(3600), Arc::new(QueueProbe));
    let sample_queue = queue.clone();
    let paths_app = app.clone();
    let task = c.task;
    let dispatch_app = app.clone();
    let stage_app = app.clone();
    let schedule = Arc::new(tokio::sync::Notify::new());
    let signal = schedule.clone();
    let router = axum::Router::new().route("/schedule", axum::routing::post(move || async move {
        signal.notify_one();
        axum::http::StatusCode::ACCEPTED
    })).route("/queue/{count}", axum::routing::post(move |axum::extract::Path(count): axum::extract::Path<usize>| {
        let queue = sample_queue.clone();
        async move {
            assert!([1000, 10_000, 100_000].contains(&count));
            let start = std::time::Instant::now();
            for _ in 0..2 { for i in 1..=count { queue.schedule(TaskId::from_uuid(uuid::Uuid::from_u128(i as u128))); } }
            axum::Json(json!({"pending":queue.pending_count(), "schedule_ms":start.elapsed().as_secs_f64()*1000.0}))
        }
    })).route("/paths", axum::routing::post(move || {
        let app = paths_app.clone();
        async move {
            let start = std::time::Instant::now();
            let paths = vane_db::repos::media_files::live_local_paths(&app.pool, task).await.unwrap();
            let millis = start.elapsed().as_secs_f64()*1000.0;
            tokio::time::sleep(Duration::from_secs(2)).await;
            axum::Json(json!({"count":paths.len(), "path_bytes":paths.iter().map(String::len).sum::<usize>(), "query_ms":millis}))
        }
    })).route("/dispatch/{id}", axum::routing::post(move |axum::extract::Path(id): axum::extract::Path<uuid::Uuid>| {
        let app = dispatch_app.clone();
        async move {
            tokio::spawn(async move { vane_server::library::dispatch_for_test(&app, id).await.unwrap(); });
            axum::http::StatusCode::ACCEPTED
        }
    })).route("/stage/{id}", axum::routing::post(move |axum::extract::Path(id): axum::extract::Path<uuid::Uuid>| {
        let app = stage_app.clone();
        async move {
            measure::prepare_listing(&app, id, task).await;
            axum::http::StatusCode::ACCEPTED
        }
    }));
    let control_job = serve(control, router).await;
    let (shutdown, rx) = tokio::sync::watch::channel(false);
    let mut scheduler = None;
    let prewarm = (!c.full_window).then(|| vane_server::prewarm::spawn(app.clone(), rx.clone()));
    // The parent uses an owned sentinel instead of signals to preserve shutdown checks.
    while !c.root.join("stop").exists() {
        tokio::select! {
            _ = schedule.notified(), if scheduler.is_none() => {
                scheduler = Some(vane_server::Scheduler::spawn(app.clone(), Default::default(), rx.clone()));
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
    if let Some(prewarm) = prewarm {
        shutdown.send(true).unwrap();
        let _ = prewarm.await;
    }
    if let Some(job) = scheduler {
        job.await.unwrap();
    }
    for listener in playback {
        listener.abort();
        let _ = listener.await;
    }
    admin_job.abort();
    control_job.abort();
    let _ = admin_job.await;
    let _ = control_job.await;
    app.shutdown(Duration::from_secs(5)).await;
}

struct QueueProbe;
#[async_trait::async_trait]
impl vane_library_adapter::RefreshNotifier for QueueProbe {
    async fn refresh(&self, _: TaskId) {
        panic!("queue probe is never due during capacity measurement");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "release capacity experiment; requires an isolated PostgreSQL 18 service and ps"]
async fn offline_capacity() {
    if cfg!(debug_assertions) {
        panic!("capacity measurements require --release");
    }
    let url = std::env::var("VANE_TEST_DATABASE_URL").expect("VANE_TEST_DATABASE_URL required");
    let admin = vane_db::connect(&url).await.unwrap();
    vane_db::pool::assert_server_capabilities(&admin)
        .await
        .unwrap();
    let name = format!("vane_capacity_{}", uuid::Uuid::now_v7().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let mut db_url = admin.connect_options().to_url_lossy();
    db_url.set_path(&format!("/{name}"));
    let outcome = tokio::spawn(experiment(db_url.to_string())).await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn experiment(database: String) {
    let root = tempfile::tempdir().unwrap();
    let videos = std::env::var("VANE_CAPACITY_VIDEOS")
        .ok()
        .map(|v| v.parse().unwrap())
        .unwrap_or(100_000);
    let data = Arc::new(dataset::Dataset::new(videos, root.path().join("library")));
    let wire = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let calls = Arc::new(mock::Calls::default());
    let wire_url = format!("http://{}", wire.local_addr().unwrap());
    let mock_job = serve(
        wire,
        mock::router(mock::MockState {
            data: data.clone(),
            calls: calls.clone(),
            delay: Duration::from_millis(25),
        }),
    )
    .await;
    let mut c = Config {
        database,
        root: root.path().into(),
        wire: wire_url,
        task: TaskId::generate(),
        rule: String::new(),
        admin: measure::unused_addr(),
        control: measure::unused_addr(),
        full_window: std::env::var("VANE_CAPACITY_FULL_WINDOW").as_deref() == Ok("1"),
    };
    let app = boot(&c).await;
    let account = Account::register(
        "capacity fixture",
        DriverKind::Open115,
        common::creds("fixture-access", "fixture-refresh", 7200),
    )
    .unwrap();
    accounts::insert(&app.pool, &account, &app.key)
        .await
        .unwrap();
    assert!(
        vane_db::repos::account_auth::bind_identity(&app.pool, account.id(), 1, "42")
            .await
            .unwrap()
    );
    let task = SyncTask::create(
        "capacity library",
        account.id(),
        FileId::new("9").unwrap(),
        "/Library",
        data.local_root.to_str().unwrap(),
        &[],
        255,
    )
    .unwrap();
    c.task = task.id();
    crate::common::insert_registered(&app.pool, &task, None).await;
    eprintln!(
        "capacity: preparing {videos} videos, {} companion files and {} directories",
        videos * 2,
        data.paths.len()
    );
    let started = std::time::Instant::now();
    dataset::seed(&app, task.id(), account.id(), data.clone()).await;
    let seed_secs = started.elapsed().as_secs_f64();
    let server=api(&app,"POST","/api/v1/media-servers",Some(json!({"name":"capacity Emby","server_kind":"EMBY","upstream_url":c.wire,"api_key":"fixture-media-admin","route_host":"capacity.fixture"}))).await;
    api(
        &app,
        "PUT",
        &format!("/api/v1/sync-tasks/{}/servers", task.id()),
        Some(json!([{"media_server_id":server["id"],"library_id":"lib"}])),
    )
    .await;
    let ports = (0..4).map(|_| measure::unused_addr()).collect::<Vec<_>>();
    let rule=api(&app,"POST","/api/v1/organizer/rules",Some(json!({"name":"capacity Inbox","account_id":account.id().to_string(),"source_dir_id":"10","source_dir_path":"/Inbox","target_dir_id":"20","target_dir_path":"/Archive","config":{"cleanup_mode":"KEEP"}}))).await;
    c.rule = rule["id"].as_str().unwrap().into();
    let size: i64 = sqlx::query_scalar("SELECT pg_database_size(current_database())")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    app.shutdown(Duration::from_secs(5)).await;
    drop(app);
    let config_path = root.path().join("worker.json");
    std::fs::write(&config_path, serde_json::to_vec(&c).unwrap()).unwrap();
    // This owned fixture file holds test-only credentials; never persisted in the report.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let report = measure::run(&c, &config_path, &ports, calls, seed_secs, size, videos).await;
    let output = std::env::var("VANE_CAPACITY_REPORT").expect("VANE_CAPACITY_REPORT required");
    std::fs::write(&output, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    eprintln!("capacity: report written to {output}");
    mock_job.abort();
    let _ = mock_job.await;
    assert!(
        report["checks"]["functional"].as_bool().unwrap(),
        "functional workload failed; inspect report"
    );
    assert!(
        report["checks"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(name, _)| *name != "functional")
            .all(|(_, check)| check["passed"] == true),
        "playback interference target failed; inspect report"
    );
}
