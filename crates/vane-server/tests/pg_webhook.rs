//! P2-1.3 Admin API surface against PostgreSQL 18: `POST
//! /api/v1/sync-tasks/{id}/run` with a `mode`, the `POST
//! /api/v1/sync/trigger-path` webhook (independent secret, entry rate limit,
//! task/path resolution, paused-run priority) and the scheduler's two
//! schedules. In-process router via `tower::ServiceExt`. `#[ignore]`; CI
//! runs them with `VANE_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::{sync::Arc, time::Duration};

use common::*;
use sqlx::PgPool;
use vane_core::{
    enums::{FileStatus, SyncRunMode, SyncRunStatus},
    ids::TaskId,
};
use vane_db::{
    LockDomain, PgAdvisoryLockGuard,
    pool::{connect, migrate},
    repos::{media_files, sync_runs, sync_tasks},
};
use vane_drivers::{Open115Driver, open115::Open115Bases};
use vane_server::{Scheduler, SchedulerConfig, SessionState, WebhookLimiter};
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
    let _ = pool;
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

/// Wait until every background run of the process has finished (the
/// scheduler's in-memory `running` set clears with the same task).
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

    // Only FULL and INCREMENTAL are requestable here; PATH_TRIGGER needs a
    // target and has its own endpoint, anything else is a 400 naming it.
    for (mode, why) in [
        ("PATH_TRIGGER", "needs a target path"),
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

    // INCREMENTAL on a task without a watermark degrades to FULL and seeds
    // the cursor; the response still says what was asked for is underway.
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        &format!("/api/v1/sync-tasks/{id}/run"),
        Some(TOKEN),
        Some(serde_json::json!({ "mode": "INCREMENTAL" })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["mode"], "INCREMENTAL");
    wait_runs(&pool, t, 1).await;
    let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
    assert_eq!(runs[0].mode, "FULL", "no watermark yet: degraded");
    assert_eq!(runs[0].stats["degraded_to_full"], 1);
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
    assert_eq!(status, 200, "{body}");
    wait_runs(&pool, t, 2).await;
    let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
    assert_eq!(runs[0].mode, "INCREMENTAL");
    assert_eq!(runs[0].stats["degraded_to_full"], 0);
    assert_eq!(fx.storage.flat_calls.lock().unwrap().len(), 1);

    // Default stays FULL; the body is optional.
    let (status, body) = admin_call(
        Arc::clone(app),
        "POST",
        &format!("/api/v1/sync-tasks/{id}/run"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["mode"], "FULL");
    wait_runs(&pool, t, 3).await;
    let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
    assert_eq!(runs[0].mode, "FULL");
    wait_idle(app).await;
}

#[tokio::test]
#[ignore]
async fn trigger_path_webhook_has_its_own_secret_and_an_entry_limit() {
    let Some(pool) = pg().await else { return };
    // Booted without a secret: the endpoint is closed, whatever is presented.
    let fx = fixture(&pool, false).await;
    let app = &fx.app;
    let account = create_account(app, &format!("acct-{}", fx.tag)).await;
    set_listing(&fx.storage, vec![sdir("1", "Movies")]);
    *fx.storage.flat.lock().unwrap() = vec![];
    let (t, id) = create_task(app, account, "/", &fx.root(), serde_json::json!({})).await;
    let body = serde_json::json!({ "task_id": id, "path": "Movies" });
    for auth in [None, bearer(SECRET)] {
        let (status, err) = trigger(Arc::clone(app), body.clone(), auth).await;
        assert_eq!(status, 404, "disabled without VANE_WEBHOOK_SECRET: {err}");
        assert!(
            err["error"]["message"]
                .as_str()
                .unwrap()
                .contains("VANE_WEBHOOK_SECRET")
        );
    }

    // SIGHUP-style reload picks the secret up for the next request.
    fx.env.set("VANE_WEBHOOK_SECRET", SECRET);
    app.reload_config().unwrap();
    for auth in [None, bearer("wrong"), bearer(TOKEN), header_secret("")] {
        let (status, err) = trigger(Arc::clone(app), body.clone(), auth).await;
        assert_eq!(
            status, 401,
            "never the admin token, never a wrong secret: {err}"
        );
        assert_eq!(err["error"]["code"], "unauthorized");
    }
    assert!(
        sync_runs::list_for_task(&pool, t, 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Either header flavour works; the run is PATH_TRIGGER and lands the file.
    set_dir(
        &fx.storage,
        "1",
        vec![sfile("501", "Movie.mkv", 700 * 1024 * 1024, "pcw1")],
    );
    set_listing_delay(&fx.storage, Duration::from_millis(200));
    let (first, second) = tokio::join!(
        trigger(Arc::clone(app), body.clone(), bearer(SECRET)),
        trigger(Arc::clone(app), body.clone(), header_secret(SECRET)),
    );
    let (accepted, busy) = if first.0 == 202 {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(busy.0, 409, "{busy:?}");
    let (status, started) = accepted;
    assert_eq!(status, 202, "{started}");
    assert_eq!(started["mode"], "PATH_TRIGGER");
    assert_eq!(started["path"], "Movies");
    wait_runs(&pool, t, 1).await;
    let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
    assert_eq!(runs[0].mode, "PATH_TRIGGER");
    assert_eq!(runs[0].status, "COMPLETED");
    let row = media_files::get_by_file_id(&pool, t, "501")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.status(), FileStatus::Active);
    assert_eq!(row.local_rel_path(), Some("Movies/Movie.strm"));
    wait_idle(app).await;

    set_listing_delay(&fx.storage, Duration::ZERO);
    *fx.storage.ancestors.lock().unwrap() = Some(vec![(
        "1".into(),
        vec![("0".into(), "".into()), ("1".into(), "Movies".into())],
    )]);
    // Path governance and task resolution.
    for (bad, status, why) in [
        (
            serde_json::json!({ "path": "Movies" }),
            400,
            "task_id is required",
        ),
        (
            serde_json::json!({ "task_id": id, "path": "" }),
            400,
            "must be 1",
        ),
        (
            serde_json::json!({ "task_id": id, "path": "../Movies" }),
            400,
            "'..'",
        ),
        (
            serde_json::json!({ "task_id": id, "path": "/" }),
            400,
            "names the task root",
        ),
        (
            serde_json::json!({ "task_id": uuid::Uuid::now_v7(), "path": "Movies" }),
            404,
            "sync task",
        ),
    ] {
        let (got, err) = trigger(Arc::clone(app), bad, header_secret(SECRET)).await;
        assert_eq!(got, status, "{why}: {err}");
        assert!(
            err["error"]["message"].as_str().unwrap().contains(why),
            "{err}"
        );
    }

    // A busy task is a 409, not a queued run.
    let guard = PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, id)
        .await
        .unwrap()
        .expect("task lock free");
    let (status, err) = trigger(
        Arc::clone(app),
        serde_json::json!({ "task_id": id, "path": "Movies" }),
        header_secret(SECRET),
    )
    .await;
    assert_eq!(status, 409, "{err}");
    guard.unlock().await.unwrap();

    // Entry limit: budget exhausted → 429 even with the right secret, and
    // the window reopens.
    app.webhook_limiter.configure(2, Duration::from_secs(120));
    let good = serde_json::json!({ "task_id": id, "path": "Movies" });
    assert_eq!(
        trigger(Arc::clone(app), good.clone(), header_secret(SECRET))
            .await
            .0,
        202
    );
    wait_idle(app).await;
    assert_eq!(
        trigger(Arc::clone(app), good.clone(), header_secret(SECRET))
            .await
            .0,
        202
    );
    wait_idle(app).await;
    let (status, err) = trigger(Arc::clone(app), good.clone(), header_secret(SECRET)).await;
    assert_eq!(status, 429, "{err}");
    assert_eq!(err["error"]["code"], "rate_limited");
    // The limiter sits in front of the secret: a flood without credentials
    // is refused the same way once the budget is gone.
    app.webhook_limiter.configure(1, Duration::from_millis(300));
    assert_eq!(trigger(Arc::clone(app), good.clone(), None).await.0, 401);
    let (status, _) = trigger(Arc::clone(app), good.clone(), header_secret(SECRET)).await;
    assert_eq!(status, 429, "budget spent by the unauthenticated probe");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        trigger(Arc::clone(app), good, header_secret(SECRET))
            .await
            .0,
        202
    );
    wait_idle(app).await;
    let limiter = WebhookLimiter::default();
    assert_eq!(limiter.limit(), 30, "production default: 30 per minute");
}

#[tokio::test]
#[ignore]
async fn trigger_path_resolves_the_task_from_an_absolute_path_and_resumes_paused_runs_first() {
    let Some(pool) = pg().await else { return };
    let fx = fixture(&pool, true).await;
    let app = &fx.app;
    let a1 = create_account(app, &format!("acct-{}", fx.tag)).await;
    set_listing(&fx.storage, vec![sdir("1", "movies"), sdir("2", "shows")]);
    *fx.storage.flat.lock().unwrap() = vec![];
    // A unique root: the shared database holds tasks of other tests too.
    let root = format!("/media-{}", &fx.tag[..8]);
    let root_path = root.as_str();
    let (t, id) = create_task(app, a1, root_path, &fx.root(), serde_json::json!({})).await;
    let secret = || bearer(SECRET);

    // Absolute path under the (unique) covering task root → relative target.
    set_dir(
        &fx.storage,
        "1",
        vec![sfile("601", "A.mkv", 700 * 1024 * 1024, "pc6a")],
    );
    let (status, started) = trigger(
        Arc::clone(app),
        serde_json::json!({ "path": format!("{root}/movies/") }),
        secret(),
    )
    .await;
    assert_eq!(status, 202, "{started}");
    assert_eq!(started["task_id"], id.to_string());
    assert_eq!(started["path"], "movies");
    wait_runs(&pool, t, 1).await;
    assert!(
        media_files::get_by_file_id(&pool, t, "601")
            .await
            .unwrap()
            .is_some(),
        "the file under the targeted directory landed"
    );
    wait_idle(app).await;

    // No task covers the path → 404; two tasks of two accounts cover it →
    // 400 asking for a task_id; naming one works.
    // A path outside the named task's root is a 400 (the "no task covers"
    // case needs a database without a `/`-rooted task and is unit-tested).
    let (status, err) = trigger(
        Arc::clone(app),
        serde_json::json!({ "task_id": id, "path": format!("{root}-other/x") }),
        secret(),
    )
    .await;
    assert_eq!(status, 400, "{err}");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not under")
    );
    let a2 = create_account(app, &format!("acct2-{}", fx.tag)).await;
    let (t2, id2) = create_task(app, a2, root_path, &fx.root(), serde_json::json!({})).await;
    let (status, err) = trigger(
        Arc::clone(app),
        serde_json::json!({ "path": format!("{root}/shows") }),
        secret(),
    )
    .await;
    assert_eq!(status, 400, "{err}");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("task_id")
    );
    let (status, started) = trigger(
        Arc::clone(app),
        serde_json::json!({ "task_id": id2, "path": format!("{root}/shows") }),
        secret(),
    )
    .await;
    assert_eq!(status, 202, "{started}");
    assert_eq!(started["task_id"], id2.to_string());
    assert_eq!(started["path"], "shows");
    wait_runs(&pool, t2, 1).await;
    wait_idle(app).await;

    // Priority rule: a paused run of the task is resumed, nothing new is
    // layered on top, and the response says so.
    let run = sync_runs::start(&pool, t, SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None)
        .await
        .unwrap();
    let (status, body) = trigger(
        Arc::clone(app),
        serde_json::json!({ "task_id": id, "path": "movies" }),
        secret(),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["status"], "resumed_paused_run");
    wait_idle(app).await;
    let runs = sync_runs::list_for_task(&pool, t, 10).await.unwrap();
    assert_eq!(
        runs.len(),
        2,
        "the paused run was resumed, no third run: {runs:?}"
    );
    assert_eq!(runs[0].id, run.id.as_uuid());
    assert_eq!(runs[0].status, "COMPLETED");
}

#[tokio::test]
#[ignore]
async fn scheduler_fires_the_incremental_cron_hot_reloads_it_and_prefers_paused_runs() {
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
            "cron_expr": "0 0 3 * * *"
        }),
    )
    .await;
    let scheduler = Scheduler::new(Arc::clone(app), SchedulerConfig::default());
    // Slots are cached per stored expression; the shared database may hold
    // tasks of other tests, so the expected counts are read from it.
    let expected_slots = async {
        let tasks = sync_tasks::list(&pool).await.unwrap();
        (
            tasks.iter().filter(|t| t.cron_expr().is_some()).count(),
            tasks
                .iter()
                .filter(|t| t.incremental_cron_expr().is_some())
                .count(),
        )
    }
    .await;
    // A 30-minute slot and a 3 AM slot: nothing is due, both are cached.
    scheduler.tick().await;
    assert_eq!(
        (scheduler.cached_crons(), scheduler.cached_incremental()),
        expected_slots
    );
    assert!(!scheduler.is_running(t));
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
        task["cron_expr"], "0 0 3 * * *",
        "the full schedule is untouched"
    );
    scheduler.tick().await; // registers the new expression, waits for its slot
    assert!(!scheduler.is_running(t));
    tokio::time::sleep(Duration::from_millis(1300)).await;
    scheduler.tick().await;
    assert!(
        until(
            || async {
                scheduler.is_running(t)
                    || !sync_runs::list_for_task(&pool, t, 5)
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

    // Clearing the incremental schedule drops its slot and stops the runs.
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
    assert_eq!(
        (scheduler.cached_crons(), scheduler.cached_incremental()),
        (expected_slots.0, expected_slots.1 - 1),
        "only our incremental slot left the cache"
    );
    let before = sync_runs::list_for_task(&pool, t, 50).await.unwrap().len();
    tokio::time::sleep(Duration::from_millis(1300)).await;
    scheduler.tick().await;
    assert_eq!(
        sync_runs::list_for_task(&pool, t, 50).await.unwrap().len(),
        before
    );

    // Paused priority: with a resumable paused run present, a due
    // incremental schedule resumes it instead of layering a new run.
    let (status, _) = admin_call(
        Arc::clone(app),
        "PATCH",
        &format!("/api/v1/sync-tasks/{id}"),
        Some(TOKEN),
        Some(serde_json::json!({ "incremental_cron_expr": "* * * * * *" })),
    )
    .await;
    assert_eq!(status, 200);
    let run = sync_runs::start(&pool, t, SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    sync_runs::commit_page(
        &pool,
        run.id,
        &[],
        &serde_json::json!({ "queue": [{ "dir_id": "0", "rel_path": "", "depth": 0 }], "cursors": [null] }),
    )
    .await
    .unwrap();
    sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None)
        .await
        .unwrap();
    // A due slot would start an INCREMENTAL run; the paused run is resumed
    // instead (it may finish before the tick returns — assert the outcome).
    scheduler.tick().await;
    wait_idle(app).await;
    let runs = sync_runs::list_for_task(&pool, t, 50).await.unwrap();
    assert_eq!(
        runs.len(),
        before + 1,
        "resumed, nothing layered on top: {runs:?}"
    );
    assert_eq!(runs[0].id, run.id.as_uuid());
    assert_eq!(runs[0].status, "COMPLETED");

    // Simultaneous deadlines coalesce into one FULL, even while the
    // incremental schedule is due on every tick.
    let (status, _) = admin_call(
        Arc::clone(app),
        "PATCH",
        &format!("/api/v1/sync-tasks/{id}"),
        Some(TOKEN),
        Some(serde_json::json!({"cron_expr":"* * * * * *", "incremental_cron_expr":"* * * * * *"})),
    )
    .await;
    assert_eq!(status, 200);
    scheduler.tick().await;
    wait_idle(app).await;
    let previous = terminal_runs(&pool, t).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    scheduler.tick().await;
    wait_runs(&pool, t, previous + 1).await;
    let runs = sync_runs::list_for_task(&pool, t, 50).await.unwrap();
    assert_eq!(runs.len(), previous + 1);
    assert_eq!(runs[0].mode, "FULL");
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

/// A directory row for the root listing.
fn sdir(id: &'static str, name: &str) -> SimpleEntry {
    SimpleEntry {
        id,
        name: name.to_owned(),
        is_dir: true,
        size: 0,
        pc: None,
        sha1: None,
    }
}
