use super::*;
use reqwest::{Client, Method};
use std::{
    collections::BTreeMap,
    process::{Child, Command, Stdio},
    time::Instant,
};
#[path = "measure/full_window.rs"]
mod full_window;

/// Prepare the owned main listing in the worker that already owns its data directory.
pub(super) async fn prepare_listing(app: &Arc<App>, id: uuid::Uuid, task: TaskId) {
    use vane_core::ids::SyncRunId;
    use vane_db::repos::{library_requests::PgStore, sync_runs};
    use vane_library::{Store, traversal::Checkpoint};
    let request = PgStore(app.pool.clone()).get(id).await.unwrap().unwrap();
    assert_eq!(request.target().binding.task_id, task.as_uuid());
    let vane_library_adapter::PathRequestAdmission::Reserved(reserved) = app
        .engine
        .try_reserve_library_request(&request)
        .await
        .unwrap()
    else {
        panic!("original request was not reserved");
    };
    let run = SyncRunId::from_uuid(id);
    let row = sync_runs::get(&app.pool, run).await.unwrap().unwrap();
    let mut checkpoint: Checkpoint = serde_json::from_value(row.bfs_checkpoint.unwrap()).unwrap();
    checkpoint.queue.clear();
    checkpoint.validate().unwrap();
    sqlx::query("INSERT INTO sync_run_items(sync_run_id,file_id,play_key,file_category,remote_rel_path,size_bytes,sha1,remote_mtime) SELECT $1,file_id,play_key,file_category,remote_rel_path,size_bytes,sha1,remote_mtime FROM media_files WHERE task_id=$2")
        .bind(id).bind(task.as_uuid()).execute(&app.pool).await.unwrap();
    sync_runs::commit_page(
        &app.pool,
        run,
        &[],
        &serde_json::to_value(checkpoint).unwrap(),
    )
    .await
    .unwrap();
    drop(reserved);
}

pub fn unused_addr() -> String {
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    socket.local_addr().unwrap().to_string()
}
struct Children(Vec<Child>);
impl Drop for Children {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl Children {
    fn ids(&self) -> Vec<u32> {
        self.0.iter().map(Child::id).collect()
    }
}
fn client() -> Client {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(35))
        .build()
        .unwrap()
}
async fn http(
    client: &Client,
    c: &Config,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let mut req = client
        .request(method, format!("http://{}{path}", c.admin))
        .bearer_auth("test-token");
    if let Some(body) = body {
        req = req.json(&body);
    }
    let response = req.send().await.unwrap();
    let status = response.status().as_u16();
    let bytes = response.bytes().await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn completed_refresh_request(client: &Client, c: &Config, proxies: usize) -> Value {
    let began = Instant::now();
    let (status, accepted) = http(
        client,
        c,
        Method::POST,
        &format!("/api/v1/sync-tasks/{}/run", c.task),
        Some(json!({"mode":"FULL","directory":"wide-00034","idempotency_key":format!("capacity-refresh-{proxies}")})),
    )
    .await;
    assert_eq!(status, 202, "refresh setup admission failed");
    let id = accepted["request_id"].as_str().unwrap();
    let result = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let (status, view) = http(
                client,
                c,
                Method::GET,
                &format!("/api/v1/sync-tasks/{}/library-requests/{id}", c.task),
                None,
            )
            .await;
            assert_eq!(status, 200, "refresh setup query failed");
            assert_eq!(view["request"]["request_id"], id);
            match view["request"]["state"].as_str() {
                Some("waiting" | "running") => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Some("succeeded") => {
                    assert_eq!(view["run"]["id"], id);
                    assert_eq!(view["run"]["status"], "COMPLETED");
                    break view;
                }
                _ => panic!("refresh setup request did not succeed"),
            }
        }
    })
    .await
    .expect("refresh setup request did not complete within 60 seconds");
    json!({"directory":"wide-00034","request_state":result["request"]["state"],"run_status":result["run"]["status"],"original_request_bound":true,"seconds":began.elapsed().as_secs_f64()})
}

#[derive(Debug, PartialEq, Eq)]
enum CleanupError {
    Response(u16),
    Timeout,
}
async fn disable_prewarm(client: &Client, c: &Config) -> Result<usize, CleanupError> {
    tokio::time::timeout(Duration::from_secs(35), async {
        let mut busy_retries = 0;
        loop {
            let (status, body) = http(
                client,
                c,
                Method::PUT,
                &format!("/api/v1/sync-tasks/{}/prewarm", c.task),
                Some(json!({"enabled":false})),
            )
            .await;
            match status {
                200 => return Ok(busy_retries),
                409 if body["error"]["code"] == "task_busy" => {
                    busy_retries += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                _ => return Err(CleanupError::Response(status)),
            }
        }
    })
    .await
    .unwrap_or(Err(CleanupError::Timeout))
}
async fn ready(client: &Client, c: &Config, children: &mut Children) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            assert!(
                children
                    .0
                    .iter_mut()
                    .all(|p| p.try_wait().unwrap().is_none()),
                "capacity child exited; inspect child log"
            );
            if client
                .get(format!("http://{}/healthz", c.admin))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
}
fn rss(ids: &[u32]) -> Vec<u64> {
    ids.iter()
        .map(|id| {
            let output = Command::new("ps")
                .args(["-o", "rss=", "-p", &id.to_string()])
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout)
                .unwrap()
                .trim()
                .parse::<u64>()
                .unwrap()
                * 1024
        })
        .collect()
}
#[derive(Serialize, Clone)]
struct Sample {
    stages_us: Option<vane_server::capacity_timing::Stages>,
    round: usize,
    session: usize,
    kind: &'static str,
    elapsed_ms: f64,
    scheduled_ms: f64,
    start_delay_ms: f64,
    status: u16,
    valid_location: bool,
}
fn quantiles(values: impl Iterator<Item = f64>) -> Value {
    let mut values: Vec<_> = values.collect();
    values.sort_by(f64::total_cmp);
    if values.is_empty() {
        return Value::Null;
    }
    let q = |p: f64| {
        values[((values.len() as f64 * p).ceil() as usize)
            .saturating_sub(1)
            .min(values.len() - 1)]
    };
    json!({"count":values.len(),"p50_ms":q(0.50),"p95_ms":q(0.95),"p99_ms":q(0.99),"max_ms":values.last()})
}
fn valid_location(location: &str, item: usize) -> bool {
    reqwest::Url::parse(location).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("cdn.example")
            && url.path() == format!("/{}.mkv", dataset::Dataset::key(item, 0))
    })
}
async fn play_sample(
    client: &Client,
    port: &str,
    offset: usize,
    session: usize,
    round: usize,
    scheduled: tokio::time::Instant,
) -> Sample {
    let before = tokio::time::Instant::now();
    // Changing the UA every second cold round re-resolves the same item;
    // intervening Range requests model seeks without downloading the CDN.
    let item = offset + session * 100 + round / 10;
    let response = client
        .get(format!(
            "http://{port}/emby/Videos/{item}/stream?Static=true"
        ))
        .header("host", "capacity.fixture")
        .header("x-emby-token", format!("fixture-viewer-{session}"))
        .header(
            "user-agent",
            format!("capacity-client-{session}-{}", round / 5),
        )
        .header("range", format!("bytes={}-", round * 1024 * 1024))
        .send()
        .await;
    let stages_us = response
        .as_ref()
        .ok()
        .and_then(|r| vane_server::capacity_timing::read(r.headers()));
    let (status, valid_location) = match response {
        Ok(r) => (
            r.status().as_u16(),
            r.headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| valid_location(v, item)),
        ),
        Err(_) => (0, false),
    };
    let end = tokio::time::Instant::now();
    Sample {
        stages_us,
        round,
        session,
        kind: if round.is_multiple_of(5) {
            "cold_or_reresolve"
        } else {
            "seek"
        },
        start_delay_ms: before.duration_since(scheduled).as_secs_f64() * 1000.0,
        elapsed_ms: end.duration_since(before).as_secs_f64() * 1000.0,
        scheduled_ms: end.duration_since(scheduled).as_secs_f64() * 1000.0,
        status,
        valid_location,
    }
}

async fn playback(client: Client, ports: Vec<String>, rounds: usize, offset: usize) -> Vec<Sample> {
    let start = tokio::time::Instant::now() + Duration::from_millis(250);
    let mut clients = tokio::task::JoinSet::new();
    for session in 0..5 {
        let client = client.clone();
        let port = ports[session % ports.len()].clone();
        clients.spawn(async move {
            let mut samples = Vec::new();
            for round in 0..rounds {
                let scheduled =
                    start + Duration::from_millis((round * 2000 + session * 350) as u64);
                tokio::time::sleep_until(scheduled).await;
                samples.push(play_sample(&client, &port, offset, session, round, scheduled).await);
            }
            samples
        });
    }
    let mut samples = Vec::new();
    while let Some(result) = clients.join_next().await {
        samples.extend(result.unwrap());
    }
    samples
}

async fn start(c: &Config, path: &Path, tokens: &[String], n: usize) -> (Children, Vec<String>) {
    let mut children = Children(Vec::new());
    let log = std::fs::File::create(c.root.join("core.log")).unwrap();
    children.0.push(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "capacity_core_worker",
                "--nocapture",
            ])
            .env_clear()
            .env("VANE_CAPACITY_CHILD", path)
            .env("RUST_BACKTRACE", "1")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let client = client();
    ready(&client, c, &mut children).await;
    let empty = c.root.join("empty.toml");
    std::fs::write(&empty, "").unwrap();
    let mut ports = Vec::new();
    for (i, token) in tokens.iter().take(n).enumerate() {
        let port = unused_addr();
        let core = format!("http://{}", c.admin);
        children.0.push(
            Command::new(env!("CARGO_BIN_EXE_vane"))
                .args([
                    "proxy",
                    "--config",
                    empty.to_str().unwrap(),
                    "--core-url",
                    &core,
                    "--node-id",
                    &format!("capacity-{i}"),
                    "--proxy-listen",
                    &port,
                    "--metrics-listen",
                    "127.0.0.1:0",
                    "--sidecar-poll-secs",
                    "1",
                ])
                .env_clear()
                .env("VANE_SIDECAR_TOKEN", token)
                .env("VANE_CAPACITY_TIMING", "1")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        ports.push(port);
    }
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let mut ready = true;
            for port in &ports {
                if tokio::net::TcpStream::connect(port).await.is_err() {
                    ready = false;
                    break;
                }
            }
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    (children, ports)
}
async fn stop(c: &Config, mut children: Children) {
    std::fs::write(c.root.join("stop"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Some(status) = children.0[0].try_wait().unwrap() {
                assert!(status.success(), "core shutdown failed");
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    drop(children);
    std::fs::remove_file(c.root.join("stop")).unwrap();
}
async fn monitor(
    client: Client,
    c: Config,
    ids: Vec<u32>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Vec<Value> {
    let mut samples = Vec::new();
    let start = Instant::now();
    loop {
        let poll = Instant::now();
        let (status, usage) =
            http(&client, &c, Method::GET, "/api/v1/settings/policies", None).await;
        assert_eq!(status, 200);
        let policies_done = Instant::now();
        let ids2 = ids.clone();
        let rss = tokio::task::spawn_blocking(move || rss(&ids2))
            .await
            .unwrap();
        let rss_done = Instant::now();
        let (_, runs) = http(
            &client,
            &c,
            Method::GET,
            &format!("/api/v1/sync-runs?task_id={}&limit=1", c.task),
            None,
        )
        .await;
        samples.push(json!({
            "poll_ms": {
                "policies": policies_done.duration_since(poll).as_secs_f64()*1000.0,
                "rss": rss_done.duration_since(policies_done).as_secs_f64()*1000.0,
                "runs": rss_done.elapsed().as_secs_f64()*1000.0
            },
            "elapsed_secs":start.elapsed().as_secs_f64(),"rss_bytes":rss,"background":usage["resource_usage"],"cloud":usage["cloud_usage"],"refresh_pending":usage["refresh_pending"],"latest_runs":runs}));
        tokio::select! {_=stop.changed()=>break, _=tokio::time::sleep(Duration::from_secs(1))=>{}}
    }
    samples
}

fn interference(pair: &[Value; 2], field: &str) -> Value {
    let baseline = pair[0][field]["p95_ms"].as_f64().unwrap();
    let actual = pair[1][field]["p95_ms"].as_f64().unwrap();
    let allowed = (baseline * 0.2).max(50.0);
    json!({"baseline_ms":baseline,"background_ms":actual,"allowed_increase_ms":allowed,"passed":actual<=baseline+allowed})
}

#[test]
fn scheduled_short_window_failure_is_independent_of_full_window() {
    let pair = [
        json!({"latency":{"p95_ms":300},"short_latency":{"p95_ms":200}}),
        json!({"latency":{"p95_ms":360},"short_latency":{"p95_ms":251}}),
    ];
    assert_eq!(interference(&pair, "latency")["passed"], true);
    assert_eq!(interference(&pair, "short_latency")["passed"], false);
}

async fn completed_cron(pool: &sqlx::PgPool, ids: &[uuid::Uuid]) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM library_requests r
        JOIN sync_runs s ON s.id=r.id AND s.task_id=r.task_id
        WHERE r.id=ANY($1) AND r.status='succeeded'
        AND s.mode='INCREMENTAL' AND s.status='COMPLETED'",
    )
    .bind(ids)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn configure_schedules(client: &Client, c: &Config, pool: &sqlx::PgPool) {
    let task = format!("/api/v1/sync-tasks/{}", c.task);
    vane_db::repos::sync_tasks::update_incremental_watermark(
        pool,
        c.task,
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap();
    let (status, body) = http(
        client,
        c,
        Method::PATCH,
        &task,
        Some(json!({"incremental_cron_expr":"*/10 * * * * *"})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = http(
        client,
        c,
        Method::PUT,
        &format!("{task}/prewarm"),
        Some(
            json!({"enabled":true,"cron_expr":"*/10 * * * * *","interval_secs":10,"max_items":100}),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
}

pub async fn run(
    c: &Config,
    path: &Path,
    tokens: &[String],
    calls: Arc<mock::Calls>,
    seed_secs: f64,
    db_bytes: i64,
    videos: usize,
) -> Value {
    let rounds = std::env::var("VANE_CAPACITY_ROUNDS")
        .ok()
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(30);
    assert!((5..=120).contains(&rounds));
    let client = client();
    let mut phases = Vec::new();
    let mut checks = BTreeMap::new();
    let pool = vane_db::connect(&c.database).await.unwrap();
    let scheduled = std::env::var("VANE_CAPACITY_SCHEDULED").as_deref() == Ok("1");
    if scheduled {
        assert!(
            !c.full_window && rounds == 30,
            "scheduled comparison requires 30 rounds without full-window mode"
        );
        assert!(std::env::var("VANE_CAPACITY_PROFILE_PREPARATION").as_deref() != Ok("1"));
    }
    // A successful incremental run can postpone the pending media refresh up
    // to 90 seconds. Preserve the original 30 rounds as a separate gate.
    let rounds = if scheduled { 55 } else { rounds };
    if c.full_window {
        let report = full_window::run(c, path, tokens, &pool, seed_secs, db_bytes, videos).await;
        pool.close().await;
        return report;
    }
    if std::env::var("VANE_CAPACITY_PROFILE_PREPARATION").as_deref() == Ok("1") {
        let profile = materialization(c, path, tokens, &pool, &client, videos).await;
        pool.close().await;
        return json!({"schema":1,"complete":false,"profile_preparation":true,"videos":videos,"companion_files":videos*2,"seed_secs":seed_secs,"checks":{"functional":profile["functional"]},"materialization":profile});
    }
    for n in [2, 4].into_iter().filter(|&n| !scheduled || n == 4) {
        for background in [false, true] {
            let (children, ports) = start(c, path, tokens, n).await;
            // A completed request atomically creates the current durable refresh
            // intent. A bare prewarm signal without waiting targets does not.
            let refresh_setup = if background {
                completed_refresh_request(&client, c, n).await
            } else {
                Value::Null
            };
            let before = calls.snapshot();
            let plans_before: i64 = sqlx::query_scalar("SELECT count(*) FROM organizer_runs")
                .fetch_one(&pool)
                .await
                .unwrap();
            let began = Instant::now();
            let (tx, rx) = tokio::sync::watch::channel(false);
            let monitoring = tokio::spawn(monitor(client.clone(), c.clone(), children.ids(), rx));
            let mut jobs = tokio::task::JoinSet::new();
            let organizer_refusals = Arc::new(std::sync::atomic::AtomicU64::new(0));
            if background {
                if scheduled {
                    configure_schedules(&client, c, &pool).await;
                } else {
                    // Establish the admitted scan before competing background readers.
                    // This experiment measures execution interference, not simultaneous
                    // trigger admission under the bounded directory-observation wait.
                    let (status, body) = http(
                        &client,
                        c,
                        Method::POST,
                        &format!("/api/v1/sync-tasks/{}/run", c.task),
                        Some(json!({"mode":"FULL","directory":"huge-a"})),
                    )
                    .await;
                    assert_eq!(status, 202, "sync: {body}");
                    let prewarm = format!("/api/v1/sync-tasks/{}/prewarm", c.task);
                    let (status,body)=http(&client,c,Method::PUT,&prewarm,Some(json!({"enabled":true,"cron_expr":"0 0 0 * * *","interval_secs":10,"max_items":100}))).await;
                    assert_eq!(status, 200, "{body}");
                    let (status, body) =
                        http(&client, c, Method::POST, &format!("{prewarm}/run"), None).await;
                    assert_eq!(status, 202, "{body}");
                }
                let plan_config = c.clone();
                let plan_client = Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(180))
                    .build()
                    .unwrap();
                let refusals = organizer_refusals.clone();
                jobs.spawn(async move {
                    loop {
                        let (status, body) = http(
                            &plan_client,
                            &plan_config,
                            Method::POST,
                            &format!("/api/v1/organizer/rules/{}/plan", plan_config.rule),
                            None,
                        )
                        .await;
                        if status == 429
                            && matches!(
                                body["error"]["code"].as_str(),
                                Some("quota" | "organizer_capacity" | "organizer_wait_timeout")
                            )
                        {
                            refusals.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            tokio::time::sleep(Duration::from_millis(2137)).await;
                        } else {
                            assert_eq!(status, 200, "organizer plan: {body}");
                            assert!(
                                body["items"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .any(|item| item["status"] == "READY"),
                                "organizer workload must produce actionable plans"
                            );
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                    }
                });
            }
            eprintln!(
                "capacity: {n} proxies, background={background}, five sessions x {rounds} requests"
            );
            if scheduled && background {
                let response = client
                    .post(format!("http://{}/schedule", c.control))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), 202);
            }
            let samples = playback(client.clone(), ports, rounds, 0).await;
            let after = calls.snapshot();
            let plans_after: i64 = sqlx::query_scalar("SELECT count(*) FROM organizer_runs")
                .fetch_one(&pool)
                .await
                .unwrap();
            let mut background_exercised = !background
                || (after["lists"].as_u64() > before["lists"].as_u64()
                    && plans_after > plans_before
                    && (rounds < 30
                        || (after["probes"].as_u64() > before["probes"].as_u64()
                            && after["refreshes"].as_u64() > before["refreshes"].as_u64())));
            let (_, prewarm) = http(
                &client,
                c,
                Method::GET,
                &format!("/api/v1/sync-tasks/{}/prewarm", c.task),
                None,
            )
            .await;
            let mut cron = Value::Null;
            let mut cutoff = None;
            if scheduled && background {
                let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
                    "SELECT id FROM library_requests WHERE task_id=$1 AND source='cron'",
                )
                .bind(c.task.as_uuid())
                .fetch_all(&pool)
                .await
                .unwrap();
                let completed = completed_cron(&pool, &ids).await;
                cutoff = Some((ids, completed));
                background_exercised &=
                    completed > 0 && after["flat"].as_u64() > before["flat"].as_u64();
            }
            if let Some(error) = jobs.try_join_next() {
                panic!("background plan loop stopped: {error:?}");
            }
            jobs.shutdown().await;
            let phase_secs = began.elapsed().as_secs_f64();
            tx.send(true).unwrap();
            let monitoring = monitoring.await.unwrap();
            if let Some((ids, in_window)) = cutoff {
                // Settle only requests already admitted at the cutoff. No extra
                // playback samples or mock calls can qualify the measured load.
                let started = Instant::now();
                let mut completed = in_window;
                while completed < ids.len() as i64 && started.elapsed() < Duration::from_secs(90) {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    completed = completed_cron(&pool, &ids).await;
                }
                background_exercised &= completed == ids.len() as i64;
                cron = json!({"admitted":ids.len(),"in_window":in_window,"completed":completed,"settle_secs":started.elapsed().as_secs_f64()});
            }
            let errors = samples
                .iter()
                .filter(|s| s.status != 302 || !s.valid_location)
                .count();
            let summary = quantiles(samples.iter().map(|s| s.elapsed_ms));
            let mut statuses = BTreeMap::new();
            for s in &samples {
                *statuses.entry(s.status).or_insert(0usize) += 1;
            }
            let phase = json!({"cron":cron,"proxies":n,"background":background,"duration_secs":phase_secs,"errors":errors,"statuses":statuses,"latency":summary,
            "cold":quantiles(samples.iter().filter(|s|s.kind=="cold_or_reresolve").map(|s|s.elapsed_ms)),
            "seek":quantiles(samples.iter().filter(|s|s.kind=="seek").map(|s|s.elapsed_ms)),
            "scheduled_latency":quantiles(samples.iter().map(|s|s.scheduled_ms)),"calls_before":before,"calls_after":after,"monitor":monitoring,"requests":samples,"prewarm":prewarm,"refresh_setup":refresh_setup,"organizer_plans":plans_after-plans_before,"organizer_admission_refusals":organizer_refusals.load(std::sync::atomic::Ordering::Relaxed),"background_exercised":background_exercised});
            let mut phase = phase;
            if scheduled {
                phase["short_latency"] = quantiles(
                    samples
                        .iter()
                        .filter(|s| s.round < 30)
                        .map(|s| s.elapsed_ms),
                );
            }
            phases.push(phase);
            let partial_path = std::env::var("VANE_CAPACITY_REPORT").unwrap();
            std::fs::write(
                partial_path,
                serde_json::to_vec_pretty(&json!({"schema":1,"complete":false,"phases":phases}))
                    .unwrap(),
            )
            .unwrap();
            // Stop ongoing work through the production cancellation endpoint before restarting core.
            let active: Vec<uuid::Uuid> = sqlx::query_scalar(
                "SELECT id FROM sync_runs WHERE status IN ('RUNNING','PAUSED_COOLDOWN')",
            )
            .fetch_all(&pool)
            .await
            .unwrap();
            for id in active {
                let (status, body) = http(
                    &client,
                    c,
                    Method::POST,
                    &format!("/api/v1/sync-runs/{id}/cancel"),
                    None,
                )
                .await;
                assert_eq!(status, 202, "cancel: {body}");
            }
            tokio::time::timeout(Duration::from_secs(35),async {
                loop {
                    let active:i64=sqlx::query_scalar("SELECT count(*) FROM sync_runs WHERE status IN ('RUNNING','PAUSED_COOLDOWN')").fetch_one(&pool).await.unwrap();
                    if active==0{break;}tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }).await.unwrap();
            let retries = disable_prewarm(&client, c)
                .await
                .expect("disable prewarm between phases failed");
            phases.last_mut().unwrap()["cleanup_busy_retries"] = json!(retries);
            stop(c, children).await;
        }
    }
    for pair in phases.as_chunks::<2>().0 {
        checks.insert(
            format!("{}_proxy_interference", pair[0]["proxies"]),
            interference(pair, "latency"),
        );
        if scheduled {
            checks.insert(
                "short_window_interference".into(),
                interference(pair, "short_latency"),
            );
        }
    }
    if scheduled {
        let functional = phases.iter().all(|p| {
            p["errors"] == 0
                && p["background_exercised"] == true
                && p["requests"].as_array().is_some_and(|rows| {
                    rows.len() == rounds * 5
                        && rows
                            .iter()
                            .all(|s| s["stages_us"]["lookups"].as_u64().is_some_and(|v| v >= 2))
                })
        });
        checks.insert("functional".into(), json!(functional));
        pool.close().await;
        return json!({"schema":3,"revision":vane_server::BUILD_REVISION,"complete":true,"scheduled":true,"videos":videos,"rounds":rounds,"phases":phases,"checks":checks});
    }
    let memory = materialization(c, path, tokens, &pool, &client, videos).await;
    checks.insert(
        "functional".into(),
        json!(
            phases
                .iter()
                .all(|p| p["errors"] == 0 && p["background_exercised"] == true)
                && memory["playback_errors"] == 0
                && memory["functional"] == true
        ),
    );
    let baseline = memory["baseline_latency"]["p95_ms"].as_f64().unwrap();
    let actual = memory["playback_latency"]["p95_ms"].as_f64().unwrap();
    checks.insert("4_proxy_materialization_interference".into(),json!({"baseline_ms":baseline,"background_ms":actual,"allowed_increase_ms":(baseline*0.2).max(50.0),"passed":actual<=baseline+(baseline*0.2).max(50.0)}));
    let probes = growth_probes(c, path, tokens, &client).await;
    let platform = Command::new("uname").args(["-srm"]).output().unwrap();
    let report = json!({"schema":1,"complete":true,"revision":vane_server::BUILD_REVISION,"platform":String::from_utf8_lossy(&platform.stdout).trim(),
        "videos":videos,"companion_files":videos*2,"directories":videos/10,"mock_delay_ms":25,"seed_secs":seed_secs,"database_bytes_after_seed":db_bytes,
        "resource_policy":vane_core::resources::ResourceParams::default(),"account_quota":"production defaults","phases":phases,"checks":checks,"materialization":memory,"growth_probes":probes,
        "memory_scope":"RSS bytes: first PID is isolated core, remaining PIDs are proxy processes; parent mock/load/fixture excluded. PostgreSQL container memory is measured separately, never added to RSS.",
        "limits":["local loopback and PostgreSQL container; not NAS certification","302 only; no CDN byte transfer or client decoding","organizer preview only; no cloud write execution","full materialization resumes a seeded completed listing; no claim of full wire traversal throughput","background scan admitted before other background workers; not simultaneous trigger admission","p99 is descriptive with limited samples"]});
    pool.close().await;
    report
}

async fn growth_probes(c: &Config, path: &Path, tokens: &[String], client: &Client) -> Value {
    let (children, _) = start(c, path, tokens, 4).await;
    let (tx, rx) = tokio::sync::watch::channel(false);
    let monitoring = tokio::spawn(monitor(client.clone(), c.clone(), children.ids(), rx));
    let paths: Value = client
        .post(format!("http://{}/paths", c.control))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut queues = Vec::new();
    for count in [1000, 10_000, 100_000] {
        let result: Value = client
            .post(format!("http://{}/queue/{count}", c.control))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(result["pending"], count);
        tokio::time::sleep(Duration::from_secs(2)).await;
        queues.push(json!({"result":result,"rss_bytes":rss(&children.ids())}));
    }
    tx.send(true).unwrap();
    let monitoring = monitoring.await.unwrap();
    stop(c, children).await;
    json!({"live_paths":paths,"refresh_keys":queues,"monitor":monitoring,"note":"synthetic distinct task keys, each scheduled twice; one-hour delay, no HTTP, not a real multi-task library"})
}

async fn materialization(
    c: &Config,
    path: &Path,
    tokens: &[String],
    pool: &sqlx::PgPool,
    client: &Client,
    videos: usize,
) -> Value {
    use vane_core::ids::SyncRunId;
    use vane_db::repos::{library_requests::PgStore, sync_runs};
    use vane_library::{State, Store, traversal::Checkpoint};
    let profile = std::env::var("VANE_CAPACITY_PROFILE_PREPARATION").as_deref() == Ok("1");
    let baseline_samples = if profile {
        Vec::new()
    } else {
        let (baseline_children, baseline_ports) = start(c, path, tokens, 4).await;
        eprintln!("capacity: matched four-proxy materialization baseline");
        let samples = playback(client.clone(), baseline_ports, 30, 500).await;
        stop(c, baseline_children).await;
        samples
    };
    // Seed a current, caller-owned completed listing before restarting core.
    // Admission and allocation use production code; no foreign paused run is
    // adopted, and no status or retry deadline is changed by the fixture.
    let app = boot(c).await;
    vane_server::library::suspend_for_test(&app).await;
    let accepted = api(
        &app,
        "POST",
        &format!("/api/v1/sync-tasks/{}/run", c.task),
        Some(json!({"mode":"FULL","directory":"/","idempotency_key":"capacity-materialization"})),
    )
    .await;
    let id = accepted["request_id"].as_str().unwrap().parse().unwrap();
    let request = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
    let vane_library_adapter::PathRequestAdmission::Reserved(reserved) = app
        .engine
        .try_reserve_library_request(&request)
        .await
        .unwrap()
    else {
        panic!("materialization fixture must reserve its original request");
    };
    let run = SyncRunId::from_uuid(request.id());
    let row = sync_runs::get(pool, run).await.unwrap().unwrap();
    let mut checkpoint: Checkpoint = serde_json::from_value(row.bfs_checkpoint.unwrap()).unwrap();
    checkpoint.queue.clear();
    checkpoint.validate().unwrap();
    sqlx::query("INSERT INTO sync_run_items(sync_run_id,file_id,play_key,file_category,remote_rel_path,size_bytes,sha1,remote_mtime) SELECT $1,file_id,play_key,file_category,remote_rel_path,size_bytes,sha1,remote_mtime FROM media_files WHERE task_id=$2")
        .bind(run.as_uuid()).bind(c.task.as_uuid()).execute(pool).await.unwrap();
    sync_runs::commit_page(pool, run, &[], &serde_json::to_value(checkpoint).unwrap())
        .await
        .unwrap();
    drop(reserved);
    app.shutdown(Duration::from_secs(5)).await;
    drop(app);
    let began = Instant::now();
    let (children, ports) = start(c, path, tokens, 4).await;
    let (tx, rx) = tokio::sync::watch::channel(false);
    let monitoring = tokio::spawn(monitor(client.clone(), c.clone(), children.ids(), rx));
    eprintln!(
        "capacity: full materialization of {} rows with four proxies",
        videos * 3
    );
    let playback_client = client.clone();
    let players = tokio::spawn(async move {
        if profile {
            Vec::new()
        } else {
            playback(playback_client, ports, 30, 500).await
        }
    });
    let mut cancellation_sent = false;
    let row = tokio::time::timeout(Duration::from_secs(1800), async {
        loop {
            let r = sync_runs::get(pool, run).await.unwrap().unwrap();
            if r.status != "RUNNING" && r.status != "PAUSED_COOLDOWN" {
                break r;
            }
            if profile && !cancellation_sent && r.progress["stage"] == "MATERIALIZING" {
                let (status, _) = http(
                    client,
                    c,
                    Method::POST,
                    &format!("/api/v1/sync-tasks/{}/library-requests/{id}/cancel", c.task),
                    None,
                )
                .await;
                assert!((200..300).contains(&status));
                cancellation_sent = true;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .unwrap();
    let seconds = began.elapsed().as_secs_f64();
    let samples = players.await.unwrap();
    let settled = tokio::time::timeout(Duration::from_secs(35), async {
        loop {
            let request = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
            if !matches!(request.state(), State::Running | State::Waiting) {
                break request;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    tx.send(true).unwrap();
    let monitor = monitoring.await.unwrap();
    let bound_run: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT run_id FROM library_requests WHERE id=$1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    let functional = if profile {
        cancellation_sent
            && row.status == "CANCELLED"
            && settled.state() == State::Cancelled
            && row.id == id
            && bound_run == Some(id)
    } else {
        row.status == "COMPLETED"
            && row.progress["processed_files"] == videos * 3
            && row.stats["fs_errors"] == 0
            && row.stats["download_failures"] == 0
            && row.stats["conflicts_create"] == 0
            && row.stats["conflicts_move"] == 0
            && settled.state() == State::Succeeded
            && row.id == id
            && bound_run == Some(id)
    };
    let preparation: Vec<_> = std::fs::read_to_string(c.root.join("core.log"))
        .unwrap()
        .lines()
        .filter(|line| line.contains("materialization preparation"))
        .map(str::to_owned)
        .collect();
    let result = json!({"seconds":seconds,"rows":videos*3,"functional":functional,"status":row.status,"stats":row.stats,"progress":row.progress,"request":settled,"bound_run_id":bound_run,
        "monitor":monitor,"preparation":preparation,"baseline_latency":quantiles(baseline_samples.iter().map(|s|s.elapsed_ms)),"baseline_requests":baseline_samples,
        "playback_requests":samples,"playback_latency":quantiles(samples.iter().map(|s|s.elapsed_ms)),"playback_errors":samples.iter().chain(baseline_samples.iter()).filter(|s|s.status!=302||!s.valid_location).count()});
    stop(c, children).await;
    result
}

#[test]
fn nearest_rank_quantiles_cover_tails_and_empty_input() {
    assert!(quantiles(std::iter::empty()).is_null());
    let q = quantiles((1..=100).map(f64::from));
    assert_eq!(q["p95_ms"], 95.0);
    assert_eq!(q["p99_ms"], 99.0);
}

fn mock_config(server: &wiremock::MockServer) -> Config {
    Config {
        database: String::new(),
        root: PathBuf::new(),
        wire: String::new(),
        task: TaskId::generate(),
        rule: String::new(),
        admin: server.address().to_string(),
        control: String::new(),
        full_window: false,
    }
}

#[tokio::test]
async fn refresh_setup_waits_for_the_original_completed_request() {
    use wiremock::{Mock, ResponseTemplate, matchers};
    let server = wiremock::MockServer::start().await;
    let c = mock_config(&server);
    let id = uuid::Uuid::now_v7().to_string();
    Mock::given(matchers::method("POST"))
        .and(matchers::path(format!("/api/v1/sync-tasks/{}/run", c.task)))
        .and(matchers::body_partial_json(
            json!({"mode":"FULL","directory":"wide-00034"}),
        ))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"request_id":id})))
        .expect(1)
        .mount(&server)
        .await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = calls.clone();
    Mock::given(matchers::method("GET"))
        .and(matchers::path(format!(
            "/api/v1/sync-tasks/{}/library-requests/{id}",
            c.task
        )))
        .respond_with(move |_: &wiremock::Request| {
            let done = observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0;
            ResponseTemplate::new(200).set_body_json(json!({
                "request":{"request_id":id,"state":if done {"succeeded"} else {"running"}},
                "run":{"id":id,"status":if done {"COMPLETED"} else {"RUNNING"}}
            }))
        })
        .expect(2)
        .mount(&server)
        .await;
    let result = completed_refresh_request(&client(), &c, 2).await;
    assert_eq!(result["request_state"], "succeeded");
    assert_eq!(result["original_request_bound"], true);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn cleanup_waits_only_for_explicit_task_busy() {
    use wiremock::{Mock, ResponseTemplate, matchers};
    for rejected in [None, Some(409), Some(503)] {
        let server = wiremock::MockServer::start().await;
        let c = mock_config(&server);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = calls.clone();
        Mock::given(matchers::method("PUT"))
            .and(matchers::path(format!("/api/v1/sync-tasks/{}/prewarm", c.task)))
            .and(matchers::body_json(json!({"enabled":false})))
            .respond_with(move |_: &wiremock::Request| {
                let call = observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(status) = rejected {
                    ResponseTemplate::new(status).set_body_json(json!({"error":{"code":if status==409 {"invalid_state"} else {"task_busy"}}}))
                } else if call < 2 {
                    ResponseTemplate::new(409).set_body_json(json!({"error":{"code":"task_busy"}}))
                } else {
                    ResponseTemplate::new(200).set_body_json(json!({"config":{"enabled":false}}))
                }
            })
            .mount(&server)
            .await;
        assert_eq!(
            disable_prewarm(&client(), &c).await,
            rejected.map_or(Ok(2), |status| Err(CleanupError::Response(status)))
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            if rejected.is_some() { 1 } else { 3 }
        );
    }
}

#[test]
fn playback_location_requires_the_requested_item_and_expected_cdn() {
    assert!(valid_location(
        "https://cdn.example/capacity1500.mkv?t=123",
        500
    ));
    for url in [
        "https://cdn.example/capacity1503.mkv?t=123",
        "https://cdn.example.invalid/capacity1500.mkv?t=123",
        "http://cdn.example/capacity1500.mkv?t=123",
        "/capacity1500.mkv?t=123",
    ] {
        assert!(!valid_location(url, 500));
    }
}
