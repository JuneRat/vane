#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Explicitly opt-in: disposable database, real pg_dump/pg_restore, real proxy
//! process, and 90 seconds of wall time. Never targets the default database.
use vane_library::enums::SyncRunStatus;
use vane_media::{MediaServer, ServerKind};
mod common;
use common::*;
use sqlx::ConnectOptions;
use std::{
    io::Write,
    net::SocketAddr,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use vane_core::{entity::UpstreamUrl, node::NodeId, secret::SecretString};
use vane_db::{
    pool::{connect, migrate},
    repos::{media_servers, proxy_grants},
};
use vane_drivers::open115::{Open115Bases, Open115Driver};
use vane_server::{App, sidecar::CoreSidecar};

struct Child(std::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn free_address() -> SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap()
}
fn proxy(
    core: SocketAddr,
    play: SocketAddr,
    health: SocketAddr,
    config: &std::path::Path,
) -> Child {
    Child(
        Command::new(env!("CARGO_BIN_EXE_vane"))
            .args([
                "proxy",
                "--config",
                config.to_str().unwrap(),
                "--core-url",
                &format!("http://{core}"),
                "--sidecar-token",
                "restore-fixture",
                "--proxy-listen",
                &play.to_string(),
                "--metrics-listen",
                &health.to_string(),
                "--sidecar-poll-secs",
                "1",
                "--node-id",
                "restore-edge",
            ])
            .env_clear()
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}
async fn healthy(client: &reqwest::Client, addr: SocketAddr, child: &mut Child) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            assert!(child.0.try_wait().unwrap().is_none());
            if client
                .get(format!("http://{addr}/healthz"))
                .send()
                .await
                .is_ok_and(|r| r.status() == 200)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
}
async fn serve(
    app: &Arc<App>,
    addr: SocketAddr,
    etags: Arc<Mutex<Vec<Option<String>>>>,
) -> tokio::task::JoinHandle<()> {
    let router = CoreSidecar::with_grants(
        app.proxy.clone(),
        app.pool.clone(),
        app.nodes.clone(),
        app.logs.clone(),
    )
    .router()
    .layer(axum::middleware::from_fn(
        move |req: axum::extract::Request, next: axum::middleware::Next| {
            let etags = etags.clone();
            async move {
                if req.uri().path().ends_with("/snapshot") {
                    etags.lock().unwrap().push(
                        req.headers()
                            .get("if-none-match")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                }
                next.run(req).await
            }
        },
    ));
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() })
}

async fn seed_observation(app: &Arc<App>, local: &std::path::Path) -> uuid::Uuid {
    use vane_cloud::account::Account;
    use vane_core::{enums::DriverKind, ids::FileId};
    use vane_db::repos::{
        accounts, library_observations as observations, library_requests as requests, sync_runs,
        sync_tasks,
    };
    use vane_library::entity::SyncTask;
    use vane_library::{Origin, State, Store, Target};
    vane_server::library::suspend_for_test(app).await;
    let account = Account::register(
        &format!("observation-restore-{}", uuid::Uuid::now_v7().simple()),
        DriverKind::Open115,
        creds("restore-at", "restore-rt", 3600),
    )
    .unwrap();
    accounts::insert(&app.pool, &account, &app.key)
        .await
        .unwrap();
    let task = SyncTask::create(
        &format!("observation-restore-{}", uuid::Uuid::now_v7().simple()),
        account.id(),
        FileId::new("0").unwrap(),
        "/",
        local.to_str().unwrap(),
        &[],
        240,
    )
    .unwrap();
    sync_tasks::insert(&app.pool, &task).await.unwrap();
    let (binding, _) = requests::binding(
        &app.pool,
        task.id().as_uuid(),
        vane_server::library::revision_for_test(app),
    )
    .await
    .unwrap();
    observations::seed(&app.pool, &binding).await.unwrap();
    let id = observations::enqueue(
        &app.pool,
        Target {
            binding,
            relative_path: String::new(),
            directory_id: "0".into(),
        },
        Origin::Scheduled,
    )
    .await
    .unwrap()
    .unwrap();
    let request = requests::PgStore(app.pool.clone())
        .get(id)
        .await
        .unwrap()
        .unwrap();
    let run = sync_runs::start_directory_request(&app.pool, &request)
        .await
        .unwrap();
    observations::begin(&app.pool, id).await.unwrap();
    let progress = vane_library::observation::Progress::fresh()
        .page(Some(1), 1, None)
        .unwrap();
    assert!(observations::commit_page(&app.pool,&request,0,progress,&[("10".into(),serde_json::json!({"parent_id":"0","name":"proof.txt","directory":false,"size_bytes":1,"sha1":null,"mtime":null}))],&[],&[],run.run_seq).await.unwrap());
    observations::complete(&app.pool, id).await.unwrap();
    let evidence = observations::get(&app.pool, id).await.unwrap().unwrap();
    let snapshot = vane_library::cleanup::Snapshot::new(
        request.target().binding.clone(),
        request.scope(),
        request.target().relative_path.clone(),
    )
    .unwrap();
    vane_db::repos::library_cleanup::begin(&app.pool, id, &snapshot)
        .await
        .unwrap();
    vane_db::repos::library_cleanup::complete(
        &app.pool,
        id,
        &request.target().directory_id,
        evidence.completed_at.unwrap(),
    )
    .await
    .unwrap();
    requests::bind_run(&app.pool, &request).await.unwrap();
    sync_runs::finish(
        &app.pool,
        run.id,
        SyncRunStatus::Completed,
        None,
        &serde_json::json!({}),
        None,
    )
    .await
    .unwrap();
    requests::update(&app.pool, id, State::Succeeded, None)
        .await
        .unwrap();
    observations::verify_restore(&app.pool).await.unwrap();
    assert_eq!(
        observations::get(&app.pool, id)
            .await
            .unwrap()
            .unwrap()
            .state,
        "complete"
    );
    id
}

async fn seed_subtrees(pool: &sqlx::PgPool, request: uuid::Uuid) -> serde_json::Value {
    use vane_library::subtree::{Kind, Member, Plan};
    let target: vane_library::Target = serde_json::from_value(
        sqlx::query_scalar("SELECT target FROM library_requests WHERE id=$1")
            .bind(request)
            .fetch_one(pool)
            .await
            .unwrap(),
    )
    .unwrap();
    sqlx::query("UPDATE library_observations SET subtrees_registered=true WHERE request_id=$1")
        .bind(request)
        .execute(pool)
        .await
        .unwrap();
    for (i, state) in ["open", "complete", "deferred", "archived"]
        .iter()
        .enumerate()
    {
        let root = (20 + i * 10).to_string();
        let path = format!("Movie{i}");
        let review = uuid::Uuid::now_v7();
        let plan = Plan::new(
            target.clone(),
            root.clone(),
            path.clone(),
            vec![
                Member::new(
                    root.clone(),
                    "0".into(),
                    path.clone(),
                    Kind::Directory,
                    None,
                    None,
                )
                .unwrap(),
                Member::new(
                    (200 + i).to_string(),
                    root.clone(),
                    format!("{path}/Movie.mkv"),
                    Kind::File,
                    Some(uuid::Uuid::now_v7()),
                    Some(1),
                )
                .unwrap(),
            ],
        )
        .unwrap();
        sqlx::query("INSERT INTO library_subtree_reviews(id,request_id,target,directory_id,relative_path,member_count,state,completed_at) VALUES($1,$2,$3,$4,$5,2,$6,CASE WHEN $6='open' THEN NULL ELSE now() END)").bind(review).bind(request).bind(serde_json::to_value(&target).unwrap()).bind(root).bind(path).bind(state).execute(pool).await.unwrap();
        if *state != "archived" {
            for (index, member) in plan.members().iter().enumerate() {
                let fact = if *state == "open" && index == 1 {
                    None
                } else if *state == "deferred" && index == 1 {
                    Some("unknown")
                } else {
                    Some("missing")
                };
                sqlx::query("INSERT INTO library_subtree_members(review_id,object_id,member,fact,observed_at) VALUES($1,$2,$3,$4,CASE WHEN $4::text IS NULL THEN NULL ELSE now() END)").bind(review).bind(member.id()).bind(serde_json::to_value(member).unwrap()).bind(fact).execute(pool).await.unwrap();
            }
        }
    }
    assert_eq!(
        vane_db::repos::library_subtrees::verify_restore(pool)
            .await
            .unwrap(),
        4
    );
    subtree_snapshot(pool).await
}
async fn subtree_snapshot(pool: &sqlx::PgPool) -> serde_json::Value {
    sqlx::query_scalar("SELECT jsonb_build_object('reviews',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM library_subtree_reviews r),'members',(SELECT jsonb_agg(to_jsonb(m) ORDER BY review_id,object_id) FROM library_subtree_members m))").fetch_one(pool).await.unwrap()
}

async fn seed_disposition(app: &Arc<App>, reviewed: bool) -> (uuid::Uuid, serde_json::Value) {
    use vane_db::repos::{organizer, organizer_executions as executions};
    use vane_organizer::{
        ExecutionCommand, ExecutionFact, ExecutionJournal, InputEntry, OrganizerEngine,
        OrganizerRule, OrganizerRuleParams, enums::OrganizerExecutionEnvironment,
        enums::OrganizerExecutionStatus,
    };
    let (task, account): (uuid::Uuid, uuid::Uuid) =
        sqlx::query_as("SELECT id,account_id FROM sync_tasks LIMIT 1")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    let rule = OrganizerRule::new(OrganizerRuleParams {
        id: uuid::Uuid::now_v7().to_string(),
        name: format!("disposition-restore-{reviewed}"),
        account_id: account.to_string(),
        source_dir_id: "10".into(),
        source_dir_path: "/Inbox".into(),
        target_dir_id: "20".into(),
        target_dir_path: "/Archive".into(),
        trash_dir_id: None,
        trash_dir_path: None,
        config: Default::default(),
        auto_trigger_sync: true,
    })
    .unwrap();
    let mut conn = app.pool.acquire().await.unwrap();
    organizer::save(&mut conn, &rule, true).await.unwrap();
    drop(conn);
    let entry = InputEntry {
        file_id: "100".into(),
        parent_id: "10".into(),
        name: "ABP-123-ch.mp4".into(),
        relative_path: "ABP-123-ch.mp4".into(),
        is_dir: false,
        size_bytes: "200000000".into(),
        sha1: Some("a".repeat(40)),
        mtime: None,
    };
    let plan = OrganizerEngine::new(rule.params().config.clone())
        .unwrap()
        .plan(vec![entry.clone()], vec![], Some(rule.binding().unwrap()))
        .unwrap();
    let preview = organizer::save_plan(
        &app.pool,
        uuid::Uuid::parse_str(&rule.params().id).unwrap(),
        &plan,
    )
    .await
    .unwrap();
    let id = uuid::Uuid::now_v7();
    let mut journal = ExecutionJournal::new(
        id.to_string(),
        preview.to_string(),
        &plan,
        vec![plan.items()[0].item_id().to_owned()],
        [(entry.file_id.clone(), ExecutionFact::from_input(&entry))].into(),
    )
    .unwrap();
    executions::insert_with_claims(
        &app.pool,
        &plan,
        &journal,
        OrganizerExecutionEnvironment::Open115,
        &[task],
    )
    .await
    .unwrap();
    let mut revision = 0;
    let policy = vane_server::library::revision_for_test(app);
    journal.start(&journal.expected(false).unwrap()).unwrap();
    revision = executions::checkpoint(&app.pool, &plan, &journal, revision, &policy)
        .await
        .unwrap();
    journal.dispatch().unwrap();
    revision = executions::checkpoint(&app.pool, &plan, &journal, revision, &policy)
        .await
        .unwrap();
    assert!(matches!(
        journal.current(),
        Some(ExecutionCommand::CreateDirectory { .. })
    ));
    journal.receipt(Some("900".into())).unwrap();
    revision = executions::checkpoint(&app.pool, &plan, &journal, revision, &policy)
        .await
        .unwrap();
    journal
        .observe_after(&journal.expected(true).unwrap())
        .unwrap();
    revision = executions::checkpoint(&app.pool, &plan, &journal, revision, &policy)
        .await
        .unwrap();
    if reviewed {
        journal.dispatch().unwrap();
    } else {
        journal
            .stop(OrganizerExecutionStatus::Cancelled, "admission_denied")
            .unwrap();
    }
    revision = executions::checkpoint(&app.pool, &plan, &journal, revision, &policy)
        .await
        .unwrap();
    if reviewed {
        use vane_organizer::{ExecutionReview, ObservedWorld, ReviewStore};
        let at = time::OffsetDateTime::now_utc();
        let review = ExecutionReview::observe(
            &journal,
            OrganizerExecutionEnvironment::Open115,
            revision,
            ObservedWorld::new(journal.expected(true).unwrap(), at, at).unwrap(),
            None,
        )
        .unwrap();
        let store = vane_db::repos::organizer_dispositions::PgReviewStore(app.pool.clone());
        let execution = store.load(id).await.unwrap().unwrap();
        store.close(id, &execution, &review).await.unwrap();
    } else {
        vane_server::organizer_execution::abandon_remaining(
            app,
            id,
            revision,
            &journal.hash().unwrap(),
        )
        .await
        .unwrap();
    }
    assert!(!executions::blocks_task(&app.pool, task).await.unwrap());
    (id, executions::audit(&app.pool, id, -1, 100).await.unwrap())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL container and 90 seconds of wall time"]
async fn database_restore_expires_old_proxy_health_and_restart_reloads_restored_routes() {
    let (Ok(url), Ok(container)) = (
        std::env::var("VANE_TEST_DATABASE_URL"),
        std::env::var("VANE_TEST_RESTORE_CONTAINER"),
    ) else {
        eprintln!(
            "set VANE_TEST_DATABASE_URL and VANE_TEST_RESTORE_CONTAINER for the isolated restore drill"
        );
        return;
    };
    let admin = connect(&url).await.unwrap();
    let database_user = admin.connect_options().get_username().to_owned();
    let name = format!("vane_restore_{}", uuid::Uuid::now_v7().simple());
    let cleanup_name = name.clone();
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let options = admin.connect_options().as_ref().clone().database(&name);
    let result=tokio::spawn(async move{
        let pool=sqlx::PgPool::connect_with(options).await.unwrap();migrate(&pool).await.unwrap();
        let root=tempfile::tempdir().unwrap();let config=root.path().join("empty.toml");std::fs::write(&config,"").unwrap();
        let media=wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string("restored-media")).mount(&media).await;
        let env=test_env(root.path(),pool.connect_options().to_url_lossy().as_str());
        let driver=Arc::new(Open115Driver::with_bases(Open115Bases::all(&media.uri()),1000).unwrap());
        let app=bootstrap_app(env.clone(),driver.clone(),MockDriver::shared()).await;
        let observation=seed_observation(&app,&root.path().join("library")).await;
        let subtrees=seed_subtrees(&pool,observation).await;
        let (disposition,audit)=seed_disposition(&app,false).await;
        let (reviewed,reviewed_audit)=seed_disposition(&app,true).await;
        let archived_observation=seed_observation(&app,&root.path().join("archived-library")).await;
        sqlx::query("UPDATE library_coverage SET request_id=NULL WHERE request_id=$1").bind(archived_observation).execute(&pool).await.unwrap();
        sqlx::query("UPDATE library_observations SET completed_at=now()-interval '40 days' WHERE request_id=$1").bind(archived_observation).execute(&pool).await.unwrap();
        sqlx::query("UPDATE library_observations SET started_at=completed_at-interval '1 minute' WHERE request_id=$1").bind(archived_observation).execute(&pool).await.unwrap();
        sqlx::query("UPDATE sync_runs SET started_at=now()-interval '41 days' WHERE id=$1").bind(archived_observation).execute(&pool).await.unwrap();
        sqlx::query("UPDATE library_cleanup_observations SET completed_at=(SELECT completed_at FROM library_observations WHERE request_id=$1) WHERE run_id=$1").bind(archived_observation).execute(&pool).await.unwrap();
        assert_eq!(vane_db::repos::library_observations::prune_details(&pool,1,0).await.unwrap(),1);
        let retired_task:uuid::Uuid=sqlx::query_scalar("SELECT task_id FROM library_requests WHERE id=$1").bind(archived_observation).fetch_one(&pool).await.unwrap();
        vane_db::repos::sync_tasks::retire(&pool,vane_core::ids::TaskId::from_uuid(retired_task)).await.unwrap();
        let retired_rule:uuid::Uuid=sqlx::query_scalar("SELECT rule_id FROM organizer_executions WHERE id=$1").bind(disposition).fetch_one(&pool).await.unwrap();
        let mut tx=pool.begin().await.unwrap();vane_db::repos::organizer::retire(&mut tx,retired_rule).await.unwrap();tx.commit().await.unwrap();

        let server=MediaServer::register("restore",ServerKind::Emby,UpstreamUrl::new(&media.uri()).unwrap(),SecretString::new("fixture-key"),Some("restored.fixture"),None,vec![]).unwrap();
        media_servers::insert(&pool,&server,&app.key).await.unwrap();app.reload_servers().await.unwrap();
        let node=NodeId::new("restore-edge").unwrap();
        proxy_grants::create(&pool,&node,&blake3::hash(b"restore-fixture").to_hex(),&[server.id().as_uuid()]).await.unwrap();
        let old_revision=app.proxy.snapshot().config_revision;
        let cleanup_evidence:Vec<serde_json::Value>=sqlx::query_scalar("SELECT to_jsonb(c) FROM library_cleanup_observations c ORDER BY run_id").fetch_all(&pool).await.unwrap();
        assert_eq!(cleanup_evidence.len(),2);
        let dump=Command::new("docker").args(["exec",&container,"pg_dump","-U",&database_user,"-Fc","-d",&name]).stderr(Stdio::null()).output().unwrap();
        assert!(dump.status.success(),"isolated pg_dump failed");
        sqlx::query("UPDATE library_subtree_members SET fact='unknown',observed_at=now()").execute(&pool).await.unwrap();
        sqlx::query("UPDATE media_servers SET route_host='newer.fixture' WHERE id=$1").bind(server.id().as_uuid()).execute(&pool).await.unwrap();
        app.reload_servers().await.unwrap();let newer=app.proxy.snapshot().config_revision;assert!(newer>old_revision);
        let (core_addr,play_addr,health_addr)=(free_address(),free_address(),free_address());
        let etags=Arc::new(Mutex::new(Vec::new()));let core=serve(&app,core_addr,etags.clone()).await;
        let client=reqwest::Client::builder().timeout(Duration::from_secs(2)).build().unwrap();
        let mut edge=proxy(core_addr,play_addr,health_addr,&config);healthy(&client,health_addr,&mut edge).await;
        tokio::time::timeout(Duration::from_secs(5),async{while !etags.lock().unwrap().iter().any(Option::is_some){tokio::time::sleep(Duration::from_millis(50)).await;}}).await.unwrap();
        let applied=etags.lock().unwrap().iter().flatten().last().unwrap().clone();
        assert_eq!(client.get(format!("http://{play_addr}/System/Info/Public")).header("host","newer.fixture").send().await.unwrap().text().await.unwrap(),"restored-media");
        core.abort();let _=core.await;app.shutdown(Duration::from_secs(1)).await;drop(app);
        let mut restore=Command::new("docker").args(["exec","-i",&container,"pg_restore","--clean","--if-exists","--single-transaction","--no-owner","--no-acl","-U",&database_user,"-d",&name]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        restore.stdin.take().unwrap().write_all(&dump.stdout).unwrap();assert!(restore.wait().unwrap().success(),"isolated pg_restore failed");
        assert_eq!(subtree_snapshot(&pool).await,subtrees,"original scopes, versions, timestamps and pending members survive pg_restore");
        assert_eq!(sqlx::query_scalar::<_,serde_json::Value>("SELECT to_jsonb(c) FROM library_cleanup_observations c ORDER BY run_id").fetch_all(&pool).await.unwrap(),cleanup_evidence,"cleanup bindings and complete timestamps survive pg_restore");
        assert_eq!(vane_db::repos::library_subtrees::verify_restore(&pool).await.unwrap(),4);
        println!("subtree pg_dump/pg_restore: four states and pending facts preserved");
        assert_eq!(vane_db::repos::organizer_recovery::verify(&pool).await.unwrap()["organizer_execution_dispositions"],2);
        assert_eq!(vane_db::repos::organizer_executions::audit(&pool,reviewed,-1,100).await.unwrap(),reviewed_audit);
        let reviewed_closure=vane_db::repos::organizer_dispositions::get(&pool,reviewed).await.unwrap().unwrap();
        assert_eq!(reviewed_closure.snapshot().kind,"abandon_reviewed");
        assert_eq!(reviewed_closure.review().unwrap().snapshot().position,vane_organizer::ReviewPosition::After);
        assert!(vane_db::repos::organizer_executions::get(&pool,reviewed).await.unwrap().unwrap().journal.snapshot().steps.iter().any(|step|step.status==vane_organizer::enums::OrganizerStepStatus::InFlight));
        assert!(vane_db::repos::organizer_executions::request_resume(&pool,reviewed).await.is_err());
        assert_eq!(vane_db::repos::organizer_executions::audit(&pool,disposition,-1,100).await.unwrap(),audit);
        let closed=vane_db::repos::organizer_dispositions::get(&pool,disposition).await.unwrap().unwrap();
        assert_eq!(closed.snapshot().kind,"abandon_remaining");
        assert!(vane_db::repos::organizer_executions::request_resume(&pool,disposition).await.is_err());
        let task:uuid::Uuid=sqlx::query_scalar("SELECT task_id FROM organizer_task_claims WHERE execution_id=$1").bind(disposition).fetch_one(&pool).await.unwrap();
        assert!(!vane_db::repos::organizer_executions::blocks_task(&pool,task).await.unwrap());
        assert_eq!(vane_db::repos::library_observations::verify_restore(&pool).await.unwrap(),2);
        assert_eq!(vane_db::repos::library_observations::get(&pool,observation).await.unwrap().unwrap().state,"complete");
        let facts:i64=sqlx::query_scalar("SELECT count(*) FROM library_observation_objects WHERE request_id=$1").bind(observation).fetch_one(&pool).await.unwrap();assert_eq!(facts,1);
        vane_db::repos::sync_tasks::verify_lifecycle(&pool).await.unwrap();
        assert!(vane_db::repos::sync_tasks::get(&pool,vane_core::ids::TaskId::from_uuid(retired_task)).await.unwrap().unwrap().retired_at().is_some());
        assert!(vane_db::repos::organizer::get(&pool,retired_rule).await.unwrap().unwrap().retired_at.is_some());
        let archived=vane_db::repos::library_observations::get(&pool,archived_observation).await.unwrap().unwrap();assert!(archived.details_archived_at.is_some());
        let trimmed:i64=sqlx::query_scalar("SELECT count(*) FROM library_observation_objects WHERE request_id=$1").bind(archived_observation).fetch_one(&pool).await.unwrap();assert_eq!(trimmed,0);
        assert!(vane_db::repos::sync_runs::start(&pool,vane_core::ids::TaskId::from_uuid(retired_task),vane_library::enums::SyncRunMode::Full,0,0).await.is_err());
        let recovery=vane_db::repos::recovery::prepare(&pool).await.unwrap();
        vane_db::repos::recovery::verify_restore(&pool).await.unwrap();
        let held_dump=Command::new("docker").args(["exec",&container,"pg_dump","-U",&database_user,"-Fc","-d",&name]).stderr(Stdio::null()).output().unwrap();
        assert!(held_dump.status.success());
        let mut held_restore=Command::new("docker").args(["exec","-i",&container,"pg_restore","--clean","--if-exists","--single-transaction","--no-owner","--no-acl","-U",&database_user,"-d",&name]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        held_restore.stdin.take().unwrap().write_all(&held_dump.stdout).unwrap();assert!(held_restore.wait().unwrap().success());
        vane_db::repos::recovery::verify_restore(&pool).await.unwrap();
        let restored=bootstrap_app(env,driver,MockDriver::shared()).await;
        assert!(vane_db::repos::recovery::status(&pool).await.unwrap().unwrap().held);
        assert_eq!(vane_db::repos::recovery::status(&pool).await.unwrap().unwrap().epoch,recovery.epoch);
        assert!(!vane_db::repos::recovery::allowed(&pool).await.unwrap());
        assert_eq!(restored.proxy.snapshot().config_revision,old_revision);
        assert_eq!(restored.proxy.servers().servers()[0].route_host.as_deref(),Some("restored.fixture"));
        etags.lock().unwrap().clear();let core=serve(&restored,core_addr,etags.clone()).await;
        let start=Instant::now();
        // Deliberately real time: no SnapshotHealth::mark or virtual clock.
        tokio::time::sleep(Duration::from_secs(91)).await;
        assert_eq!(client.get(format!("http://{health_addr}/healthz")).send().await.unwrap().status(),503);
        let requests=etags.lock().unwrap().clone();assert!(requests.len()>=2);
        assert!(requests.iter().all(|tag|tag.as_deref()==Some(applied.as_str())),"rejected rollback must not acknowledge the lower ETag");
        println!("restored revision {old_revision} < proxy revision {newer}; real elapsed {:?}; health 503; applied ETag unchanged across {} polls",start.elapsed(),requests.len());
        // Remove the disposable edge from traffic by stopping its listener.
        drop(edge);assert!(tokio::net::TcpStream::connect(play_addr).await.is_err());
        etags.lock().unwrap().clear();let mut restarted=proxy(core_addr,play_addr,health_addr,&config);healthy(&client,health_addr,&mut restarted).await;
        assert!(etags.lock().unwrap().first().unwrap().is_none(),"fresh bootstrap is unconditional");
        assert_eq!(client.get(format!("http://{play_addr}/System/Info/Public")).header("host","restored.fixture").send().await.unwrap().text().await.unwrap(),"restored-media");
        println!("proxy restarted: health 200, restored host routed to fixture; traffic validation passed");
        drop(restarted);core.abort();let _=core.await;restored.shutdown(Duration::from_secs(1)).await;drop(restored);pool.close().await;
    }).await;
    sqlx::query(&format!("DROP DATABASE {cleanup_name} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error.into_panic());
    }
}
