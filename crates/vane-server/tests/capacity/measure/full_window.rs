//! Full materialization window, two independent requests and matched playback.
use super::*;
use vane_core::ids::SyncRunId;
use vane_db::repos::{library_requests::PgStore, sync_runs};
use vane_library::{State, Store, traversal::Checkpoint};

async fn players(
    client: Client,
    ports: Vec<String>,
    stop: tokio::sync::watch::Receiver<bool>,
    counts: Option<[usize; 5]>,
) -> Vec<Sample> {
    let start = tokio::time::Instant::now();
    let mut jobs = tokio::task::JoinSet::new();
    for session in 0..5 {
        let client = client.clone();
        let port = ports[session % ports.len()].clone();
        let mut stop = stop.clone();
        jobs.spawn(async move {
            let mut samples = Vec::new();
            for round in 0.. {
                if counts.is_some_and(|n| round >= n[session]) || *stop.borrow() {
                    break;
                }
                let scheduled =
                    start + Duration::from_millis((round * 2000 + session * 350) as u64);
                tokio::select! {
                    _ = tokio::time::sleep_until(scheduled) => {},
                    _ = stop.changed() => break,
                }
                let before = Instant::now();
                let item = 500 + session * 100 + round / 10;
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
                samples.push(Sample {
                    round,
                    session,
                    kind: if round % 5 == 0 {
                        "cold_or_reresolve"
                    } else {
                        "seek"
                    },
                    elapsed_ms: before.elapsed().as_secs_f64() * 1000.0,
                    scheduled_ms: tokio::time::Instant::now()
                        .duration_since(scheduled)
                        .as_secs_f64()
                        * 1000.0,
                    status,
                    valid_location,
                });
            }
            samples
        });
    }
    let mut samples = Vec::new();
    while let Some(job) = jobs.join_next().await {
        samples.extend(job.unwrap());
    }
    samples
}

async fn dispatch(client: &Client, c: &Config, id: uuid::Uuid) {
    assert_eq!(
        client
            .post(format!("http://{}/dispatch/{id}", c.control))
            .send()
            .await
            .unwrap()
            .status(),
        202
    );
}

pub(super) async fn run(
    c: &Config,
    path: &Path,
    tokens: &[String],
    pool: &sqlx::PgPool,
    seed_secs: f64,
    db_bytes: i64,
    videos: usize,
) -> Value {
    let client = client();
    // The existing short-window pair remains directly comparable to earlier runs.
    let (children, ports) = start(c, path, tokens, 4).await;
    let short_baseline = playback(client.clone(), ports, 30, 500).await;
    stop(c, children).await;

    let main_task = sync_tasks::get(pool, c.task).await.unwrap().unwrap();
    let secondary = SyncTask::create(
        "capacity second library",
        main_task.account_id(),
        FileId::new("10").unwrap(),
        "/Inbox",
        c.root.join("second-library").to_str().unwrap(),
        &[],
        255,
    )
    .unwrap();
    sync_tasks::insert(pool, &secondary).await.unwrap();

    let (children, ports) = start(c, path, tokens, 4).await;
    let (tx, rx) = tokio::sync::watch::channel(false);
    let monitoring = tokio::spawn(monitor(
        client.clone(),
        c.clone(),
        children.ids(),
        rx.clone(),
    ));
    let players_job = tokio::spawn(players(client.clone(), ports, rx, None));
    // Establish all five sessions before dispatching either application service.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let app = boot(c).await;
    // Both are real accepted requests. Only the main's completed listing is seeded,
    // through the same reservation/checkpoint API as the established experiment.
    let accepted = api(
        &app,
        "POST",
        &format!("/api/v1/sync-tasks/{}/run", c.task),
        Some(json!({"mode":"FULL","directory":"/","idempotency_key":"capacity-full-window"})),
    )
    .await;
    let id: uuid::Uuid = accepted["request_id"].as_str().unwrap().parse().unwrap();
    let request = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
    let vane_library_adapter::PathRequestAdmission::Reserved(reserved) = app
        .engine
        .try_reserve_library_request(&request)
        .await
        .unwrap()
    else {
        panic!("original request was not reserved");
    };
    let row = sync_runs::get(pool, SyncRunId::from_uuid(id))
        .await
        .unwrap()
        .unwrap();
    let mut checkpoint: Checkpoint = serde_json::from_value(row.bfs_checkpoint.unwrap()).unwrap();
    checkpoint.queue.clear();
    checkpoint.validate().unwrap();
    sqlx::query("INSERT INTO sync_run_items(sync_run_id,file_id,play_key,file_category,remote_rel_path,size_bytes,sha1,remote_mtime) SELECT $1,file_id,play_key,file_category,remote_rel_path,size_bytes,sha1,remote_mtime FROM media_files WHERE task_id=$2")
        .bind(id).bind(c.task.as_uuid()).execute(pool).await.unwrap();
    sync_runs::commit_page(
        pool,
        SyncRunId::from_uuid(id),
        &[],
        &serde_json::to_value(checkpoint).unwrap(),
    )
    .await
    .unwrap();
    drop(reserved);
    let accepted_second = api(
        &app,
        "POST",
        &format!("/api/v1/sync-tasks/{}/run", secondary.id()),
        Some(json!({"mode":"FULL","directory":"/","idempotency_key":"capacity-second-library"})),
    )
    .await;
    let second_id: uuid::Uuid = accepted_second["request_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    app.shutdown(Duration::from_secs(5)).await;
    drop(app);
    let began = Instant::now();
    dispatch(&client, c, id).await;
    dispatch(&client, c, second_id).await;
    let mut observations = Vec::new();
    let (main, second, main_request, second_request) = tokio::time::timeout(Duration::from_secs(1800), async {
        loop {
            let main = sync_runs::get(pool, SyncRunId::from_uuid(id)).await.unwrap().unwrap();
            let second = sync_runs::get(pool, SyncRunId::from_uuid(second_id)).await.unwrap();
            let main_request = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
            let second_request = PgStore(pool.clone()).get(second_id).await.unwrap().unwrap();
            observations.push(json!({"elapsed_secs":began.elapsed().as_secs_f64(),"main_progress":main.progress,
                "second_progress":second.as_ref().map(|r| &r.progress), "main_state":main_request.state(),"second_state":second_request.state()}));
            if !matches!(main_request.state(), State::Running | State::Waiting)
                && !matches!(second_request.state(), State::Running | State::Waiting) {
                break (main, second.unwrap(), main_request, second_request);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }).await.expect("full-window materialization exceeded the existing 1800 second deadline");
    let seconds = began.elapsed().as_secs_f64();
    tx.send(true).unwrap();
    let actual = players_job.await.unwrap();
    let monitoring = monitoring.await.unwrap();
    let preparation: Vec<_> = std::fs::read_to_string(c.root.join("core.log"))
        .unwrap()
        .lines()
        .filter(|l| l.contains("materialization preparation"))
        .map(str::to_owned)
        .collect();
    stop(c, children).await;

    let mut counts = [0; 5];
    for sample in &actual {
        counts[sample.session] += 1;
    }
    let (children, ports) = start(c, path, tokens, 4).await;
    let (_tx, rx) = tokio::sync::watch::channel(false);
    eprintln!("capacity: full-window matched baseline {counts:?}; actual {seconds:.2}s");
    let baseline = players(client.clone(), ports, rx, Some(counts)).await;
    stop(c, children).await;
    let roots: Vec<(String, String)> = sqlx::query_as("SELECT remote_root_path,local_root FROM sync_tasks WHERE id IN ($1,$2) ORDER BY remote_root_path")
        .bind(c.task.as_uuid()).bind(secondary.id().as_uuid()).fetch_all(pool).await.unwrap();
    let second_files: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT file_id,play_key,local_rel_path FROM media_files WHERE task_id=$1 ORDER BY file_id",
    )
    .bind(secondary.id().as_uuid())
    .fetch_all(pool)
    .await
    .unwrap();
    let mut paths_valid = second_files.len() == 1000;
    for (fid, key, rel) in &second_files {
        let i = fid.parse::<usize>().unwrap() - 8_000_000;
        let expected = format!("http://vane.lan:19798/p/115/inbox{i}.mkv");
        paths_valid &= key == &format!("inbox{i}")
            && std::fs::read_to_string(c.root.join("second-library").join(rel)).unwrap()
                == expected;
    }
    let overlap = observations.iter().any(|o| {
        o["main_state"] == "running"
            && o["second_state"] == "running"
            && o["main_progress"]["stage"] == "MATERIALIZING"
            && o["second_progress"]["processed_files"]
                .as_u64()
                .unwrap_or(0)
                > 0
    });
    let sequence = |samples: &[Sample]| {
        let mut keys: Vec<_> = samples
            .iter()
            .map(|s| (s.session, s.round, s.kind))
            .collect();
        keys.sort_unstable();
        keys
    };
    let functional = main.status == "COMPLETED"
        && second.status == "COMPLETED"
        && main_request.state() == State::Succeeded
        && second_request.state() == State::Succeeded
        && main.id == id
        && second.id == second_id
        && main.progress["processed_files"] == videos * 3
        && second.progress["processed_files"] == 1000
        && paths_valid
        && overlap
        && [&main, &second].iter().all(|r| {
            [
                "fs_errors",
                "download_failures",
                "conflicts_create",
                "conflicts_move",
            ]
            .iter()
            .all(|k| r.stats[*k] == 0)
        })
        && actual
            .iter()
            .chain(baseline.iter())
            .chain(short_baseline.iter())
            .all(|s| s.status == 302 && s.valid_location)
        && sequence(&actual) == sequence(&baseline);
    let full_base = quantiles(baseline.iter().map(|s| s.elapsed_ms));
    let full_actual = quantiles(actual.iter().map(|s| s.elapsed_ms));
    let short_actual = quantiles(actual.iter().filter(|s| s.round < 30).map(|s| s.elapsed_ms));
    let short_base = quantiles(short_baseline.iter().map(|s| s.elapsed_ms));
    let check = |base: &Value, actual: &Value| {
        let b = base["p95_ms"].as_f64().unwrap();
        let a = actual["p95_ms"].as_f64().unwrap();
        json!({"baseline_ms":b,"background_ms":a,"allowed_increase_ms":(b*0.2).max(50.0),"passed":a<=b+(b*0.2).max(50.0)})
    };
    json!({"schema":2,"complete":true,"full_window":true,"revision":vane_server::BUILD_REVISION,"videos":videos,"companion_files":videos*2,"directories":videos/10,
        "seed_secs":seed_secs,"database_bytes_after_seed":db_bytes,"resource_policy":vane_core::resources::ResourceParams::default(),"account_quota":"production defaults",
        "checks":{"functional":functional,"short_window_interference":check(&short_base,&short_actual),"full_window_interference":check(&full_base,&full_actual)},
        "materialization":{"seconds":seconds,"main":{"id":main.id,"status":main.status,"stats":main.stats,"progress":main.progress},"second":{"id":second.id,"status":second.status,"stats":second.stats,"progress":second.progress},"main_request":main_request,"second_request":second_request,"overlap":overlap,"roots":roots,"second_paths_valid":paths_valid,
            "observations":observations,"monitor":monitoring,"preparation":preparation,"rounds_per_session":counts},
        "baseline_requests":baseline,"playback_requests":actual,"short_baseline_requests":short_baseline,"baseline_latency":full_base,"playback_latency":full_actual,
        "limits":["offline mock; no real cloud or media server","main listing is seeded; second request traverses the mock through production services",
            "existing test hook dispatches two real request services; automatic scheduling admission competition is not measured",
            "matched full baseline follows materialization; earlier short baseline is also retained","302 only; no CDN bytes or decoding","container fixture includes parent/mock/load overhead; not NAS certification"]})
}

#[tokio::test]
async fn stop_signal_ends_players_without_an_extra_request() {
    let (tx, rx) = tokio::sync::watch::channel(false);
    tx.send(true).unwrap();
    assert!(
        players(client(), vec!["127.0.0.1:1".into()], rx, None)
            .await
            .is_empty()
    );
}
