#![allow(clippy::unwrap_used, clippy::expect_used)]
//! T3.2 composition root, Admin API, scheduler and graceful shutdown against
//! PostgreSQL 18 (in-process router via `tower::ServiceExt`, wiremock for the
//! 115 device flow, mock `StorageDriver` for listings). `#[ignore]`; CI runs
//! them with `VANE_TEST_DATABASE_URL`.
use vane_library::enums::{SyncRunMode, SyncRunStatus};

#[path = "pg_admin/cloud_refresh.rs"]
mod cloud_refresh_cases;
#[path = "pg_admin/cloud_wait.rs"]
mod cloud_wait_cases;
mod common;
#[path = "pg_admin/console.rs"]
mod console_cases;
#[path = "pg_admin/controls.rs"]
mod controls;
#[path = "pg_admin/diagnostics.rs"]
mod diagnostic_cases;
#[path = "pg_admin/events.rs"]
mod event_cases;
#[path = "pg_admin/library.rs"]
mod library_cases;
#[path = "pg_admin/lifecycle.rs"]
mod lifecycle_cases;
#[path = "pg_admin/files.rs"]
mod managed_file_cases;
#[path = "pg_admin/media.rs"]
mod media_cases;
#[path = "pg_admin/observability.rs"]
mod observability_cases;
#[path = "pg_admin/offline_quota.rs"]
mod offline_quota_cases;
#[path = "pg_admin/offline_tasks.rs"]
mod offline_task_cases;
#[path = "pg_admin/organizer.rs"]
mod organizer_cases;
#[path = "pg_admin/organizer_execution.rs"]
mod organizer_execution_cases;
#[path = "pg_admin/organizer_naming.rs"]
mod organizer_naming_cases;
#[path = "pg_admin/policies.rs"]
mod policy_cases;
#[path = "pg_admin/prewarm.rs"]
mod prewarm_cases;
#[path = "pg_admin/recovery.rs"]
mod recovery_cases;
#[path = "pg_admin/roadmap.rs"]
mod roadmap_cases;
#[path = "pg_admin/server_patch.rs"]
mod server_patch_cases;
#[path = "pg_admin/sessions.rs"]
mod session_cases;
#[path = "pg_admin/settings.rs"]
mod settings_cases;
#[path = "pg_admin/shutdown.rs"]
mod shutdown_cases;
#[path = "pg_admin/single_scan.rs"]
mod single_scan_cases;
#[path = "pg_admin/webhook.rs"]
mod webhook_cases;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use common::*;
use sqlx::{ConnectOptions, PgPool};
use time::format_description::well_known::Rfc3339;
use vane_cloud::credentials::CredentialStore;
use vane_core::ids::{AccountId, TaskId};
use vane_db::{
    LockDomain, PgAdvisoryLockGuard,
    repos::{accounts, media_servers, sync_runs, sync_tasks},
};
use vane_drivers::{Open115Driver, drive115::openapi::Open115Bases};
use vane_server::{Scheduler, SchedulerConfig, SessionState};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

const TOKEN: &str = "test-token";

/// Device flow that is confirmed immediately and yields `AT-NEW`/`RT-NEW`.
async fn mount_instant_flow(wire: &MockServer) {
    mount_flow_for(wire, "12345").await;
}

async fn mount_flow_for(wire: &MockServer, uid: &str) {
    Mock::given(method("GET"))
        .and(path("/open/user/info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state":true,"code":0,"data":{"user_id":uid}
        })))
        .with_priority(100)
        .mount(wire)
        .await;
    Mock::given(method("POST"))
        .and(path("/open/authDeviceCode"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": 1, "code": 0, "errno": 0, "error": "",
            "data": {"uid": "u1", "time": 1, "qrcode": "https://115.com/s/u1", "sign": "s"}
        })))
        .mount(wire)
        .await;
    Mock::given(method("GET"))
        .and(path("/get/status/"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"state": 1, "code": 0, "data": {"status": 2}})),
        )
        .mount(wire)
        .await;
    Mock::given(method("POST"))
        .and(path("/open/deviceCodeToToken"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": 1, "code": 0, "errno": 0, "error": "",
            "data": {"access_token": "AT-NEW", "refresh_token": "RT-NEW", "expires_in": 7200}
        })))
        .mount(wire)
        .await;
}

struct Fixture {
    app: Arc<vane_server::App>,
    env: MapEnv,
    storage: Arc<MockDriver>,
    tag: String,
    _dir: tempfile::TempDir,
    _wire: Arc<MockServer>,
}

/// Real composition root against PostgreSQL; 115 at wiremock (instant
/// confirmed flow), listings/links through the mock `StorageDriver`.
async fn fixture(pool: &PgPool) -> Fixture {
    init_tracing();
    fixture_with(pool, |wire| Box::pin(mount_instant_flow(wire)))
        .await
        .0
}

/// [`fixture`] with control over the wiremock script mounted before bootstrap.
async fn fixture_with<F>(pool: &PgPool, setup: F) -> (Fixture, Arc<MockServer>)
where
    F: FnOnce(&MockServer) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>,
{
    fixture_with_sessions(pool, setup, None).await
}

async fn fixture_with_sessions<F>(
    pool: &PgPool,
    setup: F,
    sessions: Option<vane_server::combined_auth::Sessions>,
) -> (Fixture, Arc<MockServer>)
where
    F: FnOnce(&MockServer) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>,
{
    build_fixture(pool, setup, sessions, None).await
}

async fn build_fixture<F>(
    pool: &PgPool,
    setup: F,
    sessions: Option<vane_server::combined_auth::Sessions>,
    clock: Option<Arc<dyn vane_cloud::quota::Clock>>,
) -> (Fixture, Arc<MockServer>)
where
    F: FnOnce(&MockServer) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>,
{
    init_tracing();
    let wire = Arc::new(MockServer::start().await);
    setup(&wire).await;
    let open115 =
        Arc::new(Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 1000).unwrap());
    let storage = MockDriver::shared();
    storage.default_download("https://cdn.example/x.mkv", Some(7200));
    let dir = tempfile::tempdir().unwrap();
    let url = pool.connect_options().to_url_lossy();
    let env = test_env(dir.path(), url.as_str());
    // A test can restart against the same database with a fresh data directory.
    std::fs::write(dir.path().join("master.key"), [7; 32]).unwrap();
    let events = Arc::new(
        vane_drivers::drive115::web::WebClient::with_bases(&wire.uri(), &wire.uri(), &wire.uri())
            .unwrap(),
    );
    let app = bootstrap_with_quota_clock(
        env.clone(),
        open115,
        Arc::clone(&storage),
        Some(events),
        sessions,
        clock,
    )
    .await;
    configure_test_app_id(&app).await;
    (
        Fixture {
            app,
            env,
            storage,
            tag: uuid::Uuid::now_v7().simple().to_string(),
            _dir: dir,
            _wire: wire.clone(),
        },
        wire,
    )
}

async fn fixture_with_clock(pool: &PgPool, clock: Arc<dyn vane_cloud::quota::Clock>) -> Fixture {
    build_fixture(
        pool,
        |wire| Box::pin(mount_instant_flow(wire)),
        None,
        Some(clock),
    )
    .await
    .0
}

impl Fixture {
    /// For tests which need a persisted account without a device session.
    async fn insert_account(&self, name: &str) -> AccountId {
        let account = vane_cloud::account::Account::register(
            name,
            vane_core::enums::DriverKind::Open115,
            creds("AT-NEW", "RT-NEW", 7200),
        )
        .unwrap();
        accounts::insert(&self.app.pool, &account, &self.app.key)
            .await
            .unwrap();
        let uid = account.id().as_uuid().as_u64_pair().1.to_string();
        assert!(
            vane_db::repos::account_auth::bind_identity(&self.app.pool, account.id(), 1, &uid)
                .await
                .unwrap()
        );
        account.id()
    }

    fn root(&self) -> String {
        self._dir.path().to_str().unwrap().to_owned()
    }
}

/// Poll an async condition.
async fn until<F, Fut>(mut cond: F, max: Duration) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let start = Instant::now();
    while start.elapsed() < max {
        if cond().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cond().await
}

/// Terminal runs of a task (manual runs are asynchronous).
async fn terminal_runs(pool: &PgPool, t: TaskId) -> usize {
    sync_runs::list_for_task(pool, t, 50)
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.status()
                .is_ok_and(|s| !matches!(s, SyncRunStatus::Running | SyncRunStatus::PausedCooldown))
        })
        .count()
}

async fn wait_runs(pool: &PgPool, t: TaskId, n: usize) {
    assert!(
        until(
            // A terminal audit row is committed before post-run work releases
            // the task lock. Subsequent admin mutations need both to finish.
            || async { terminal_runs(pool, t).await >= n && !lock_held(pool, t.as_uuid()).await },
            Duration::from_secs(20)
        )
        .await,
        "expected at least {n} terminal run(s) and a released task lock"
    );
}

/// Whether the task-level advisory lock is currently held by someone else.
async fn lock_held(pool: &PgPool, id: uuid::Uuid) -> bool {
    match PgAdvisoryLockGuard::try_acquire(pool, LockDomain::SyncTask, id)
        .await
        .unwrap()
    {
        None => true,
        Some(g) => {
            g.unlock().await.unwrap();
            false
        }
    }
}

/// Wait until the session reached `exchanged`.
async fn wait_exchanged(app: &Arc<vane_server::App>, session: &str) {
    let state = Arc::new(Mutex::new(String::new()));
    let (a, s, st) = (Arc::clone(app), session.to_owned(), Arc::clone(&state));
    assert!(
        until(
            move || {
                let (a, s, st) = (Arc::clone(&a), s.clone(), Arc::clone(&st));
                async move {
                    match a.sessions.get(&s) {
                        Some(v) => {
                            *st.lock().unwrap() = format!("{:?}", v.state);
                            matches!(v.state, SessionState::Exchanged { .. })
                        }
                        None => false,
                    }
                }
            },
            Duration::from_secs(15),
        )
        .await,
        "session never reached exchanged (last state {:?})",
        state.lock().unwrap()
    );
}

/// Authorize an account through the device flow (instant confirmation).
async fn configure_test_app_id(app: &Arc<vane_server::App>) {
    if vane_db::repos::settings::open115_app_id(&app.pool)
        .await
        .unwrap()
        .is_none()
    {
        vane_db::repos::settings::set_open115_app_id(&app.pool, Some(100197369))
            .await
            .unwrap();
    }
}

async fn create_account(app: &Arc<vane_server::App>, name: &str) -> AccountId {
    configure_test_app_id(app).await;
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/device-code",
        Some(TOKEN),
        Some(serde_json::json!({ "account_name": name })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let session = body["session_id"].as_str().unwrap().to_owned();
    wait_exchanged(app, &session).await;
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/poll",
        Some(TOKEN),
        Some(serde_json::json!({ "session_id": session })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    AccountId::from_uuid(body["account_id"].as_str().unwrap().parse().unwrap())
}

/// Create a task through the Admin API. The local root must exist on disk
/// (`RootDir::open` never creates arbitrary roots): the helper creates it.
async fn create_task(
    app: &Arc<vane_server::App>,
    account: AccountId,
    local_root: String,
    budget: Option<serde_json::Value>,
) -> (TaskId, uuid::Uuid) {
    let mut options = serde_json::json!({});
    if let Some(b) = budget {
        options["delete_budget"] = b;
    }
    create_task_with_options(app, account, local_root, options).await
}

async fn create_task_with_options(
    app: &Arc<vane_server::App>,
    account: AccountId,
    local_root: String,
    options: serde_json::Value,
) -> (TaskId, uuid::Uuid) {
    std::fs::create_dir_all(&local_root).unwrap();
    let mut body = serde_json::json!({
        "name": format!("t-{}", uuid::Uuid::now_v7().simple()),
        "account_id": account.as_uuid(),
        "remote_root_id": "0",
        "remote_root_path": "/",
        "local_root": local_root
    });
    body.as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    let (status, task) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/sync-tasks",
        Some(TOKEN),
        Some(body),
    )
    .await;
    assert_eq!(status, 201, "{task}");
    let id: uuid::Uuid = task["id"].as_str().unwrap().parse().unwrap();
    (TaskId::from_uuid(id), id)
}

async fn trigger(app: &Arc<vane_server::App>, id: uuid::Uuid) -> (u16, serde_json::Value) {
    admin_call(
        Arc::clone(app),
        "POST",
        &format!("/api/v1/sync-tasks/{id}/run"),
        Some(TOKEN),
        Some(serde_json::json!({"mode":"FULL","directory":"/"})),
    )
    .await
}
/// Teardown for synthetic manual scans; production retention remains RESTRICT.
async fn delete_manual_fixture_task(pool: &PgPool, task: TaskId) {
    sqlx::query("DELETE FROM library_requests WHERE task_id=$1 AND source='manual'")
        .bind(task.as_uuid())
        .execute(pool)
        .await
        .unwrap();
    delete_fixture_row(pool, task).await.unwrap();
}
/// Trigger a run, tolerating the short window where the previous run has
/// completed but not yet released the task lock.
async fn trigger_when_free(app: &Arc<vane_server::App>, id: uuid::Uuid) {
    assert!(
        until(
            || async { trigger(app, id).await.0 == 202 },
            Duration::from_secs(10)
        )
        .await,
        "task stayed busy"
    );
}

#[tokio::test]
#[ignore]
async fn admin_api_requires_bearer_except_healthz() {
    with_database(|pool| async move {
    let fx = fixture(&pool).await;
    let app = &fx.app;

    let (status, body) = admin_call(Arc::clone(app), "GET", "/healthz", None, None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "ok");
    assert_eq!(body["database"], "up");

    for (method, uri) in [
        ("GET", "/api/v1/accounts"),
        ("GET", "/api/v1/sync-tasks"),
        ("GET", "/api/v1/media-servers"),
        ("GET", "/api/v1/sync-runs"),
        ("GET", "/api/v1/pending-deletes"),
    ] {
        let (status, _) = admin_call(Arc::clone(app), method, uri, None, None).await;
        assert_eq!(status, 401, "{method} {uri} without token");
        let (status, _) = admin_call(Arc::clone(app), method, uri, Some("wrong"), None).await;
        assert_eq!(status, 401, "{method} {uri} with wrong token");
    }
    let (status, body) = admin_call(
        Arc::clone(app),
        "GET",
        "/api/v1/accounts",
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    // Accounts are created only by the OAuth flow.
    for path in ["/api/v1/nodes","/api/v1/proxy-grants","/internal/v1/proxy/snapshot"] {
        assert_eq!(admin_call(app.clone(),"GET",path,Some(TOKEN),None).await.0,404);
    }
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts",
        Some(TOKEN),
        Some(serde_json::json!({ "name": "x" })),
    )
    .await;
    assert_eq!(status, 405, "{body}");
    // Bodies that fail validation are 400s, not panics.
    let (status, _) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/media-servers",
        Some(TOKEN),
        Some(serde_json::json!({"name": "x", "server_kind": "NOPE", "upstream_url": "http://e", "api_key": "k"})),
    )
    .await;
    assert_eq!(status, 400);
    }).await;
}

#[tokio::test]
#[ignore]
async fn device_flow_reserves_before_start_cancels_and_stops_on_429() {
    with_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| {
            Box::pin(async move {
                Mock::given(path("/open/authDeviceCode"))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .set_delay(Duration::from_millis(100))
                            .set_body_json(serde_json::json!({
                                "state":1,"data":{"uid":"u1","time":1,"qrcode":"qr","sign":"s"}
                            })),
                    )
                    .expect(2)
                    .mount(wire)
                    .await;
                Mock::given(path("/get/status/"))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .set_delay(Duration::from_secs(5))
                            .set_body_json(serde_json::json!({"state":1,"data":{"status":2}})),
                    )
                    .up_to_n_times(1)
                    .mount(wire)
                    .await;
                Mock::given(path("/get/status/"))
                    .respond_with(ResponseTemplate::new(429))
                    .expect(1)
                    .mount(wire)
                    .await;
                Mock::given(path("/open/deviceCodeToToken"))
                    .respond_with(ResponseTemplate::new(500))
                    .expect(0)
                    .mount(wire)
                    .await;
            })
        })
        .await;
        let route = "/api/v1/accounts/115/device-code";
        let start = || {
            admin_call(
                fx.app.clone(),
                "POST",
                route,
                Some(TOKEN),
                Some(serde_json::json!({"account_name":"protected"})),
            )
        };
        let (a, b) = tokio::join!(start(), start());
        let (ok, busy) = if a.0 == 200 { (a, b) } else { (b, a) };
        assert_eq!(ok.0, 200, "{}", ok.1);
        assert_eq!(busy.0, 409);
        let id = ok.1["session_id"].as_str().unwrap();
        assert!(
            until(
                || async {
                    wire.received_requests()
                        .await
                        .unwrap()
                        .iter()
                        .any(|r| r.url.path() == "/get/status/")
                },
                Duration::from_secs(2)
            )
            .await
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "DELETE",
                &format!("{route}/{id}"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            204
        );
        assert!(fx.app.sessions.get(id).is_none());
        let (status, next) = start().await;
        assert_eq!(status, 200, "{next}");
        let id = next["session_id"].as_str().unwrap();
        assert!(
            until(
                || async {
                    let view = serde_json::to_value(fx.app.sessions.get(id)).unwrap();
                    view["state"] == "failed"
                        && view["error"].as_str().is_some_and(|s| s.contains("限流"))
                },
                Duration::from_secs(2)
            )
            .await
        );
        wire.verify().await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn device_flow_creates_or_reauthorizes_only_after_confirmation() {
    with_database(|pool| async move {
    // scanned → confirmed → tokens (two exchanges: create + re-authorize).
    let (fx, _wire) = fixture_with(&pool, |wire| {
        Box::pin(async move {
            Mock::given(method("GET")).and(path("/open/user/info"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":true,"data":{"user_id":"00012345"}})))
                .expect(2).mount(wire).await;
            Mock::given(method("POST"))
                .and(path("/open/authDeviceCode"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "state": 1, "code": 0, "errno": 0, "error": "",
                    "data": {"uid": "u1", "time": 1, "qrcode": "https://115.com/s/u1", "sign": "s"}
                })))
                .mount(wire)
                .await;
            Mock::given(method("GET"))
                .and(path("/get/status/"))
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"state": 1, "code": 0, "data": {"status": 1}}),
                ))
                .up_to_n_times(1)
                .mount(wire)
                .await;
            Mock::given(method("GET"))
                .and(path("/get/status/"))
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"state": 1, "code": 0, "data": {"status": 2}}),
                ))
                .mount(wire)
                .await;
            Mock::given(method("POST"))
            .and(path("/open/deviceCodeToToken"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "state": 1, "code": 0, "errno": 0, "error": "",
                "data": {"access_token": "AT-NEW", "refresh_token": "RT-NEW", "expires_in": 7200}
            })))
            .expect(2)
            .mount(wire)
            .await;
        })
    })
    .await;
    let app = &fx.app;
    let name = format!("main-{}", fx.tag);

    // Start: nothing persisted yet.
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/device-code",
        Some(TOKEN),
        Some(serde_json::json!({ "account_name": name })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["qrcode_content"], "https://115.com/s/u1");
    let session = body["session_id"].as_str().unwrap().to_owned();
    let (_, accounts_now) = admin_call(
        Arc::clone(app),
        "GET",
        "/api/v1/accounts",
        Some(TOKEN),
        None,
    )
    .await;
    assert!(
        !accounts_now
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == name),
        "no account before confirmation"
    );
    // The first poll only reflects the in-memory state (scanned), never blocks.
    let (_, body) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/poll",
        Some(TOKEN),
        Some(serde_json::json!({ "session_id": session })),
    )
    .await;
    assert!(
        matches!(
            body["state"].as_str(),
            Some("pending" | "scanned" | "confirmed" | "exchanged")
        ),
        "{body}"
    );

    wait_exchanged(app, &session).await;
    let (_, accounts_now) = admin_call(
        Arc::clone(app),
        "GET",
        "/api/v1/accounts",
        Some(TOKEN),
        None,
    )
    .await;
    let list = accounts_now.as_array().unwrap();
    let created = list
        .iter()
        .filter(|a| a["name"] == name)
        .collect::<Vec<_>>();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["status"], "ACTIVE");
    let id = created[0]["id"].as_str().unwrap().to_owned();
    let store = vane_db::PgCredentialStore::new(pool.clone(), Arc::clone(&app.key));
    let creds = CredentialStore::load(&store, AccountId::from_uuid(id.parse().unwrap()))
        .await
        .unwrap();
    assert_eq!(creds.credentials().access_token().expose(), "AT-NEW");
    assert_eq!(creds.token_version(), 1);
    assert_eq!(vane_db::repos::account_auth::required_identity(&pool, AccountId::from_uuid(id.parse().unwrap())).await.unwrap().as_str(), "00012345");

    // Re-authorization targets the same row: REAUTH_REQUIRED → ACTIVE, version 2.
    accounts::set_status(
        &pool,
        AccountId::from_uuid(id.parse().unwrap()),
        vane_cloud::enums::AccountStatus::ReauthRequired,
    )
    .await
    .unwrap();
    // A stale refresh cooldown left by the dead token must not outlive the
    // re-authorisation.
    sqlx::query(
        "INSERT INTO account_quota_states (account_id, refresh_cooldown_until)
         VALUES ($1, NOW() + INTERVAL '10 minutes')
         ON CONFLICT (account_id) DO UPDATE SET refresh_cooldown_until = EXCLUDED.refresh_cooldown_until",
    )
    .bind(id.parse::<uuid::Uuid>().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/device-code",
        Some(TOKEN),
        Some(serde_json::json!({ "account_name": "ignored", "target_account_id": id.parse::<uuid::Uuid>().unwrap() })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let session = body["session_id"].as_str().unwrap().to_owned();
    wait_exchanged(app, &session).await;
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/poll",
        Some(TOKEN),
        Some(serde_json::json!({ "session_id": session })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["account_id"], id, "same account re-authorized");
    let (_, accounts_now) = admin_call(
        Arc::clone(app),
        "GET",
        "/api/v1/accounts",
        Some(TOKEN),
        None,
    )
    .await;
    let list = accounts_now.as_array().unwrap();
    assert_eq!(
        list.iter().filter(|a| a["name"] == name).count(),
        1,
        "no duplicate account"
    );
    let row = list.iter().find(|a| a["id"] == id).unwrap();
    assert_eq!(row["status"], "ACTIVE");
    assert_eq!(row["token_version"], 2);
    let cleared: Option<bool> = sqlx::query_scalar(
        "SELECT refresh_cooldown_until IS NULL FROM account_quota_states WHERE account_id = $1",
    )
    .bind(id.parse::<uuid::Uuid>().unwrap())
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(
        cleared,
        Some(true),
        "re-authorisation lifts the refresh cooldown"
    );
    // A new account may not reuse an existing name: refused before any QR.
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/device-code",
        Some(TOKEN),
        Some(serde_json::json!({ "account_name": name.clone() })),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    // Unknown target is rejected up front; unknown session is 404.
    let (status, _) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/device-code",
        Some(TOKEN),
        Some(serde_json::json!({ "account_name": "x", "target_account_id": uuid::Uuid::now_v7() })),
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/poll",
        Some(TOKEN),
        Some(serde_json::json!({ "session_id": "nope" })),
    )
    .await;
    assert_eq!(status, 404);
    // Deleting an account works once nothing references it.
    let (status, _) = admin_call(
        Arc::clone(app),
        "DELETE",
        &format!("/api/v1/accounts/{id}"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 204);
    }).await;
}

#[tokio::test]
#[ignore]
async fn sync_tasks_validate_roots_and_freeze_ownership_after_records() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        // Configuration assertions own dispatch; no periodic worker may allocate a run.
        vane_server::library::suspend_for_test(&fx.app).await;
        // Manual admission verifies the configured remote root before persisting.
        *fx.storage.ancestors.lock().unwrap() = Some(vec![(
            "100".into(),
            vec![
                ("0".into(), String::new()),
                ("50".into(), "media".into()),
                ("100".into(), "movies".into()),
            ],
        )]);
        let app = &fx.app;
        let account = fx.insert_account("roots").await;
        let account2 = fx.insert_account("other-roots").await;
        let root = fx.root();
        let create = |local: String, remote: String, account: AccountId| {
            let app = Arc::clone(app);
            async move {
                admin_call(
                    app,
                    "POST",
                    "/api/v1/sync-tasks",
                    Some(TOKEN),
                    Some(serde_json::json!({
                        "name": format!("t-{}", uuid::Uuid::now_v7().simple()),
                        "account_id": account.as_uuid(),
                        "remote_root_id": "100",
                        "remote_root_path": remote,
                        "local_root": local
                    })),
                )
                .await
            }
        };
        // Disjoint roots are accepted (the roots are created on disk first).
        std::fs::create_dir_all(format!("{root}/a")).unwrap();
        let (status, a) = create(format!("{root}/a"), "/media/movies".to_owned(), account).await;
        assert_eq!(status, 201, "{a}");
        let a_id = a["id"].as_str().unwrap().to_owned();
        // Same / nested local root → 409.
        for local in [
            format!("{root}/a"),
            format!("{root}/a/sub"),
            root.to_string(),
        ] {
            let (status, b) = create(local.clone(), "/other".to_owned(), account).await;
            assert_eq!(status, 409, "{local}: {b}");
        }
        // Same account, overlapping remote root → 409.
        for remote in ["/media/movies/sub", "/media", "/media/movies"] {
            let (status, b) = create(
                format!("{root}/b-{}", uuid::Uuid::now_v7().simple()),
                remote.to_owned(),
                account,
            )
            .await;
            assert_eq!(status, 409, "{remote}: {b}");
        }
        // Field problems are 400s, not 409s — only root overlap is a conflict.
        for (what, body) in [
            ("empty name", serde_json::json!({ "name": "  " })),
            (
                "relative local_root",
                serde_json::json!({ "local_root": "media/a" }),
            ),
            (
                "local_root with ..",
                serde_json::json!({ "local_root": format!("{root}/a/../b") }),
            ),
            (
                "relative remote_root_path",
                serde_json::json!({ "remote_root_path": "movies" }),
            ),
            (
                "max_component_bytes below 32",
                serde_json::json!({ "max_component_bytes": 16 }),
            ),
        ] {
            let mut req = serde_json::json!({
                "name": format!("t-{}", uuid::Uuid::now_v7().simple()),
                "account_id": account.as_uuid(),
                "remote_root_id": "100",
                "remote_root_path": "/media/other",
                "local_root": format!("{root}/c-{}", uuid::Uuid::now_v7().simple())
            });
            for (k, v) in body.as_object().unwrap() {
                req[k] = v.clone();
            }
            let (status, b) = admin_call(
                Arc::clone(app),
                "POST",
                "/api/v1/sync-tasks",
                Some(TOKEN),
                Some(req),
            )
            .await;
            assert_eq!(status, 400, "{what}: {b}");
            assert_eq!(b["error"]["code"], "bad_request", "{what}: {b}");
        }
        // Account PATCH validates before writing: an empty name changes nothing.
        let (status, before) = admin_call(
            Arc::clone(app),
            "GET",
            "/api/v1/accounts",
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200);
        let name_before = before
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == account.as_uuid().to_string())
            .and_then(|a| a["name"].as_str())
            .unwrap()
            .to_owned();
        for (body, code) in [
            (serde_json::json!({ "name": "" }), 400),
            (serde_json::json!({ "name": "x".repeat(129) }), 400),
            (serde_json::json!({ "list_qps": -1.0 }), 400),
            (serde_json::json!({ "status": "ZOMBIE" }), 400),
        ] {
            let (status, err) = admin_call(
                Arc::clone(app),
                "PATCH",
                &format!("/api/v1/accounts/{}", account.as_uuid()),
                Some(TOKEN),
                Some(body),
            )
            .await;
            assert_eq!(status, code, "{err}");
        }
        let (_, after) = admin_call(
            Arc::clone(app),
            "GET",
            "/api/v1/accounts",
            Some(TOKEN),
            None,
        )
        .await;
        let row = after
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == account.as_uuid().to_string())
            .unwrap();
        assert_eq!(row["name"], name_before, "no partial write");
        assert_eq!(row["status"], "ACTIVE");
        // Disabled tasks retain requests; force permits an explicit one-shot run.
        let (status, _) = admin_call(
            Arc::clone(app),
            "PATCH",
            &format!("/api/v1/sync-tasks/{a_id}"),
            Some(TOKEN),
            Some(serde_json::json!({ "enabled": false })),
        )
        .await;
        assert_eq!(status, 200);
        let (status, body) = admin_call(
            Arc::clone(app),
            "POST",
            &format!("/api/v1/sync-tasks/{a_id}/run"),
            Some(TOKEN),
            Some(serde_json::json!({"directory":"/"})),
        )
        .await;
        assert_eq!(status, 202, "{body}");
        vane_db::repos::library_requests::cancel(
            &app.pool,
            body["request_id"].as_str().unwrap().parse().unwrap(),
        )
        .await
        .unwrap();
        let (status, body) = admin_call(
            Arc::clone(app),
            "POST",
            &format!("/api/v1/sync-tasks/{a_id}/run"),
            Some(TOKEN),
            Some(serde_json::json!({ "force": true, "directory":"/" })),
        )
        .await;
        assert_eq!(status, 202, "{body}");
        library_cases::wait_state(
            app,
            body["request_id"].as_str().unwrap().parse().unwrap(),
            vane_library::State::Succeeded,
        )
        .await;
        let (status, _) = admin_call(
            Arc::clone(app),
            "PATCH",
            &format!("/api/v1/sync-tasks/{a_id}"),
            Some(TOKEN),
            Some(serde_json::json!({ "enabled": true })),
        )
        .await;
        assert_eq!(status, 200);
        // Another account may use the same remote root.
        std::fs::create_dir_all(format!("{root}/b")).unwrap();
        let (status, b) = create(format!("{root}/b"), "/media/movies".to_owned(), account2).await;
        assert_eq!(status, 201, "{b}");
        let b_id = b["id"].as_str().unwrap().to_owned();

        // A different account may share a remote path, but changing the
        // owner or moving into another task's local tree must fail atomically.
        for patch in [
            serde_json::json!({"local_root": format!("{root}/a/sub")}),
            serde_json::json!({"account_id": account.as_uuid()}),
        ] {
            let (status, error) = admin_call(
                app.clone(),
                "PATCH",
                &format!("/api/v1/sync-tasks/{b_id}"),
                Some(TOKEN),
                Some(patch),
            )
            .await;
            assert_eq!(status, 409, "{error}");
            assert_eq!(error["error"]["code"], "root_overlap");
        }

        // Ownership is mutable while the task has no records.
        std::fs::create_dir_all(format!("{root}/b2")).unwrap();
        let (status, body) = admin_call(
            Arc::clone(app),
            "PATCH",
            &format!("/api/v1/sync-tasks/{b_id}"),
            Some(TOKEN),
            Some(serde_json::json!({ "local_root": format!("{root}/b2") })),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["local_root"], format!("{root}/b2"));
        assert_eq!(body["account_id"], account2.to_string());

        // Records freeze ownership: mutable fields still pass, ownership → 409.
        sync_runs::start(
            &pool,
            TaskId::from_uuid(a_id.parse().unwrap()),
            SyncRunMode::Full,
            0,
            0,
        )
        .await
        .unwrap();
        let (status, body) = admin_call(
        Arc::clone(app),
        "PATCH",
        &format!("/api/v1/sync-tasks/{a_id}"),
        Some(TOKEN),
        Some(serde_json::json!({ "name": format!("renamed-{}", fx.tag), "soft_delete_scans": 3 })),
    )
    .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["name"], format!("renamed-{}", fx.tag));
        assert_eq!(body["has_records"], true);
        for (field, value) in [
            ("account_id", serde_json::json!(account2.as_uuid())),
            ("remote_root_id", serde_json::json!("999")),
            ("remote_root_path", serde_json::json!("/elsewhere")),
            ("local_root", serde_json::json!(format!("{root}/moved"))),
        ] {
            let (status, body) = admin_call(
                Arc::clone(app),
                "PATCH",
                &format!("/api/v1/sync-tasks/{a_id}"),
                Some(TOKEN),
                Some(serde_json::json!({ field: value })),
            )
            .await;
            assert_eq!(status, 409, "{field}: {body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("immutable"),
                "{body}"
            );
        }
        // An account with tasks cannot be deleted.
        let (status, _) = admin_call(
            Arc::clone(app),
            "DELETE",
            &format!("/api/v1/accounts/{}", account.as_uuid()),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 409);
        // Deletion releases both the task identity and the local root.
        let (status, _) = admin_call(
            Arc::clone(app),
            "DELETE",
            &format!("/api/v1/sync-tasks/{b_id}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 204);
        let (status, retired) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("/api/v1/sync-tasks/{b_id}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 404, "{retired}");

        let (status, b) = create(format!("{root}/b2"), "/media/movies".to_owned(), account2).await;
        assert_eq!(status, 201, "{b}");
        let (status, _) = admin_call(
            Arc::clone(app),
            "DELETE",
            &format!("/api/v1/accounts/{}", account2.as_uuid()),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 409);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn concurrent_task_root_registration_is_serialized_for_create_and_patch() {
    event_cases::with_event_database(|pool| async move {
    let fx = fixture(&pool).await;
    // Configuration assertions own dispatch; no periodic worker may allocate a run.
    vane_server::library::suspend_for_test(&fx.app).await;
    let app = Arc::clone(&fx.app);
    let account = fx.insert_account("root-race").await;
    let root = fx.root();

    for name in ["create-race/nested", "remote-race-one", "remote-race-two", "patch-one", "patch-two", "patch-race/nested"] {
        std::fs::create_dir_all(format!("{root}/{name}")).unwrap();
    }
    let make_create = |local: String, remote: String| {
        let app = Arc::clone(&app);
        async move {
            admin_call(
                app,
                "POST",
                "/api/v1/sync-tasks",
                Some(TOKEN),
                Some(serde_json::json!({
                    "name": format!("race-{}", uuid::Uuid::now_v7().simple()),
                    "account_id": account.as_uuid(),
                    "remote_root_id": (uuid::Uuid::now_v7().as_u128() % 9_000_000_000_000_000_000 + 1).to_string(),
                    "remote_root_path": remote,
                    "local_root": local
                })),
            )
            .await
        }
    };
    let (left, right) = tokio::join!(
        make_create(format!("{root}/create-race"), "/remote-left".to_owned()),
        make_create(
            format!("{root}/create-race/nested"),
            "/remote-right".to_owned()
        ),
    );
    let statuses = [left.0, right.0];
    assert!(statuses.contains(&201), "{statuses:?}: {left:?} {right:?}");
    assert!(statuses.contains(&409), "{statuses:?}: {left:?} {right:?}");

    let (left, right) = tokio::join!(
        make_create(format!("{root}/remote-race-one"), "/remote-race".to_owned()),
        make_create(
            format!("{root}/remote-race-two"),
            "/remote-race/nested".to_owned()
        ),
    );
    let statuses = [left.0, right.0];
    assert!(statuses.contains(&201), "{statuses:?}: {left:?} {right:?}");
    assert!(statuses.contains(&409), "{statuses:?}: {left:?} {right:?}");

    let create_disjoint = |suffix: &'static str, remote: &'static str| {
        let app = Arc::clone(&app);
        let root = root.clone();
        async move {
            admin_call(
                app,
                "POST",
                "/api/v1/sync-tasks",
                Some(TOKEN),
                Some(serde_json::json!({
                    "name": format!("patch-{suffix}-{}", uuid::Uuid::now_v7().simple()),
                    "account_id": account.as_uuid(),
                    "remote_root_id": (uuid::Uuid::now_v7().as_u128() % 9_000_000_000_000_000_000 + 1).to_string(),
                    "remote_root_path": remote,
                    "local_root": format!("{root}/patch-{suffix}")
                })),
            )
            .await
        }
    };
    let (first_status, first) = create_disjoint("one", "/patch-one").await;
    let (second_status, second) = create_disjoint("two", "/patch-two").await;
    assert_eq!(first_status, 201, "{first}");
    assert_eq!(second_status, 201, "{second}");
    let first_id = first["id"].as_str().unwrap().to_owned();
    let second_id = second["id"].as_str().unwrap().to_owned();
    let target = format!("{root}/patch-race");
    let patch = |id: String, nested: bool| {
        let app = Arc::clone(&app);
        let target = if nested {
            format!("{target}/nested")
        } else {
            target.clone()
        };
        async move {
            admin_call(
                app,
                "PATCH",
                &format!("/api/v1/sync-tasks/{id}"),
                Some(TOKEN),
                Some(serde_json::json!({"local_root": target})),
            )
            .await
        }
    };
    let (first, second) = tokio::join!(patch(first_id, false), patch(second_id, true));
    let statuses = [first.0, second.0];
    assert!(
        statuses.contains(&200),
        "{statuses:?}: {first:?} {second:?}"
    );
    assert!(
        statuses.contains(&409),
        "{statuses:?}: {first:?} {second:?}"
    );
    fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn run_trigger_persists_while_busy_and_completes_the_same_request() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("acct-{}", fx.tag)).await;
        set_listing(&fx.storage, vec![]);
        let (t, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;

        // Hold the task lock: acceptance persists without allocating an execution.
        let guard = PgAdvisoryLockGuard::acquire(&pool, LockDomain::SyncTask, id)
            .await
            .unwrap();
        let (status, body) = admin_call(
            Arc::clone(app),
            "POST",
            &format!("/api/v1/sync-tasks/{id}/run"),
            Some(TOKEN),
            Some(serde_json::json!({ "force": false, "directory":"/" })),
        )
        .await;
        assert_eq!(status, 202, "{body}");
        let request: uuid::Uuid = body["request_id"].as_str().unwrap().parse().unwrap();
        vane_server::library::dispatch_for_test(app, request)
            .await
            .unwrap();
        assert!(
            sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(request))
                .await
                .unwrap()
                .is_none()
        );
        guard.unlock().await.unwrap();

        library_cases::wait_state(app, request, vane_library::State::Succeeded).await;
        wait_runs(&pool, t, 1).await;
        let (status, runs) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("/api/v1/sync-runs?task_id={id}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200, "{runs}");
        assert_eq!(runs[0]["status"], "COMPLETED");
        assert_eq!(runs[0]["run_seq"], 1);
        let (status, _) = admin_call(
            Arc::clone(app),
            "GET",
            "/api/v1/sync-runs",
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200);
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn run_history_filters_and_cursor_survive_new_runs_and_timestamp_ties() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("history-{}", fx.tag)).await;
        let (task, id) = create_task(app, account, format!("{}/history", fx.root()), None).await;
        let mut ids = Vec::new();
        for _ in 0..5 {
            let run = sync_runs::start(&pool, task, SyncRunMode::Full, 0, 0)
                .await
                .unwrap();
            sync_runs::set_status(&pool, run.id, SyncRunStatus::Completed, None)
                .await
                .unwrap();
            ids.push(run.id.as_uuid());
        }
        // Same timestamp: UUID is the deterministic tie-breaker, not task run_seq.
        sqlx::query("UPDATE sync_runs SET started_at = '2026-01-01T00:00:00Z' WHERE task_id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        let query = format!("/api/v1/sync-runs?task_id={id}&status=COMPLETED&mode=FULL&limit=2");
        let (status, first) = admin_call(Arc::clone(app), "GET", &query, Some(TOKEN), None).await;
        assert_eq!(status, 200, "{first}");
        let values = |rows: &serde_json::Value| {
            rows.as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap().parse::<uuid::Uuid>().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(values(&first), ids[..2]);
        let arrival = sync_runs::start(&pool, task, SyncRunMode::Full, 0, 0)
            .await
            .unwrap();
        sync_runs::set_status(&pool, arrival.id, SyncRunStatus::Completed, None)
            .await
            .unwrap();
        let new = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        let (status, second) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("{query}&before={}", ids[1]),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200, "{second}");
        assert_eq!(values(&second), ids[2..4]);
        let (_, last) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("{query}&before={}", ids[3]),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(values(&last), ids[4..]);
        let (_, filtered) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("/api/v1/sync-runs?task_id={id}&status=RUNNING&mode=INCREMENTAL"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(values(&filtered), vec![new.id.as_uuid()]);
        let (_, no_match) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("/api/v1/sync-runs?task_id={id}&status=RUNNING&mode=FULL"),
            Some(TOKEN),
            None,
        )
        .await;
        assert!(values(&no_match).is_empty());
        let (_, other_task) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("/api/v1/sync-runs?task_id={}", uuid::Uuid::now_v7()),
            Some(TOKEN),
            None,
        )
        .await;
        assert!(values(&other_task).is_empty());
        let (_, missing_cursor) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("{query}&before={}", uuid::Uuid::now_v7()),
            Some(TOKEN),
            None,
        )
        .await;
        assert!(values(&missing_cursor).is_empty());
        let (_, end) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("{query}&before={}", ids[4]),
            Some(TOKEN),
            None,
        )
        .await;
        assert!(values(&end).is_empty());
        let (_, clamped) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("/api/v1/sync-runs?task_id={id}&limit=0"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(clamped.as_array().unwrap().len(), 1);
        let (_, latest) = admin_call(Arc::clone(app), "GET", &query, Some(TOKEN), None).await;
        assert_eq!(latest[0]["id"], arrival.id.as_uuid().to_string());
        for invalid in ["status=INVALID", "mode=INVALID", "before=not-a-uuid"] {
            let (status, _) = admin_call(
                Arc::clone(app),
                "GET",
                &format!("/api/v1/sync-runs?{invalid}"),
                Some(TOKEN),
                None,
            )
            .await;
            assert_eq!(status, 400);
        }
        let (status, _) = admin_call(Arc::clone(app), "GET", &query, None, None).await;
        assert_eq!(status, 401);
        delete_fixture_row(&pool, task).await.unwrap();
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn pending_deletes_approve_and_reject_through_the_api() {
    with_database(|pool| async move {
    let fx = fixture(&pool).await;
    let app = &fx.app;
    let account = create_account(app, &format!("acct-{}", fx.tag)).await;
    set_listing(
        &fx.storage,
        vec![sfile("7001", "A.mkv", 100 * 1024 * 1024, "pca")],
    );
    let strict = serde_json::json!({
        "video": { "max_count": 0, "min_count": 0, "percent": 0 },
        "meta": { "max_count": 0, "min_count": 0, "percent": 0 }
    });
    let (t, id) = create_task(app, account, format!("{}/lib", fx.root()), Some(strict)).await;
    let file_path = format!("{}/lib/A.strm", fx.root());

    // Run 1 materialises; runs 2 + 3 see the file gone → grace → frozen.
    let (status, _) = trigger(app, id).await;
    assert_eq!(status, 202);
    wait_runs(&pool, t, 1).await;
    assert!(std::path::Path::new(&file_path).exists());
    set_listing(&fx.storage, vec![]);
    fx.storage
        .presence_results
        .lock()
        .unwrap()
        .extend(std::iter::repeat_n(
            vane_drivers::ObjectPresence::Missing,
            32,
        ));
    for n in [2, 3] {
        app.engine
            .run_scoped_full(t, "", vane_library_adapter::RunOptions::default())
            .await
            .unwrap();
        wait_runs(&pool, t, n).await;
        sqlx::query(
            "UPDATE media_files SET last_seen_at=now()-interval '26 hours' WHERE task_id=$1",
        )
        .bind(t.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE library_missing m SET first_missing_at=now()-interval '25 hours' FROM media_files f WHERE f.id=m.media_file_id AND f.task_id=$1").bind(t.as_uuid()).execute(&pool).await.unwrap();
    }
    let pending_uri = format!("/api/v1/pending-deletes?task_id={id}");
    let (status, pending) =
        admin_call(Arc::clone(app), "GET", &pending_uri, Some(TOKEN), None).await;
    assert_eq!(status, 200, "{pending}");
    assert_eq!(pending.as_array().unwrap().len(), 1, "{pending}");
    assert!(std::path::Path::new(&file_path).exists());

    // Reject keeps the file and protects it.
    let (status, report) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/pending-deletes/reject",
        Some(TOKEN),
        Some(serde_json::json!({ "task_id": id })),
    )
    .await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["resolved"].as_array().unwrap().len(), 1);
    assert!(std::path::Path::new(&file_path).exists());
    let (_, pending) = admin_call(Arc::clone(app), "GET", &pending_uri, Some(TOKEN), None).await;
    assert_eq!(pending.as_array().unwrap().len(), 0);

    // Unprotect, establish new independent grace, then approve via current ID.
    sqlx::query("UPDATE media_files SET delete_protected = FALSE WHERE task_id = $1")
        .bind(t.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM library_missing WHERE media_file_id IN (SELECT id FROM media_files WHERE task_id=$1)").bind(t.as_uuid()).execute(&pool).await.unwrap();
    for n in [4, 5] {
        app.engine
            .run_scoped_full(t, "", vane_library_adapter::RunOptions::default())
            .await
            .unwrap();
        wait_runs(&pool, t, n).await;
        sqlx::query(
            "UPDATE media_files SET last_seen_at=now()-interval '26 hours' WHERE task_id=$1",
        )
        .bind(t.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE library_missing m SET first_missing_at=now()-interval '25 hours' FROM media_files f WHERE f.id=m.media_file_id AND f.task_id=$1").bind(t.as_uuid()).execute(&pool).await.unwrap();
    }
    let (status, pending) =
        admin_call(Arc::clone(app), "GET", &pending_uri, Some(TOKEN), None).await;
    assert_eq!(status, 200);
    assert_eq!(pending.as_array().unwrap().len(), 1, "{pending}");
    // An explicit empty id list selects nothing (400) — never "all": a client
    // whose filter matched no entry must not approve every frozen deletion.
    for (route, extra) in [
        ("approve", serde_json::json!({})),
        ("reject", serde_json::json!({})),
    ] {
        let mut body = serde_json::json!({ "task_id": id, "ids": [] });
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let (status, err) = admin_call(
            Arc::clone(app),
            "POST",
            &format!("/api/v1/pending-deletes/{route}"),
            Some(TOKEN),
            Some(body),
        )
        .await;
        assert_eq!(status, 400, "{route}: {err}");
        assert_eq!(err["error"]["code"], "bad_request");
    }
    assert!(std::path::Path::new(&file_path).exists());
    let (_, pending) = admin_call(Arc::clone(app), "GET", &pending_uri, Some(TOKEN), None).await;
    assert_eq!(pending.as_array().unwrap().len(), 1, "entry untouched");
    let (status, report) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/pending-deletes/approve",
        Some(TOKEN),
        Some(serde_json::json!({ "task_id": id })),
    )
    .await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["resolved"].as_array().unwrap().len(), 1, "{report}");
    assert!(
        !std::path::Path::new(&file_path).exists(),
        "approved file unlinked"
    );
    }).await;
}

#[tokio::test]
#[ignore]
async fn metrics_export_valid_persisted_quota_before_the_first_admission() {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    with_database(|pool| async move {
    let fx = fixture(&pool).await;
    let app = &fx.app;
    let id = fx.insert_account("scrape").await;
    let snapshot = serde_json::json!({"limits":{"qpm":20,"qph":0},"windows":{"minute":5,"hour":2},"breakers":{"sync":{"state":"open","effective_factor":0.5}}});
    accounts::update_window_snapshot(&pool, id, &snapshot)
        .await
        .unwrap();
    assert!(app.governor.snapshot(id).is_none());
    let response = vane_server::admin::router(app.clone())
        .oneshot(
            http::Request::builder()
                .uri("/metrics")
                .header("Authorization", format!("Bearer {TOKEN}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body = String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains(&format!(
        "vane_quota_window_utilization_ratio{{account=\"{id}\",window=\"minute\"}} 0.25"
    )));
    assert!(!body.contains(&format!("account=\"{id}\",window=\"hour\"")));
    assert!(body.contains(&format!(
        "vane_breaker_state{{account=\"{id}\",domain=\"sync\",state=\"open\"}} 1"
    )));
    assert!(!body.contains(&format!("account=\"{id}\",domain=\"playback\"")));
    assert!(body.contains(&format!(
        "vane_build_info{{version=\"{}\",revision=\"{}\"}} 1",
        env!("CARGO_PKG_VERSION"),
        vane_server::BUILD_REVISION
    )));
    assert!(body.contains("vane_lock_limit{lane=\"background\"} 4"));
    assert!(body.contains("vane_lock_limit{lane=\"refresh\"} 2"));
    assert!(body.contains("vane_db_pool_connections{pool=\"query\"}"));
    assert!(body.contains("vane_lock_waiting{lane=\"background\"} 0"));
    for line in body
        .lines()
        .filter(|l| l.starts_with("# TYPE ") && l.ends_with(" gauge"))
    {
        let name = line.split_whitespace().nth(2).unwrap();
        assert!(body.contains(&format!("# HELP {name} ")));
        assert!(body.lines().any(|l| l.starts_with(name)));
    }
    }).await;
}

#[tokio::test]
#[ignore]
async fn sighup_reload_swaps_proxy_policy_engine_policy_and_admin_token() {
    with_database(|pool| async move {
        let wire = MockServer::start().await;
        let open115 =
            Arc::new(Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 1000).unwrap());
        let storage = MockDriver::shared();
        let dir = tempfile::tempdir().unwrap();
        let url = pool.connect_options().to_url_lossy();
        let env = test_env(dir.path(), url.as_str());
        let app = bootstrap_app(env.clone(), open115, storage).await;
        assert_eq!(app.proxy.cfg().internal_bases.len(), 1);
        assert_eq!(app.engine.policy().internal_base_aliases.len(), 0);
        assert_eq!(
            admin_call(app.clone(), "GET", "/metrics", None, None)
                .await
                .0,
            401
        );
        assert_eq!(
            admin_call(app.clone(), "GET", "/metrics", Some(TOKEN), None)
                .await
                .0,
            200
        );
        env.set("VANE_METRICS_UNAUTHENTICATED", "true");
        app.reload_config().unwrap();
        assert_eq!(
            admin_call(app.clone(), "GET", "/metrics", None, None)
                .await
                .0,
            200
        );
        assert_eq!(
            admin_call(app.clone(), "GET", "/api/v1/accounts", None, None)
                .await
                .0,
            401
        );
        env.set("VANE_METRICS_UNAUTHENTICATED", "false");
        app.reload_config().unwrap();
        assert_eq!(
            admin_call(app.clone(), "GET", "/metrics", None, None)
                .await
                .0,
            401
        );

        env.set(
            "VANE_INTERNAL_BASE_ALIASES",
            "http://192.168.1.10:19798, http://old.lan:19798",
        );
        env.set("VANE_TRUSTED_PROXY_HOPS", "2");
        env.set("VANE_ADMIN_TOKEN", "rotated-token");
        let new = app.reload_config().unwrap();
        assert_eq!(new.internal_base_aliases.len(), 2);
        assert_eq!(
            app.proxy.cfg().internal_bases.len(),
            3,
            "canonical + 2 aliases"
        );
        assert_eq!(app.proxy.cfg().trusted_proxy_hops, 2);
        assert_eq!(app.engine.policy().internal_base_aliases.len(), 2);
        // The admin token rotates live.
        let (status, _) = admin_call(
            Arc::clone(&app),
            "GET",
            "/api/v1/accounts",
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 401);
        let (status, _) = admin_call(
            Arc::clone(&app),
            "GET",
            "/api/v1/accounts",
            Some("rotated-token"),
            None,
        )
        .await;
        assert_eq!(status, 200);
        // An invalid reload keeps the running configuration.
        env.set("VANE_INTERNAL_BASE", "not a url");
        assert!(app.reload_config().is_err());
        assert_eq!(app.proxy.cfg().internal_bases.len(), 3);
        let _ = pool;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn scheduler_preserves_legacy_paused_runs_and_flags_expired_refresh_tokens() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("acct-{}", fx.tag)).await;
        set_listing(&fx.storage, vec![]);
        let (t, _) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        // Listings must not start for an unowned paused run.
        set_listing_delay(&fx.storage, Duration::from_secs(2));
        // A resumable paused run with no cooldown, and an expiring refresh token.
        let run = sync_runs::start(&pool, t, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        sync_runs::commit_page(&pool, run.id, &[], &serde_json::json!({ "next_offset": 0 }))
            .await
            .unwrap();
        sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();

        let scheduler = Scheduler::new(Arc::clone(app), SchedulerConfig::default());
        scheduler.tick().await;
        assert_eq!(
            sync_runs::list_for_task(&pool, t, 5).await.unwrap().len(),
            1,
            "paused run retains its identity"
        );
        scheduler.tick().await;
        assert_eq!(
            sync_runs::list_for_task(&pool, t, 5).await.unwrap().len(),
            1,
            "second tick never layers a new run"
        );
        let (_, runs) = admin_call(
            Arc::clone(app),
            "GET",
            &format!("/api/v1/sync-runs?task_id={}", t.as_uuid()),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(
            runs.as_array().unwrap().len(),
            1,
            "legacy run preserved, no new run"
        );
        assert_eq!(runs[0]["status"], "PAUSED_COOLDOWN");
        // A disabled task is never dispatched.
        let (status, _) = admin_call(
            Arc::clone(app),
            "PATCH",
            &format!("/api/v1/sync-tasks/{}", t.as_uuid()),
            Some(TOKEN),
            Some(serde_json::json!({ "enabled": false })),
        )
        .await;
        assert_eq!(status, 200);
        let run = sync_runs::start(&pool, t, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        scheduler.tick().await;
        assert_eq!(
            sync_runs::get(&pool, run.id).await.unwrap().unwrap().status,
            "PAUSED_COOLDOWN"
        );

        // An expired refresh token flips the account to REAUTH_REQUIRED.
        sqlx::query(
            "UPDATE accounts SET refresh_token_expires_at = NOW() - INTERVAL '1 day' WHERE id = $1",
        )
        .bind(account.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        scheduler.tick().await;
        assert_eq!(
            accounts::get(&pool, account).await.unwrap().unwrap().status,
            "ACTIVE",
            "an out-of-band expiry change does not force a scan on every tick"
        );
        // Startup always checks immediately, independent of the old scheduler.
        let scheduler = Scheduler::new(Arc::clone(app), SchedulerConfig::default());
        scheduler.tick().await;
        let row = accounts::get(&pool, account).await.unwrap().unwrap();
        assert_eq!(
            row.status,
            vane_cloud::enums::AccountStatus::ReauthRequired.as_str()
        );

        // An inactive account and its legacy paused runs remain untouched.
        let (status, _) = admin_call(
            Arc::clone(app),
            "PATCH",
            &format!("/api/v1/sync-tasks/{}", t.as_uuid()),
            Some(TOKEN),
            Some(serde_json::json!({ "enabled": true })),
        )
        .await;
        assert_eq!(status, 200);
        let run = sync_runs::start(&pool, t, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        scheduler.tick().await;
        let row = sync_runs::get(&pool, run.id).await.unwrap().unwrap();
        assert_eq!(row.status, "PAUSED_COOLDOWN");
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn full_cron_is_rejected_and_legacy_values_never_dispatch() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = fx.insert_account("full-cron").await;
        let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        let (status, _) = admin_call(
            app.clone(),
            "PATCH",
            &format!("/api/v1/sync-tasks/{id}"),
            Some(TOKEN),
            Some(serde_json::json!({"cron_expr":"*/30 * * * *"})),
        )
        .await;
        assert_eq!(status, 400);
        sqlx::query("UPDATE sync_tasks SET cron_expr='* * * * * *' WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let (status, snapshot) = admin_call(
            app.clone(),
            "GET",
            &format!("/api/v1/sync-tasks/{id}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(snapshot.get("cron_expr"), Some(&serde_json::Value::Null));
        let scheduler = Scheduler::new(app.clone(), SchedulerConfig::default());
        scheduler.tick().await;
        let cursors: i64 =
            sqlx::query_scalar("SELECT count(*) FROM library_cron_cursors WHERE task_id=$1")
                .bind(task.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(cursors, 0);
        assert!(
            sync_runs::list_for_task(&pool, task, 5)
                .await
                .unwrap()
                .is_empty()
        );
        let run = sync_runs::start(&pool, task, SyncRunMode::Full, 0, 0)
            .await
            .unwrap();
        sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        scheduler.tick().await;
        assert_eq!(
            sync_runs::get(&pool, run.id).await.unwrap().unwrap().status,
            "PAUSED_COOLDOWN"
        );
        sqlx::query("UPDATE sync_tasks SET cron_expr=NULL WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn incremental_cron_is_independent_and_watermark_is_read_only() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        // This case checks configuration and read-only watermarks. The persistent
        // worker now observes incremental schedules; dispatch and busy behavior
        // are covered separately, so it must not race these PATCH assertions.
        vane_server::library::suspend_for_test(app).await;
        let account = fx.insert_account("incremental-patch").await;
        set_listing(&fx.storage, vec![]);

        // Creation accepts the incremental schedule under the same contract: a
        // 5-field expression is stored normalised, the full-scan schedule stays
        // NULL, and a fresh task reports a NULL watermark (never a 1970 epoch).
        // A dedicated account: the main task below also takes root `/`, and two
        // `/` roots on one account are a 409.
        let inc_account = fx.insert_account("incremental-create").await;
        let inc_root = format!("{}/lib-inc", fx.root());
        std::fs::create_dir_all(&inc_root).unwrap();
        let created = |name: &str, expr: &str, root: &str| {
            admin_call(
                Arc::clone(app),
                "POST",
                "/api/v1/sync-tasks",
                Some(TOKEN),
                Some(serde_json::json!({
                    "name": name,
                    "account_id": inc_account.as_uuid(),
                    "remote_root_id": "0",
                    "remote_root_path": "/",
                    "local_root": root,
                    "incremental_cron_expr": expr
                })),
            )
        };
        // Garbage at creation is a 400 that names the offending key. It runs
        // before the valid POST on purpose: root governance precedes field
        // validation, and a second `/` root for the same account would be a 409.
        let (status, err) = created(&format!("t-bad-{}", fx.tag), "every tuesday", &inc_root).await;
        assert_eq!(status, 400, "{err}");
        let message = err["error"]["message"].as_str().unwrap();
        assert!(message.contains("incremental_cron_expr"), "{message}");
        assert!(
            !message.contains(" cron_expr "),
            "must not blame cron_expr: {message}"
        );
        assert!(
            sync_tasks::list_for_account(&pool, inc_account)
                .await
                .unwrap()
                .is_empty(),
            "nothing was created"
        );

        let (status, task) = created(&format!("t-inc-{}", fx.tag), "*/15 * * * *", &inc_root).await;
        assert_eq!(status, 201, "{task}");
        assert_eq!(task["incremental_cron_expr"], "0 */15 * * * *");
        assert!(task["cron_expr"].is_null(), "{task}");
        assert!(task["incremental_watermark"].is_null(), "{task}");
        let inc_id: uuid::Uuid = task["id"].as_str().unwrap().parse().unwrap();
        let row = sync_tasks::get_row(&pool, TaskId::from_uuid(inc_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.incremental_cron_expr.as_deref(), Some("0 */15 * * * *"));

        let (t, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        let patch = |body: serde_json::Value| {
            let app = Arc::clone(app);
            async move {
                admin_call(
                    app,
                    "PATCH",
                    &format!("/api/v1/sync-tasks/{id}"),
                    Some(TOKEN),
                    Some(body),
                )
                .await
            }
        };
        let get = || async {
            admin_call(
                Arc::clone(app),
                "GET",
                &format!("/api/v1/sync-tasks/{id}"),
                Some(TOKEN),
                None,
            )
            .await
        };

        // Five-field input gains a seconds field, and a
        // fresh task reports a NULL watermark (never a 1970 epoch).
        let (status, task) =
            patch(serde_json::json!({ "incremental_cron_expr": "*/10 * * * *" })).await;
        assert_eq!(status, 200, "{task}");
        assert_eq!(task["incremental_cron_expr"], "0 */10 * * * *");
        assert_eq!(
            task["cron_expr"],
            serde_json::Value::Null,
            "full-scan schedule untouched"
        );
        assert_eq!(task["incremental_watermark"], serde_json::Value::Null);
        // Garbage is refused before anything is written.
        let (status, err) =
            patch(serde_json::json!({ "incremental_cron_expr": "every tuesday" })).await;
        assert_eq!(status, 400, "{err}");
        let (_, task) = get().await;
        assert_eq!(
            task["incremental_cron_expr"], "0 */10 * * * *",
            "unchanged by refused patches"
        );

        // The two keys are independent: clearing `cron_expr` never touches the
        // incremental schedule, and `null` on the incremental key clears only it.
        let (status, task) = patch(serde_json::json!({ "cron_expr": null })).await;
        assert_eq!(status, 200, "{task}");
        assert_eq!(
            task["incremental_cron_expr"], "0 */10 * * * *",
            "clearing cron_expr leaves the incremental schedule alone: {task}"
        );
        assert!(task["cron_expr"].is_null(), "{task}");
        let (status, task) = patch(serde_json::json!({ "incremental_cron_expr": null })).await;
        assert_eq!(status, 200, "{task}");
        assert!(task["incremental_cron_expr"].is_null(), "{task}");
        let row = sync_tasks::get_row(&pool, t).await.unwrap().unwrap();
        assert_eq!(
            row.incremental_cron_expr, None,
            "cleared in the database too"
        );
        assert_eq!(row.incremental_watermark, None);

        // The watermark is advanced only by its dedicated statement and then shows
        // up RFC 3339-encoded; a PATCH never resets it.
        let wm = time::OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
        assert!(
            sync_tasks::update_incremental_watermark(&pool, t, wm)
                .await
                .unwrap()
        );
        assert!(
            !sync_tasks::update_incremental_watermark(&pool, t, wm - time::Duration::seconds(1))
                .await
                .unwrap(),
            "older candidates never move the cursor"
        );
        let (status, task) =
            patch(serde_json::json!({ "incremental_cron_expr": "0 */5 * * * *" })).await;
        assert_eq!(status, 200, "{task}");
        assert_eq!(
            task["incremental_watermark"],
            wm.format(&Rfc3339).unwrap(),
            "read-only, monotonic, survives PATCH"
        );
        let row = sync_tasks::get_row(&pool, t).await.unwrap().unwrap();
        assert_eq!(row.incremental_watermark, Some(wm));
        assert_eq!(row.incremental_cron_expr.as_deref(), Some("0 */5 * * * *"));
        // Tidy up the schedule with the worker still suspended.
        let (status, task) = patch(serde_json::json!({ "incremental_cron_expr": null })).await;
        assert_eq!(status, 200, "{task}");
        assert!(task["incremental_cron_expr"].is_null(), "{task}");
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn graceful_shutdown_flushes_quota_changed_by_a_draining_run() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = fx.insert_account("quota-drain").await;
        let governor = Arc::clone(&app.governor);
        let (release, ready) = tokio::sync::oneshot::channel();
        app.runs.spawn(async move {
            ready.await.unwrap();
            governor.on_rate_limited(account, vane_library_adapter::Domain::Playback);
        });
        // Poll shutdown into its drain before allowing the run to trip the breaker.
        let shutdown = app.shutdown(Duration::from_secs(3));
        tokio::pin!(shutdown);
        tokio::select! {
            biased;
            _ = &mut shutdown => panic!("run is still waiting"),
            () = std::future::ready(()) => {}
        }
        release.send(()).unwrap();
        assert_eq!(shutdown.await, 0);
        let saved = accounts::quota_state(&pool, account)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.window_snapshot["breakers"]["playback"]["factor"], 0.5);
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn graceful_shutdown_aborts_long_runs_and_leaves_no_advisory_lock() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        // Dispatch the fixed request and observe its actual delayed driver call.
        vane_server::library::suspend_for_test(&fx.app).await;
        let app = &fx.app;
        let account = create_account(app, &format!("acct-{}", fx.tag)).await;
        set_listing(&fx.storage, vec![]);
        set_listing_delay(&fx.storage, Duration::from_secs(30));
        let (_, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        fx.storage.listing_calls.lock().unwrap().clear();
        let (status, body) = trigger(app, id).await;
        assert_eq!(status, 202, "{body}");
        let request = body["request_id"].as_str().unwrap().parse().unwrap();
        vane_server::library::dispatch_for_test(app, request)
            .await
            .unwrap();
        assert!(
            until(
                || async {
                    let entered_listing = !fx.storage.listing_calls.lock().unwrap().is_empty();
                    entered_listing && app.runs.active() == 1 && lock_held(&pool, id).await
                },
                Duration::from_secs(10)
            )
            .await,
            "run never entered the delayed listing under its task lock"
        );
        assert_eq!(app.runs.active(), 1, "run in flight");
        let start = Instant::now();
        let aborted = app.shutdown(Duration::from_millis(300)).await;
        assert_eq!(
            aborted, 1,
            "the long run was aborted after the grace period"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "shutdown respects the grace bound"
        );
        // The aborted guard detached its session; the server releases the lock.
        let free = until(
            || async { !lock_held(&pool, id).await },
            Duration::from_secs(5),
        )
        .await;
        assert!(free, "no advisory lock may survive shutdown");
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_discovery_and_refresh_use_the_bound_dialect_and_key() {
    with_database(|pool| async move {
    let fx = fixture(&pool).await;
    let app = &fx.app;
    let account = create_account(app, &format!("acct-{}", fx.tag)).await;
    let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
    for (kind, prefix, empty) in [
        ("EMBY", "/emby", false),
        ("JELLYFIN", "", false),
        ("JELLYFIN", "", true),
    ] {
        let up = MockServer::start().await;
        let server_kind = vane_media::ServerKind::parse(kind).unwrap();
        let (auth_name, auth_value) =
            vane_media::http::auth_header(server_kind, "library-key").unwrap();
        Mock::given(method("GET"))
            .and(path(format!("{prefix}/Library/MediaFolders")))
            .and(wiremock::matchers::header(auth_name, auth_value.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"Items":[{"Id":"1234567890123456789","Name":"Cinema"}]}),
            ))
            .expect(2)
            .mount(&up)
            .await;
        let (status,server)=admin_call(app.clone(),"POST","/api/v1/media-servers",Some(TOKEN),Some(serde_json::json!({"name":format!("{kind}-{empty}-{}",fx.tag),"server_kind":kind,"upstream_url":up.uri(),"api_key":"library-key","route_host":format!("{kind}-{empty}-{}.example",fx.tag)}))).await;
        assert_eq!(status, 201, "{server}");
        let sid = server["id"].as_str().unwrap();
        let (status, libs) = admin_call(
            app.clone(),
            "GET",
            &format!("/api/v1/media-servers/{sid}/libraries"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(libs[0]["id"], "1234567890123456789");
        assert_eq!(
            admin_call(
                app.clone(),
                "POST",
                &format!("/api/v1/media-servers/{sid}/test"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            200
        );
        if kind == "JELLYFIN" {
            Mock::given(method("GET"))
                .and(path("/Items"))
                .and(wiremock::matchers::header(auth_name, auth_value.as_str()))
                .and(wiremock::matchers::query_param(
                    "ParentId",
                    "1234567890123456789",
                ))
                .and(wiremock::matchers::query_param("MediaTypes", "Video"))
                .and(wiremock::matchers::query_param("Limit", "1"))
                .respond_with(ResponseTemplate::new(200).set_body_json(if empty {
                    serde_json::json!({"TotalRecordCount":0,"Items":[]})
                } else {
                    serde_json::json!({"TotalRecordCount":1,"Items":[{"Id":"video"}]})
                }))
                .expect(1)
                .mount(&up)
                .await;
        }
        let mut refresh = Mock::given(method("POST"))
            .and(path(if empty {
                "/Library/Refresh".into()
            } else {
                format!("{prefix}/Items/1234567890123456789/Refresh")
            }))
            .and(wiremock::matchers::header(auth_name, auth_value.as_str()));
        if kind == "JELLYFIN" && !empty {
            for (key, val) in [
                ("metadataRefreshMode", "Default"),
                ("imageRefreshMode", "Default"),
                ("replaceAllMetadata", "false"),
                ("replaceAllImages", "false"),
                ("regenerateTrickplay", "false"),
            ] {
                refresh = refresh.and(wiremock::matchers::query_param(key, val));
            }
        } else if kind == "EMBY" {
            refresh = refresh.and(wiremock::matchers::query_param("Recursive", "true"));
        }
        refresh
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&up)
            .await;
        assert_eq!(
            admin_call(
                app.clone(),
                "PUT",
                &format!("/api/v1/sync-tasks/{id}/servers"),
                Some(TOKEN),
                Some(
                    serde_json::json!([{"media_server_id":sid,"library_id":"1234567890123456789"}])
                )
            )
            .await
            .0,
            200
        );
        media_cases::dispatch_refresh(app, task).await;
    }
    }).await;
}

#[tokio::test]
#[ignore]
async fn media_servers_crud_bindings_and_routing_table_reload() {
    with_database(|pool| async move {
    let fx = fixture(&pool).await;
    let app = &fx.app;
    let account = create_account(app, &format!("acct-{}", fx.tag)).await;
    let (_, task_id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;

    let (status, server) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/media-servers",
        Some(TOKEN),
        Some(serde_json::json!({
            "name": format!("emby-{}", fx.tag),
            "server_kind": "EMBY",
            "upstream_url": "http://emby:8096",
            "api_key": "secret-key",
            "route_host": format!("media-{}.example.com", fx.tag),
            "path_prefix_map": [{ "container": "/media", "host": "/volume1/media" }]
        })),
    )
    .await;
    assert_eq!(status, 201, "{server}");
    let server_id = server["id"].as_str().unwrap().to_owned();
    assert_eq!(
        server["route_host"],
        format!("media-{}.example.com", fx.tag),
        "normalised by the domain"
    );
    assert_eq!(
        app.proxy.servers().servers().len(),
        1,
        "routing table reloaded"
    );

    // Bind the task to the server: the table carries the scope.
    let (status, bindings) = admin_call(
        Arc::clone(app),
        "PUT",
        &format!("/api/v1/sync-tasks/{task_id}/servers"),
        Some(TOKEN),
        Some(serde_json::json!([{ "media_server_id": server_id.parse::<uuid::Uuid>().unwrap(), "library_id": "lib1" }])),
    )
    .await;
    assert_eq!(status, 200, "{bindings}");
    assert_eq!(bindings[0]["library_id"], "lib1");
    let table = app.proxy.servers();
    let route = &table.servers()[0];
    assert_eq!(route.bound_tasks.len(), 1);
    assert!(route.bound_tasks.contains(&TaskId::from_uuid(task_id)));
    assert_eq!(route.path_prefix_map.len(), 1);
    // Binding an unknown server is a 404.
    let (status, _) = admin_call(
        Arc::clone(app),
        "PUT",
        &format!("/api/v1/sync-tasks/{task_id}/servers"),
        Some(TOKEN),
        Some(serde_json::json!([{ "media_server_id": uuid::Uuid::now_v7() }])),
    )
    .await;
    assert_eq!(status, 404);

    // PATCH: clear the host route, move to a dedicated port; duplicates → 409.
    let (status, server) = admin_call(
        Arc::clone(app),
        "PATCH",
        &format!("/api/v1/media-servers/{server_id}"),
        Some(TOKEN),
        Some(serde_json::json!({ "route_host": null, "listen_port": 8098 })),
    )
    .await;
    assert_eq!(status, 200, "{server}");
    assert!(server["route_host"].is_null());
    assert_eq!(server["listen_port"], 8098);
    assert_eq!(app.extra_listen_ports(), vec![8098]);
    let (status, _) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/media-servers",
        Some(TOKEN),
        Some(serde_json::json!({
            "name": format!("emby2-{}", fx.tag),
            "server_kind": "EMBY",
            "upstream_url": "http://emby:8096",
            "api_key": "k",
            "listen_port": 8098
        })),
    )
    .await;
    assert_eq!(status, 409, "port already bound");
    // Disabling a server removes it from the routing table without deleting it.
    let (status, _) = admin_call(
        Arc::clone(app),
        "PATCH",
        &format!("/api/v1/media-servers/{server_id}"),
        Some(TOKEN),
        Some(serde_json::json!({ "enabled": false })),
    )
    .await;
    assert_eq!(status, 200);
    assert!(app.proxy.servers().servers().is_empty());
    // Deleting the server cascades the binding and reloads the table.
    let (status, _) = admin_call(
        Arc::clone(app),
        "DELETE",
        &format!("/api/v1/media-servers/{server_id}"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 204);
    let (status, bindings) = admin_call(
        Arc::clone(app),
        "GET",
        &format!("/api/v1/sync-tasks/{task_id}/servers"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(bindings.as_array().unwrap().len(), 0);
    let (status, _) = admin_call(
        Arc::clone(app),
        "GET",
        "/api/v1/task-media-servers",
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert!(
        media_servers::get(
            &pool,
            vane_core::ids::MediaServerId::from_uuid(server_id.parse().unwrap())
        )
        .await
        .unwrap()
        .is_none()
    );
    }).await;
}

async fn delete_fixture_row(
    pool: &PgPool,
    task: vane_core::ids::TaskId,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM sync_tasks WHERE id = $1")
        .bind(task.as_uuid())
        .execute(pool)
        .await?
        .rows_affected()
        == 1)
}
