//! P2-1.3 Admin API surface against PostgreSQL 18: `POST
//! /api/v1/sync-tasks/{id}/run` with a `mode`, the `POST
//! /api/v1/sync/trigger-path` retirement and durable incremental cron
//! admission. In-process router via `tower::ServiceExt`. `#[ignore]`; CI
//! runs them with `VANE_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::{sync::Arc, time::Duration};

use common::*;
use sqlx::PgPool;
use vane_core::{
    enums::{SyncRunMode, SyncRunStatus},
    ids::TaskId,
};
use vane_db::{
    pool::{connect, migrate},
    repos::{media_files, sync_runs, sync_tasks},
};
use vane_drivers::{Open115Driver, open115::Open115Bases};
use vane_server::{Scheduler, SchedulerConfig, SessionState};
use wiremock::MockServer;

const TOKEN: &str = "test-token";
const SECRET: &str = "wh-secret-7f3a";

async fn pg() -> Option<PgPool> {
    let Ok(url) = std::env::var("VANE_TEST_DATABASE_URL") else {
        eprintln!("VANE_TEST_DATABASE_URL not set — skipping PostgreSQL integration test");
        return None;
    };
    let pool = connect(&url).await.unwrap();
    migrate(&pool).await.unwrap();
    Some(pool)
}

/// Device flow that is confirmed immediately and yields `AT-NEW`/`RT-NEW`.
async fn mount_instant_flow(wire: &MockServer) {
    use wiremock::{Mock, ResponseTemplate, matchers::path};
    Mock::given(wiremock::matchers::method("POST"))
        .and(path("/open/authDeviceCode"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": 1, "code": 0, "errno": 0, "error": "",
            "data": {"uid": "u1", "time": 1, "qrcode": "https://115.com/s/u1", "sign": "s"}
        })))
        .mount(wire)
        .await;
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/get/status/"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"state": 1, "code": 0, "data": {"status": 2}})),
        )
        .mount(wire)
        .await;
    Mock::given(wiremock::matchers::method("POST"))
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
    storage: Arc<MockDriver>,
    env: MapEnv,
    tag: String,
    _dir: tempfile::TempDir,
}

async fn fixture(pool: &PgPool, with_secret: bool) -> Fixture {
    init_tracing();
    let wire = MockServer::start().await;
    mount_instant_flow(&wire).await;
    let open115 =
        Arc::new(Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 1000).unwrap());
    let storage = MockDriver::shared();
    storage.default_download("https://cdn.example/x.mkv", Some(7200));
    let dir = tempfile::tempdir().unwrap();
    let url = std::env::var("VANE_TEST_DATABASE_URL").unwrap();
    let env = test_env(dir.path(), &url);
    if with_secret {
        env.set("VANE_WEBHOOK_SECRET", SECRET);
    }
    let app = bootstrap_app(env.clone(), open115, Arc::clone(&storage)).await;
    if vane_db::repos::settings::open115_app_id(pool)
        .await
        .unwrap()
        .is_none()
    {
        vane_db::repos::settings::set_open115_app_id(pool, Some(100197369))
            .await
            .unwrap();
    }
    Fixture {
        app,
        storage,
        env,
        tag: uuid::Uuid::now_v7().simple().to_string(),
        _dir: dir,
    }
}

impl Fixture {
    fn root(&self) -> String {
        self._dir.path().to_str().unwrap().to_owned()
    }
}

async fn until<F, Fut>(mut cond: F, max: Duration) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let start = std::time::Instant::now();
    while start.elapsed() < max {
        if cond().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cond().await
}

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
            || async { terminal_runs(pool, t).await >= n },
            Duration::from_secs(20)
        )
        .await,
        "expected at least {n} terminal run(s)"
    );
}

/// Wait until background runs have finished.
async fn wait_idle(app: &Arc<vane_server::App>) {
    let _ = until(|| async { app.runs.active() == 0 }, Duration::from_secs(20)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
}

type Auth = Option<(&'static str, String)>;

fn bearer(value: &str) -> Auth {
    Some(("authorization", format!("Bearer {value}")))
}

fn header_secret(value: &str) -> Auth {
    Some(("x-vane-webhook-secret", value.to_owned()))
}

/// A webhook call with the given secret header flavour.
async fn trigger(
    app: Arc<vane_server::App>,
    body: serde_json::Value,
    auth: Auth,
) -> (u16, serde_json::Value) {
    use tower::ServiceExt;
    let mut builder = http::Request::builder()
        .method("POST")
        .uri("/api/v1/sync/trigger-path")
        .header("content-type", "application/json");
    if let Some((name, value)) = &auth {
        builder = builder.header(*name, value);
    }
    let mut req = builder
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    {
        let headers = req.headers_mut();
        if let Some((name, value)) = auth {
            headers.insert(name, value.parse().unwrap());
        }
    }
    let res = vane_server::admin::router(app).oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let bytes = http_body_util::BodyExt::collect(res.into_body())
        .await
        .unwrap()
        .to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

async fn create_account(app: &Arc<vane_server::App>, name: &str) -> vane_core::ids::AccountId {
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
    let state = Arc::new(std::sync::Mutex::new(String::new()));
    assert!(
        until(
            || {
                let (a, s, st) = (Arc::clone(app), session.clone(), Arc::clone(&state));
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
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        "/api/v1/accounts/115/poll",
        Some(TOKEN),
        Some(serde_json::json!({ "session_id": session })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    vane_core::ids::AccountId::from_uuid(body["account_id"].as_str().unwrap().parse().unwrap())
}

/// Create a task through the Admin API with a given remote root path and
/// extra fields; the local root (under `base`) is created on disk.
async fn create_task(
    app: &Arc<vane_server::App>,
    account: vane_core::ids::AccountId,
    remote_root_path: &str,
    base: &str,
    extra: serde_json::Value,
) -> (TaskId, uuid::Uuid) {
    let local_root = format!("{base}/lib-{}", uuid::Uuid::now_v7().simple());
    std::fs::create_dir_all(&local_root).unwrap();
    let mut body = serde_json::json!({
        "name": format!("t-{}", uuid::Uuid::now_v7().simple()),
        "account_id": account.as_uuid(),
        "remote_root_id": "0",
        "remote_root_path": remote_root_path,
        "local_root": local_root
    });
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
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
    let local = task["local_root"].as_str().unwrap().to_owned();
    std::fs::create_dir_all(format!("{local}/Movies")).unwrap();
    (TaskId::from_uuid(id), id)
}

#[tokio::test]
#[ignore]
async fn run_endpoint_accepts_a_mode_and_refuses_what_it_cannot_run() {
    let Some(pool) = pg().await else { return };
    let fx = fixture(&pool, false).await;
    let app = &fx.app;
    let account = create_account(app, &format!("acct-{}", fx.tag)).await;
    set_listing(&fx.storage, vec![]);
    *fx.storage.flat.lock().unwrap() = vec![];
    let (t, id) = create_task(app, account, "/", &fx.root(), serde_json::json!({})).await;

    // Management scans allow FULL and INCREMENTAL. Scoped webhook requests
    // use the library API and cannot borrow the management identity.
    for (mode, why) in [
        ("PATH_TRIGGER", "task-scoped credentials"),
        ("bogus", "must be FULL or INCREMENTAL"),
    ] {
        let (status, err) = admin_call(
            Arc::clone(app),
            "POST",
            &format!("/api/v1/sync-tasks/{id}/run"),
            Some(TOKEN),
            Some(serde_json::json!({ "mode": mode })),
        )
        .await;
        assert_eq!(status, 400, "{mode}: {err}");
        assert!(
            err["error"]["message"].as_str().unwrap().contains(why),
            "{err}"
        );
    }
    assert!(
        sync_runs::list_for_task(&pool, t, 10)
            .await
            .unwrap()
            .is_empty(),
        "refused requests open no run"
    );

    // The receipt records the requested mode; no implicit FULL scan occurs.
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        &format!("/api/v1/sync-tasks/{id}/run"),
        Some(TOKEN),
        Some(serde_json::json!({ "mode": "INCREMENTAL" })),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["manual"]["mode"], "INCREMENTAL");
    wait_runs(&pool, t, 1).await;
    wait_idle(app).await;
    let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
    assert_eq!(runs[0].mode, "INCREMENTAL", "no implicit full scan");
    assert_eq!(runs[0].stats["degraded_to_full"], 0);
    assert!(
        sync_tasks::get_row(&pool, t)
            .await
            .unwrap()
            .unwrap()
            .incremental_watermark
            .is_some()
    );

    // From now on it is a real incremental run.
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        &format!("/api/v1/sync-tasks/{id}/run"),
        Some(TOKEN),
        Some(serde_json::json!({ "mode": "INCREMENTAL" })),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    wait_runs(&pool, t, 2).await;
    wait_idle(app).await;
    let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
    assert_eq!(runs[0].mode, "INCREMENTAL");
    assert_eq!(runs[0].stats["degraded_to_full"], 0);
    assert_eq!(fx.storage.flat_calls.lock().unwrap().len(), 2);

    // Full reconciliation explicitly selects the task root.
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        &format!("/api/v1/sync-tasks/{id}/run"),
        Some(TOKEN),
        Some(serde_json::json!({"mode":"FULL","directory":"/"})),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["manual"]["mode"], "FULL");
    wait_runs(&pool, t, 3).await;
    wait_idle(app).await;
    let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
    assert_eq!(runs[0].mode, "FULL");
    wait_idle(app).await;
}

#[tokio::test]
#[ignore]
async fn retired_webhook_never_starts_or_resumes_work() {
    let Some(pool) = pg().await else { return };
    let fx = fixture(&pool, false).await;
    let app = &fx.app;
    let account = create_account(app, &format!("acct-{}", fx.tag)).await;
    let (task, id) = create_task(app, account, "/", &fx.root(), serde_json::json!({})).await;
    let old = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0)
        .await
        .unwrap();
    sync_runs::set_status(&pool, old.id, SyncRunStatus::PausedCooldown, None)
        .await
        .unwrap();
    for configured in [false, true] {
        if configured {
            fx.env.set("VANE_WEBHOOK_SECRET", SECRET);
            app.reload_config().unwrap();
        }
        for auth in [None, bearer(TOKEN), bearer(SECRET), header_secret(SECRET)] {
            let (status, value) = trigger(
                app.clone(),
                serde_json::json!({"task_id":id,"path":"Movies","force":true}),
                auth,
            )
            .await;
            assert_eq!(status, 410, "{value}");
            assert_eq!(value["error"]["code"], "webhook_retired");
            assert!(
                value["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("/api/v1/library/requests")
            );
            assert!(!value.to_string().contains(SECRET));
        }
    }
    let rows = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, old.id.as_uuid());
    assert_eq!(rows[0].status, "PAUSED_COOLDOWN");
    assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
    assert!(fx.storage.flat_calls.lock().unwrap().is_empty());
    app.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
#[ignore]
async fn scheduler_admits_incremental_cron_hot_reloads_and_preserves_legacy_paused_runs() {
    let Some(pool) = pg().await else { return };
    let fx = fixture(&pool, false).await;
    let app = &fx.app;
    let account = create_account(app, &format!("acct-{}", fx.tag)).await;
    set_listing(&fx.storage, vec![]);
    // A baseline so the watermark exists, then a new arrival for the flat
    // listing to find.
    let (t, id) = create_task(
        app,
        account,
        "/",
        &fx.root(),
        serde_json::json!({
            "incremental_cron_expr": "*/30 * * * *",
            "cron_expr": null
        }),
    )
    .await;
    let scheduler = Scheduler::new(Arc::clone(app), SchedulerConfig::default());
    scheduler.tick().await;
    let cursor: (uuid::Uuid, Option<i64>) =
        sqlx::query_as("SELECT generation,next_due FROM library_cron_cursors WHERE task_id=$1")
            .bind(t.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(cursor.1.is_some());
    assert!(
        sync_runs::list_for_task(&pool, t, 5)
            .await
            .unwrap()
            .is_empty()
    );
    sync_tasks::update_incremental_watermark(
        &pool,
        t,
        time::OffsetDateTime::now_utc() - time::Duration::hours(1),
    )
    .await
    .unwrap();
    *fx.storage.flat.lock().unwrap() = vec![fvideo("701", "0", "Movie.mkv", "pc7a", 300)];

    // Hot reload: every second fires on the next tick, in INCREMENTAL mode.
    let (status, task) = admin_call(
        Arc::clone(app),
        "PATCH",
        &format!("/api/v1/sync-tasks/{id}"),
        Some(TOKEN),
        Some(serde_json::json!({ "incremental_cron_expr": "* * * * * *" })),
    )
    .await;
    assert_eq!(status, 200, "{task}");
    assert_eq!(task["incremental_cron_expr"], "* * * * * *");
    assert_eq!(
        task["cron_expr"],
        serde_json::Value::Null,
        "full schedule is disabled"
    );
    scheduler.tick().await; // registers the new expression, waits for its slot
    assert!(
        sync_runs::list_for_task(&pool, t, 5)
            .await
            .unwrap()
            .is_empty()
    );
    tokio::time::sleep(Duration::from_millis(1300)).await;
    scheduler.tick().await;
    assert!(
        until(
            || async {
                !sync_runs::list_for_task(&pool, t, 5)
                    .await
                    .unwrap()
                    .is_empty()
            },
            Duration::from_secs(5)
        )
        .await,
        "the incremental schedule fired without a restart"
    );
    wait_runs(&pool, t, 1).await;
    let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
    assert_eq!(runs[0].mode, "INCREMENTAL", "the right kind of run");
    assert_eq!(runs[0].stats["created"], 1);
    assert!(
        media_files::get_by_file_id(&pool, t, "701")
            .await
            .unwrap()
            .is_some(),
        "the arrival was ingested"
    );
    assert!(
        runs.iter().all(|r| r.mode != "FULL"),
        "the 3 AM full schedule never fired"
    );
    wait_idle(app).await;

    // Clearing the schedule stops new admission and retains the audit cursor.
    let (status, task) = admin_call(
        Arc::clone(app),
        "PATCH",
        &format!("/api/v1/sync-tasks/{id}"),
        Some(TOKEN),
        Some(serde_json::json!({ "incremental_cron_expr": null })),
    )
    .await;
    assert_eq!(status, 200, "{task}");
    scheduler.tick().await;
    let before = sync_runs::list_for_task(&pool, t, 50).await.unwrap().len();
    tokio::time::sleep(Duration::from_millis(1300)).await;
    scheduler.tick().await;
    assert_eq!(
        sync_runs::list_for_task(&pool, t, 50).await.unwrap().len(),
        before
    );

    // An old paused run is preserved; the new durable request waits behind it.
    let (status, _) = admin_call(
        Arc::clone(app),
        "PATCH",
        &format!("/api/v1/sync-tasks/{id}"),
        Some(TOKEN),
        Some(serde_json::json!({ "incremental_cron_expr": "* * * * * *" })),
    )
    .await;
    assert_eq!(status, 200);
    let run = sync_runs::start(&pool, t, SyncRunMode::Incremental, 0, 0)
        .await
        .unwrap();
    sync_runs::commit_page(&pool, run.id, &[], &serde_json::json!({ "next_offset": 0 }))
        .await
        .unwrap();
    sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None)
        .await
        .unwrap();
    scheduler.tick().await;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    Scheduler::new(app.clone(), SchedulerConfig::default())
        .tick()
        .await;
    assert!(until(|| async {
        sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM library_requests WHERE task_id=$1 AND source='cron' AND issue='busy')")
            .bind(t.as_uuid()).fetch_one(&pool).await.unwrap()
    },Duration::from_secs(5)).await);
    wait_idle(app).await;
    let runs = sync_runs::list_for_task(&pool, t, 50).await.unwrap();
    assert_eq!(
        runs.len(),
        before + 1,
        "legacy run preserved, request waits: {runs:?}"
    );
    assert_eq!(runs[0].id, run.id.as_uuid());
    assert_eq!(runs[0].status, "PAUSED_COOLDOWN");

    // A full cron is refused even if incremental work is configured.
    let (status, _) = admin_call(
        app.clone(),
        "PATCH",
        &format!("/api/v1/sync-tasks/{id}"),
        Some(TOKEN),
        Some(serde_json::json!({"cron_expr":"* * * * * *"})),
    )
    .await;
    assert_eq!(status, 400);
    let (status, _) = admin_call(
        Arc::clone(app),
        "PATCH",
        &format!("/api/v1/sync-tasks/{id}"),
        Some(TOKEN),
        Some(serde_json::json!({"cron_expr":null, "incremental_cron_expr":null})),
    )
    .await;
    assert_eq!(status, 200);
}
