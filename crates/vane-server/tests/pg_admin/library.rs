use super::*;
use uuid::Uuid;
use vane_core::ids::SyncRunId;
use vane_db::repos::library_requests::{self as repo, PgStore};
use vane_library::{State, Store};
use vane_server::library::{dispatch_for_test, suspend_for_test};

#[path = "library_subtrees.rs"]
mod subtrees;

#[path = "library_cli.rs"]
mod cli;
#[path = "library_cron.rs"]
mod cron;
#[path = "library_events.rs"]
mod events;
#[path = "library_retry.rs"]
mod retry;
#[path = "library_rotation.rs"]
mod rotation;
#[path = "library_webhook_script.rs"]
mod webhook_script;

async fn request(
    app: &Arc<vane_server::App>,
    method: &str,
    uri: &str,
    token: &str,
    key: Option<&str>,
    body: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    use tower::ServiceExt;
    let mut builder = http::Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    if let Some(key) = key {
        builder = builder.header("Idempotency-Key", key);
    }
    let response = vane_server::admin::router(app.clone())
        .oneshot(
            builder
                .body(axum::body::Body::from(
                    body.map_or(String::new(), |v| v.to_string()),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}
fn directory(id: &'static str, name: &str) -> SimpleEntry {
    SimpleEntry {
        id,
        name: name.into(),
        is_dir: true,
        size: 0,
        pc: None,
        sha1: None,
    }
}
fn tree(fx: &Fixture) {
    set_listing(
        &fx.storage,
        vec![directory("10", "Movie"), directory("20", "Other")],
    );
    fx.storage.dirs.lock().unwrap().insert(
        "10".into(),
        vec![sfile("101", "Movie.mkv", 700 * 1024 * 1024, "pcr1")],
    );
    fx.storage.dirs.lock().unwrap().insert("20".into(), vec![]);
    *fx.storage.ancestors.lock().unwrap() = Some(vec![
        (
            "10".into(),
            vec![("0".into(), String::new()), ("10".into(), "Movie".into())],
        ),
        (
            "20".into(),
            vec![("0".into(), String::new()), ("20".into(), "Other".into())],
        ),
    ]);
}
async fn setup(pool: &PgPool) -> (Fixture, TaskId, String, Uuid) {
    let fx = fixture(pool).await;
    suspend_for_test(&fx.app).await;
    fx.app
        .webhook_limiter
        .configure(1000, Duration::from_secs(1));
    let account = create_account(&fx.app, "library-r1").await;
    let (task, _) = create_task(&fx.app, account, format!("{}/library", fx.root()), None).await;
    tree(&fx);
    let (status, body) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/sync-tasks/{task}/webhook-clients"),
        Some(TOKEN),
        Some(serde_json::json!({"name":"automation"})),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let token = body["token"].as_str().unwrap().to_owned();
    let client = body["id"].as_str().unwrap().parse().unwrap();
    (fx, task, token, client)
}
async fn submit(fx: &Fixture, token: &str, key: &str, path: &str) -> Uuid {
    let (status, body) = request(
        &fx.app,
        "POST",
        "/api/v1/library/requests",
        token,
        Some(key),
        Some(serde_json::json!({"path":path})),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    body["request_id"].as_str().unwrap().parse().unwrap()
}
pub(super) async fn wait_state(app: &Arc<vane_server::App>, id: Uuid, expected: State) {
    assert!(
        until(
            || async {
                dispatch_for_test(app, id).await.unwrap();
                PgStore(app.pool.clone())
                    .get(id)
                    .await
                    .unwrap()
                    .unwrap()
                    .state()
                    == expected
            },
            Duration::from_secs(15)
        )
        .await,
        "expected {expected:?}: {:?}",
        PgStore(app.pool.clone()).get(id).await
    );
}

async fn reconcile(fx: &Fixture, task: TaskId, directory: &str, path: &str) -> Uuid {
    use vane_db::repos::library_observations as observations;
    let (binding, _) = repo::binding(
        &fx.app.pool,
        task.as_uuid(),
        vane_server::library::revision_for_test(&fx.app),
    )
    .await
    .unwrap();
    observations::seed(&fx.app.pool, &binding).await.unwrap();
    observations::enqueue(
        &fx.app.pool,
        vane_library::Target {
            binding,
            relative_path: path.into(),
            directory_id: directory.into(),
        },
        vane_library::Origin::Scheduled,
    )
    .await
    .unwrap()
    .unwrap()
}
pub(super) async fn age_missing(pool: &PgPool, task: TaskId) {
    sqlx::query("UPDATE media_files SET last_seen_at=now()-interval '2 days' WHERE task_id=$1")
        .bind(task.as_uuid())
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE library_missing SET first_missing_at=now()-interval '25 hours' WHERE media_file_id IN(SELECT id FROM media_files WHERE task_id=$1)").bind(task.as_uuid()).execute(pool).await.unwrap();
}
fn hashed(id: &'static str, name: &str) -> SimpleEntry {
    let mut entry = sfile(id, name, 700 * 1024 * 1024, id);
    entry.sha1 = Some("0123456789abcdef0123456789abcdef01234567".into());
    entry
}

#[tokio::test]
#[ignore]
async fn library_automatic_cleanup_freezes_the_whole_over_budget_scope() {
    event_cases::with_event_database(|pool| async move {
        use vane_db::repos::{media_files, pending_deletes};
        let (fx, task, token, _) = setup(&pool).await;
        let account = vane_db::repos::sync_tasks::get(&pool, task)
            .await
            .unwrap()
            .unwrap()
            .account_id();
        // This case tests six-object budget atomicity. Quota-wait races have
        // their own HeldClock cases; allow all required identity probes here.
        let limits =
            vane_cloud::account::RateLimits::from_params(vane_cloud::account::QuotaParams {
                list_qps: 100.0,
                ..vane_cloud::account::QuotaParams::DEFAULT
            })
            .unwrap();
        vane_db::repos::accounts::set_limits(&pool, account, limits)
            .await
            .unwrap();
        let files: Vec<_> = (101..107)
            .map(|id| {
                hashed(
                    Box::leak(id.to_string().into_boxed_str()),
                    &format!("Movie-{id}.mkv"),
                )
            })
            .collect();
        fx.storage.dirs.lock().unwrap().insert("10".into(), files);
        let initial = submit(&fx, &token, "initial", "Movie").await;
        wait_state(&fx.app, initial, State::Succeeded).await;
        fx.storage.dirs.lock().unwrap().insert("10".into(), vec![]);
        fx.storage
            .presence_results
            .lock()
            .unwrap()
            .extend((0..6).map(|_| vane_drivers::ObjectPresence::Missing));
        let first = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, first, State::Succeeded).await;
        age_missing(&pool, task).await;
        fx.storage
            .presence_results
            .lock()
            .unwrap()
            .extend((0..6).map(|_| vane_drivers::ObjectPresence::Missing));
        let second = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, second, State::NeedsReview).await;
        assert_eq!(*fx.storage.search_calls.lock().unwrap(), 0);
        assert_eq!(
            pending_deletes::list_pending(&pool, task)
                .await
                .unwrap()
                .len(),
            6
        );
        assert!(
            media_files::list_live(&pool, task)
                .await
                .unwrap()
                .iter()
                .all(|r| r.status() == vane_library::enums::FileStatus::DeleteFrozen)
        );
        for id in 101..107 {
            assert!(
                std::path::Path::new(&format!("{}/library/Movie/Movie-{id}.strm", fx.root()))
                    .exists()
            );
        }
        let report = fx
            .app
            .engine
            .approve_pending(task, vane_library_adapter::ApprovalSelection::All)
            .await
            .unwrap();
        assert_eq!(report.left_pending, 6);
        assert!(report.resolved.is_empty());
        assert_eq!(
            pending_deletes::list_pending(&pool, task)
                .await
                .unwrap()
                .len(),
            6
        );
        assert_eq!(*fx.storage.search_calls.lock().unwrap(), 0);
        fx.storage.presence_calls.lock().unwrap().clear();
        // Frozen evidence does not stop subsequent add/update observations.
        let third = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, third, State::Succeeded).await;
        assert_eq!(
            pending_deletes::list_pending(&pool, task)
                .await
                .unwrap()
                .len(),
            6
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_observation_page_failure_rolls_back_facts_staging_and_cursor() {
    event_cases::with_event_database(|pool|async move {
        use vane_db::repos::library_observations as observations;
        let (fx,task,_,_)=setup(&pool).await;
        let id=reconcile(&fx,task,"10","Movie").await;
        let request=PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        let admitted=fx.app.engine.try_reserve_library_request(&request).await.unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run)=admitted else {panic!("expected reservation");};
        observations::begin(&pool,id).await.unwrap();
        // Fail the last SQL write, after facts and staging have been attempted.
        sqlx::query("CREATE FUNCTION fail_observation_page() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'test page rollback'; END $$").execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER fail_observation_page BEFORE UPDATE OF bfs_checkpoint ON sync_runs FOR EACH ROW EXECUTE FUNCTION fail_observation_page()").execute(&pool).await.unwrap();
        let next=vane_library::observation::Progress::fresh().page(Some(1),1,None).unwrap();
        let item=vane_db::rows::StagedItem{file_id:"101".into(),play_key:Some("101".into()),file_category:vane_library::enums::FileCategory::Video,remote_rel_path:"Movie/Movie.mkv".into(),size_bytes:700*1024*1024,sha1:None,remote_mtime:None};
        assert!(observations::commit_page(&pool,&request,0,next,&[("101".into(),serde_json::json!({"name":"Movie.mkv"}))],&[item],&[],1).await.is_err());
        assert_eq!(observations::get(&pool,id).await.unwrap().unwrap().next_offset,0);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_observation_objects WHERE request_id=$1").bind(id).fetch_one(&pool).await.unwrap(),0);
        assert_eq!(sync_runs::staged_items(&pool,vane_core::ids::SyncRunId::from_uuid(id)).await.unwrap().len(),0);
        sqlx::query("DROP TRIGGER fail_observation_page ON sync_runs").execute(&pool).await.unwrap();
        drop(run);
        wait_state(&fx.app,id,State::Succeeded).await;
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn library_observation_expiry_and_binding_changes_never_authorize_missing() {
    event_cases::with_event_database(|pool|async move {
        use vane_db::repos::library_observations as observations;
        let (fx,task,_,_)=setup(&pool).await;
        let id=reconcile(&fx,task,"10","Movie").await;
        let request=PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        let admitted=fx.app.engine.try_reserve_library_request(&request).await.unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run)=admitted else {panic!("expected reservation");};
        observations::begin(&pool,id).await.unwrap();
        sqlx::query("UPDATE library_observations SET started_at=now()-interval '2 days' WHERE request_id=$1").bind(id).execute(&pool).await.unwrap();
        drop(run);wait_state(&fx.app,id,State::Failed).await;
        assert_eq!(observations::get(&pool,id).await.unwrap().unwrap().gap_reason.as_deref(),Some("directory observation expired"));
        let changed=reconcile(&fx,task,"10","Movie").await;
        sqlx::query("UPDATE sync_tasks SET soft_delete_scans=soft_delete_scans+1 WHERE id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        wait_state(&fx.app,changed,State::NeedsReview).await;
        assert_eq!(PgStore(pool.clone()).get(changed).await.unwrap().unwrap().issue(),Some(vane_library::Issue::BindingChanged));
        assert!(observations::get(&pool,changed).await.unwrap().is_none());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_missing").fetch_one(&pool).await.unwrap(),0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn only_explicit_event_hints_admit_directory_checks() {
    event_cases::with_event_database(|pool|async move {
        use vane_db::repos::library_observations as observations;
        let (fx,task,token,_)=setup(&pool).await;
        vane_server::library::rotate_for_test(&fx.app,32).await.unwrap();
        assert!(repo::page(&pool,task.as_uuid(),None).await.unwrap().is_empty());
        sqlx::query("INSERT INTO library_coverage(task_id,directory_id,binding_generation,relative_path,event_hint) SELECT id,remote_root_id,library_generation,'',true FROM sync_tasks WHERE id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        vane_server::library::rotate_for_test(&fx.app,32).await.unwrap();
        let root=repo::page(&pool,task.as_uuid(),None).await.unwrap().pop().unwrap();
        assert_eq!(root.target().directory_id,"0");
        assert_eq!(root.scope(),vane_library::Scope::Directory);
        wait_state(&fx.app,root.id(),State::Succeeded).await;
        let coverage=observations::coverage_page(&pool,task.as_uuid(),None).await.unwrap();
        assert_eq!(coverage.len(),3);
        assert!(coverage.iter().any(|c|c.directory_id=="10" && c.last_complete_at.is_none()));
        sqlx::query("UPDATE library_coverage SET event_hint=true WHERE task_id=$1 AND directory_id='10'").bind(task.as_uuid()).execute(&pool).await.unwrap();
        vane_server::library::rotate_for_test(&fx.app,32).await.unwrap();
        let first=repo::page(&pool,task.as_uuid(),None).await.unwrap().pop().unwrap();
        assert_eq!(first.target().directory_id,"10");
        wait_state(&fx.app,first.id(),State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm",fx.root())).exists());
        // An overdue directory alone is not an event.
        fx.storage.dirs.lock().unwrap().get_mut("10").unwrap().push(sfile("102","Lost.mkv",700*1024*1024,"pclost"));
        sqlx::query("UPDATE library_coverage SET next_due=now()-interval '1 day' WHERE task_id=$1 AND directory_id='10'").bind(task.as_uuid()).execute(&pool).await.unwrap();
        vane_server::library::rotate_for_test(&fx.app,32).await.unwrap();
        assert_eq!(repo::page(&pool,task.as_uuid(),None).await.unwrap().len(),2);
        sqlx::query("UPDATE library_coverage SET event_hint=true WHERE task_id=$1 AND directory_id='10'").bind(task.as_uuid()).execute(&pool).await.unwrap();
        vane_server::library::rotate_for_test(&fx.app,32).await.unwrap();
        let repair=repo::page(&pool,task.as_uuid(),None).await.unwrap().pop().unwrap();
        wait_state(&fx.app,repair.id(),State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{}/library/Movie/Lost.strm",fx.root())).exists());
        assert!(observations::get(&pool,repair.id()).await.unwrap().unwrap().progress().unwrap().complete());
        let (status,body)=admin_call(fx.app.clone(),"GET",&format!("/api/v1/sync-tasks/{task}/coverage"),Some(TOKEN),None).await;
        assert_eq!(status,200,"{body}");assert_eq!(body["items"].as_array().unwrap().len(),3);
        assert_eq!(admin_call(fx.app.clone(),"GET",&format!("/api/v1/sync-tasks/{task}/coverage"),Some(&token),None).await.0,401);
        assert_eq!(request(&fx.app,"POST","/api/v1/library/requests",&token,Some("root-blocked"),Some(serde_json::json!({"path":"/"}))).await.0,400);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn library_observation_resumes_exact_pages_and_rejects_cross_page_duplicates() {
    event_cases::with_event_database(|pool| async move {
        use vane_db::repos::library_observations as observations;
        let (fx, task, _, _) = setup(&pool).await;
        let entries: Vec<_> = (1000..2001)
            .map(|id| {
                sfile(
                    Box::leak(id.to_string().into_boxed_str()),
                    "ignored.txt",
                    1,
                    "ignored",
                )
            })
            .collect();
        fx.storage.dirs.lock().unwrap().insert("10".into(), entries);
        let id = reconcile(&fx, task, "10", "Movie").await;
        let request = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        let admitted = fx
            .app
            .engine
            .try_reserve_library_request(&request)
            .await
            .unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run) = admitted else {
            panic!("expected reservation");
        };
        // Direct engine execution uses the same durable admission as dispatch.
        repo::bind_run(&pool, &request).await.unwrap();
        PgStore(pool.clone())
            .update(id, State::Running, None)
            .await
            .unwrap();
        assert_eq!(
            run.run().await.unwrap().report().status,
            SyncRunStatus::PausedCooldown
        );
        let saved = observations::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(
            (saved.pages, saved.next_offset, saved.state.as_str()),
            (4, 800, "open")
        );
        assert!(observations::verify_restore(&pool).await.unwrap() > 0);
        fx.storage.listing_calls.lock().unwrap().clear();
        // A new engine owner uses the saved identity and SQL page cursor.
        let admitted = fx
            .app
            .engine
            .try_reserve_library_request(&request)
            .await
            .unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run) = admitted else {
            panic!("expected resume");
        };
        assert!(run.is_resume());
        assert_eq!(
            run.run().await.unwrap().report().status,
            SyncRunStatus::Completed
        );
        wait_state(&fx.app, id, State::Succeeded).await;
        let offsets: Vec<_> = fx
            .storage
            .listing_calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(dir, _, _)| dir == "10")
            .map(|(_, offset, limit)| {
                assert_eq!(*limit, 200);
                *offset
            })
            .collect();
        assert_eq!(offsets, vec![800, 1000]);
        let mut entries: Vec<_> = (3000..3200)
            .map(|id| {
                sfile(
                    Box::leak(id.to_string().into_boxed_str()),
                    "ignored.txt",
                    1,
                    "ignored",
                )
            })
            .collect();
        entries.push(entries[0].clone());
        fx.storage.dirs.lock().unwrap().insert("10".into(), entries);
        let bad = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, bad, State::Failed).await;
        let saved = observations::get(&pool, bad).await.unwrap().unwrap();
        assert_eq!((saved.state.as_str(), saved.next_offset), ("gap", 200));
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_automatic_cleanup_requires_distinct_evidence_and_time_grace() {
    event_cases::with_event_database(|pool| async move {
        use vane_db::repos::{library_observations as observations, media_files};
        let (fx, task, token, _) = setup(&pool).await;
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .insert("10".into(), vec![hashed("101", "Movie.mkv")]);
        let initial = submit(&fx, &token, "initial", "Movie").await;
        wait_state(&fx.app, initial, State::Succeeded).await;
        fx.storage.dirs.lock().unwrap().insert("10".into(), vec![]);
        fx.storage
            .presence_results
            .lock()
            .unwrap()
            .push_back(vane_drivers::ObjectPresence::Missing);
        let first = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, first, State::Succeeded).await;
        let row = media_files::get_by_file_id(&pool, task, "101")
            .await
            .unwrap()
            .unwrap();
        let seq = sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(first))
            .await
            .unwrap()
            .unwrap()
            .seq();
        let request = PgStore(pool.clone()).get(first).await.unwrap().unwrap();
        for _ in 0..2 {
            assert_eq!(
                observations::missing(&pool, &request, row.id(), seq, row.row_version())
                    .await
                    .unwrap()
                    .unwrap()
                    .0,
                1
            );
        }
        assert_eq!(*fx.storage.presence_calls.lock().unwrap(), vec!["101"]);
        age_missing(&pool, task).await;
        fx.storage.presence_results.lock().unwrap().extend([
            vane_drivers::ObjectPresence::Missing,
            vane_drivers::ObjectPresence::Missing,
        ]);
        let second = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, second, State::Succeeded).await;
        assert_eq!(
            *fx.storage.presence_calls.lock().unwrap(),
            vec!["101", "101", "101"]
        );
        assert_eq!(*fx.storage.search_calls.lock().unwrap(), 0);
        assert_eq!(
            media_files::get_by_file_id(&pool, task, "101")
                .await
                .unwrap()
                .unwrap()
                .status(),
            vane_library::enums::FileStatus::Deleted
        );
        assert!(!std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        assert!(observations::verify_restore(&pool).await.unwrap() >= 2);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_automatic_cleanup_preserves_unknown_reappearing_and_foreign_files() {
    event_cases::with_event_database(|pool| async move {
        use vane_db::repos::media_files;
        let (fx, task, token, _) = setup(&pool).await;
        fx.storage.dirs.lock().unwrap().insert(
            "10".into(),
            vec![
                hashed("101", "Movie.mkv"),
                sfile("102", "Unknown.mkv", 700 * 1024 * 1024, "pcunknown"),
            ],
        );
        let initial = submit(&fx, &token, "initial", "Movie").await;
        wait_state(&fx.app, initial, State::Succeeded).await;
        fx.storage.dirs.lock().unwrap().insert("10".into(), vec![]);
        fx.storage.presence_results.lock().unwrap().extend([vane_drivers::ObjectPresence::Missing, vane_drivers::ObjectPresence::Missing]);
        let first = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, first, State::Succeeded).await;
        age_missing(&pool, task).await;
        // A stale old-hash search reports no results, but the same ID survives
        // with different contents and location. Current identity protects it.
        fx.storage.search_results.lock().unwrap().push_back(vane_drivers::SearchResult {
            entries: vec![], complete: true});
        fx.storage.dirs.lock().unwrap().insert("20".into(), vec![SimpleEntry {
            sha1: Some("b".repeat(40)), ..hashed("101", "Changed.mkv")
        }]);
        fx.storage.presence_results.lock().unwrap().extend([
            vane_drivers::ObjectPresence::Present(vane_core::ids::FileId::new("101").unwrap()),
            vane_drivers::ObjectPresence::Unknown,
        ]);
        let second = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, second, State::Succeeded).await;
        for file in ["101", "102"] {
            assert_eq!(
                media_files::get_by_file_id(&pool, task, file)
                    .await
                    .unwrap()
                    .unwrap()
                    .status(),
                vane_library::enums::FileStatus::Active
            );
        }
        assert_eq!(*fx.storage.search_calls.lock().unwrap(), 0);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_missing WHERE media_file_id IN(SELECT id FROM media_files WHERE file_id='101')").fetch_one(&pool).await.unwrap(),0);
        fx.storage.presence_results.lock().unwrap().extend([vane_drivers::ObjectPresence::Missing, vane_drivers::ObjectPresence::Unknown]);
        let third = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, third, State::Succeeded).await;
        age_missing(&pool, task).await;
        let path = format!("{}/library/Movie/Movie.strm", fx.root());
        std::fs::write(&path, "user-owned replacement").unwrap();
        fx.storage.presence_results.lock().unwrap().extend([vane_drivers::ObjectPresence::Missing, vane_drivers::ObjectPresence::Unknown, vane_drivers::ObjectPresence::Missing]);
        let fourth = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, fourth, State::Failed).await;
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "user-owned replacement"
        );
        assert_eq!(
            media_files::get_by_file_id(&pool, task, "101")
                .await
                .unwrap()
                .unwrap()
                .status(),
            vane_library::enums::FileStatus::Active
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_request_is_durable_idempotent_scoped_and_materializes_once() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        let (left, right) = tokio::join!(
            submit(&fx, &token, "event-1", "Movie"),
            submit(&fx, &token, "event-1", "Movie")
        );
        assert_eq!(left, right);
        assert_eq!(submit(&fx, &token, "event-1", "/Movie/").await, left);
        let conflict = request(
            &fx.app,
            "POST",
            "/api/v1/library/requests",
            &token,
            Some("event-1"),
            Some(serde_json::json!({"path":"Other"})),
        )
        .await;
        assert_eq!(conflict.0, 409, "{conflict:?}");
        assert_eq!(
            request(
                &fx.app,
                "POST",
                "/api/v1/library/requests",
                TOKEN,
                Some("wrong"),
                Some(serde_json::json!({"path":"Movie"}))
            )
            .await
            .0,
            401
        );
        let (status, other) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/sync-tasks/{task}/webhook-clients"),
            Some(TOKEN),
            Some(serde_json::json!({"name":"second"})),
        )
        .await;
        assert_eq!(status, 201);
        let uri = format!("/api/v1/library/requests/{left}");
        assert_eq!(
            request(
                &fx.app,
                "GET",
                &uri,
                other["token"].as_str().unwrap(),
                None,
                None
            )
            .await
            .0,
            404
        );
        assert_eq!(
            request(
                &fx.app,
                "POST",
                &format!("{uri}/cancel"),
                other["token"].as_str().unwrap(),
                None,
                None
            )
            .await
            .0,
            404
        );
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0, "acceptance never requires a live executor");
        wait_state(&fx.app, left, State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_runs WHERE task_id=$1")
            .bind(task.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
        let (_, view) = request(&fx.app, "GET", &uri, &token, None, None).await;
        assert_eq!(view["state"], "succeeded");
        assert_eq!(repo::verify_restore(&pool).await.unwrap(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_sync_capacity_waits_without_allocating_a_run_then_completes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        let first = fx.app.engine.capacity.try_acquire().unwrap();
        let second = fx.app.engine.capacity.try_acquire().unwrap();
        let id = submit(&fx, &token, "capacity-wait", "Movie").await;
        dispatch_for_test(&fx.app, id).await.unwrap();
        let waiting = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        assert_eq!(waiting.state(), State::Waiting);
        assert_eq!(waiting.issue(), Some(vane_library::Issue::Capacity));
        assert!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .is_empty()
        );
        drop(first);
        drop(second);
        dispatch_for_test(&fx.app, id).await.unwrap();
        wait_state(&fx.app, id, State::Succeeded).await;
        assert_eq!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .len(),
            1
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_busy_paused_and_cancelled_requests_keep_their_own_targets() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        let old = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        sync_runs::set_status(&pool, old.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        let id = submit(&fx, &token, "new-target", "Movie").await;
        dispatch_for_test(&fx.app, id).await.unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Waiting
        );
        assert!(
            sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(id))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            sync_runs::get(&pool, old.id)
                .await
                .unwrap()
                .unwrap()
                .status()
                .unwrap(),
            SyncRunStatus::PausedCooldown
        );
        let uri = format!("/api/v1/library/requests/{id}/cancel");
        assert_eq!(
            request(&fx.app, "POST", &uri, &token, None, None).await.0,
            202
        );
        wait_state(&fx.app, id, State::Cancelled).await;
        assert_eq!(
            sync_runs::get(&pool, old.id)
                .await
                .unwrap()
                .unwrap()
                .status()
                .unwrap(),
            SyncRunStatus::PausedCooldown
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_identity_policy_and_revocation_fail_closed() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, client) = setup(&pool).await;
        let moved = submit(&fx, &token, "moved", "Movie").await;
        fx.storage.ancestors.lock().unwrap().as_mut().unwrap()[0].1[1].1 = "Moved".into();
        dispatch_for_test(&fx.app, moved).await.unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .get(moved)
                .await
                .unwrap()
                .unwrap()
                .issue(),
            Some(vane_library::Issue::TargetChanged)
        );
        assert_eq!(
            submit(&fx, &token, "moved", "Movie").await,
            moved,
            "retry must not locate the replacement"
        );
        tree(&fx);
        let changed = submit(&fx, &token, "config", "Movie").await;
        sqlx::query("UPDATE sync_tasks SET fsync_files=NOT fsync_files WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        dispatch_for_test(&fx.app, changed).await.unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .get(changed)
                .await
                .unwrap()
                .unwrap()
                .issue(),
            Some(vane_library::Issue::BindingChanged)
        );
        let revoked = submit(&fx, &token, "revoked", "Movie").await;
        assert!(repo::revoke(&pool, client).await.unwrap());
        wait_state(&fx.app, revoked, State::Cancelled).await;
        assert_eq!(
            request(
                &fx.app,
                "GET",
                &format!("/api/v1/library/requests/{revoked}"),
                &token,
                None,
                None
            )
            .await
            .0,
            401
        );
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_restart_recovers_before_and_after_run_allocation() {
    for allocate in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, task, token, _) = setup(&pool).await;
            let id = submit(&fx, &token, "restart", "Movie").await;
            if allocate {
                let reserved = fx
                    .app
                    .engine
                    .reserve_fixed_path(
                        task,
                        vane_core::ids::SyncRunId::from_uuid(id),
                        "Movie",
                        &vane_core::ids::FileId::new("10").unwrap(),
                    )
                    .await
                    .unwrap();
                drop(reserved); // exact crash window: run exists, request association absent
            }
            let Fixture {
                app: old,
                storage,
                env,
                _dir: dir,
                ..
            } = fx;
            let open115 = old.open115.clone();
            old.shutdown(Duration::from_secs(1)).await;
            drop(old);
            let restarted = bootstrap_app_with_services(env, open115, storage, None, None).await;
            wait_state(&restarted, id, State::Succeeded).await;
            let row = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
            assert_eq!(row.target().directory_id, "10");
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_runs WHERE task_id=$1")
                .bind(task.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(count, 1);
            assert!(dir.path().join("library/Movie/Movie.strm").exists());
            restarted.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn library_running_cancellation_and_revocation_stop_the_owned_run() {
    for revoke in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, _, token, client) = setup(&pool).await;
            let id = submit(&fx, &token, "running", "Movie").await;
            *fx.storage
                .listing
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .delay
                .lock()
                .unwrap() = Duration::from_secs(1);
            dispatch_for_test(&fx.app, id).await.unwrap();
            assert!(fx.app.runs.active() > 0);
            sqlx::query(
                "UPDATE library_requests SET retry_after=now()-interval '1 second' WHERE id=$1",
            )
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
            assert!(repo::due(&pool, 16).await.unwrap().contains(&id));
            dispatch_for_test(&fx.app, id).await.unwrap();
            assert!(!repo::due(&pool, 16).await.unwrap().contains(&id));
            assert_eq!(
                PgStore(pool.clone())
                    .get(id)
                    .await
                    .unwrap()
                    .unwrap()
                    .issue(),
                None
            );
            if revoke {
                repo::revoke(&pool, client).await.unwrap();
            } else {
                let uri = format!("/api/v1/library/requests/{id}/cancel");
                assert_eq!(
                    request(&fx.app, "POST", &uri, &token, None, None).await.0,
                    202
                );
            }
            wait_state(&fx.app, id, State::Cancelled).await;
            assert_eq!(
                sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(id))
                    .await
                    .unwrap()
                    .unwrap()
                    .status()
                    .unwrap(),
                SyncRunStatus::Cancelled
            );
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn library_incomplete_or_foreign_files_never_claim_success_or_delete() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _, token, _) = setup(&pool).await;
        let foreign = std::path::PathBuf::from(fx.root()).join("library/Movie/Movie.strm");
        std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        std::fs::write(&foreign, "user-owned file").unwrap();
        let conflict = submit(&fx, &token, "foreign", "Movie").await;
        wait_state(&fx.app, conflict, State::NeedsReview).await;
        assert_eq!(std::fs::read_to_string(foreign).unwrap(), "user-owned file");
        assert_eq!(
            PgStore(pool.clone())
                .get(conflict)
                .await
                .unwrap()
                .unwrap()
                .issue(),
            Some(vane_library::Issue::Incomplete)
        );

        let mut policy = (*fx.app.engine.policy()).clone();
        policy.config.path_trigger_max_dirs = 1;
        fx.app.engine.set_policy(policy);
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .insert("20".into(), vec![directory("30", "Nested")]);
        let truncated = submit(&fx, &token, "bounded", "Other").await;
        wait_state(&fx.app, truncated, State::NeedsReview).await;
        let run = sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(truncated))
            .await
            .unwrap()
            .unwrap();
        let stats: vane_library_adapter::RunStats = serde_json::from_value(run.stats).unwrap();
        assert!(stats.truncated_dirs > 0);
        assert_eq!(
            (stats.missing_advanced, stats.deleted, stats.frozen),
            (0, 0, 0)
        );
        assert_eq!(repo::verify_restore(&pool).await.unwrap(), 2);
        sqlx::query("INSERT INTO library_requests(id,caller_id,task_id,idempotency_key,target) SELECT $1,caller_id,task_id,'invalid-nil-id',target FROM library_requests WHERE id=$2")
            .bind(Uuid::nil()).bind(truncated).execute(&pool).await.unwrap();
        assert!(repo::verify_restore(&pool).await.is_err(), "nil request identities must not be skipped by pagination");
        sqlx::query("DELETE FROM library_requests WHERE id=$1").bind(Uuid::nil()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE sync_runs SET scope_path='wrong-target' WHERE id=$1")
            .bind(truncated)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            repo::verify_restore(&pool).await.is_err(),
            "restore rejects a run for another target"
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_capacity_rejects_new_work_but_preserves_idempotent_results() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _, token, _) = setup(&pool).await;
        let id = submit(&fx, &token, "original", "Movie").await;
        sqlx::query(
            "INSERT INTO library_requests(id,caller_id,task_id,idempotency_key,target)
            SELECT gen_random_uuid(),q.caller_id,q.task_id,'capacity-'||n,q.target
            FROM library_requests q CROSS JOIN generate_series(1,999) AS n WHERE q.id=$1",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        let response = request(
            &fx.app,
            "POST",
            "/api/v1/library/requests",
            &token,
            Some("excess"),
            Some(serde_json::json!({"path":"Other"})),
        )
        .await;
        assert_eq!(response.0, 429, "{response:?}");
        assert_eq!(submit(&fx, &token, "original", "Movie").await, id);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM library_requests")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1000);
        let (binding, _) = repo::binding(
            &pool,
            PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .target()
                .binding
                .task_id,
            "a".repeat(64),
        )
        .await
        .unwrap();
        let mut target = PgStore(pool.clone())
            .get(id)
            .await
            .unwrap()
            .unwrap()
            .target()
            .clone();
        target.binding = binding;
        sqlx::query("UPDATE sync_tasks SET fsync_files=NOT fsync_files WHERE id=$1")
            .bind(target.binding.task_id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(
            PgStore(pool.clone())
                .accept(
                    PgStore(pool.clone())
                        .get(id)
                        .await
                        .unwrap()
                        .unwrap()
                        .caller_id()
                        .unwrap(),
                    "stale-binding",
                    &target
                )
                .await,
            Err(vane_library::Error::Changed)
        ));
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_observation_restores_full_last_page_without_publishing_coverage() {
    event_cases::with_event_database(|pool| async move {
        use vane_db::repos::library_observations as observations;
        let (fx, task, _, _) = setup(&pool).await;
        *fx.storage.probe_full_page.lock().unwrap() = true;
        let entries = (1000..1800)
            .map(|id| {
                sfile(
                    Box::leak(id.to_string().into_boxed_str()),
                    "ignored.txt",
                    1,
                    "ignored",
                )
            })
            .collect();
        fx.storage.dirs.lock().unwrap().insert("10".into(), entries);
        let id = reconcile(&fx, task, "10", "Movie").await;
        let request = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run) = fx
            .app
            .engine
            .try_reserve_library_request(&request)
            .await
            .unwrap()
        else {
            panic!("reservation");
        };
        assert_eq!(
            run.run().await.unwrap().report().status,
            SyncRunStatus::PausedCooldown
        );
        let saved = observations::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(
            (saved.pages, saved.next_offset, saved.total, saved.exhausted),
            (4, 800, Some(800), false)
        );
        assert!(!saved.progress().unwrap().complete());
        assert!(observations::complete(&pool, id).await.is_err());
        assert!(observations::verify_restore(&pool).await.unwrap() > 0);
        // A cursor marker cannot substitute for the persisted run scope.
        sqlx::query("UPDATE sync_runs SET scope_kind='subtree' WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            fx.app
                .engine
                .try_reserve_library_request(&request)
                .await
                .is_err()
        );
        assert!(observations::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE sync_runs SET scope_kind='directory' WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        fx.storage.listing_calls.lock().unwrap().clear();
        wait_state(&fx.app, id, State::Succeeded).await;
        let saved = observations::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(
            (
                saved.pages,
                saved.next_offset,
                saved.exhausted,
                saved.state.as_str()
            ),
            (5, 800, true, "complete")
        );
        assert!(
            fx.storage
                .listing_calls
                .lock()
                .unwrap()
                .iter()
                .any(|(dir, offset, _)| dir == "10" && *offset == 800)
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_current_presence_resets_grace_with_version_guard_and_keeps_protection() {
    event_cases::with_event_database(|pool| async move {
        use vane_db::repos::{library_observations as observations, media_files};
        let (fx, task, token, _) = setup(&pool).await;
        let initial = submit(&fx, &token, "initial", "Movie").await;
        wait_state(&fx.app, initial, State::Succeeded).await;
        fx.storage.dirs.lock().unwrap().insert("10".into(), vec![]);
        fx.storage
            .presence_results
            .lock()
            .unwrap()
            .push_back(vane_drivers::ObjectPresence::Missing);
        let missing = reconcile(&fx, task, "10", "Movie").await;
        wait_state(&fx.app, missing, State::Succeeded).await;
        let row = media_files::get_by_file_id(&pool, task, "101")
            .await
            .unwrap()
            .unwrap();
        let protected_version =
            media_files::set_delete_protected(&pool, row.id(), row.row_version(), true)
                .await
                .unwrap()
                .unwrap();
        let seq = sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(missing))
            .await
            .unwrap()
            .unwrap()
            .seq();
        let protected = media_files::get(&pool, row.id()).await.unwrap().unwrap();
        assert_eq!(protected.row_version(), protected_version);
        assert!(protected.delete_protected());
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM library_missing WHERE media_file_id=$1"
            )
            .bind(row.id().as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap(),
            1
        );
        // A stale registration version still invalidates derived Missing
        // grace; it must preserve the concurrently protected registration.
        observations::record_presence(&pool, row.id(), row.row_version(), seq)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM library_missing WHERE media_file_id=$1"
            )
            .bind(row.id().as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap(),
            0
        );
        let stale = media_files::get(&pool, row.id()).await.unwrap().unwrap();
        assert_eq!(stale.row_version(), protected.row_version());
        assert_eq!(stale.last_seen_run_seq(), protected.last_seen_run_seq());
        assert_eq!(stale.last_seen_at(), protected.last_seen_at());

        assert!(stale.delete_protected());
        observations::record_presence(&pool, row.id(), protected_version, seq)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM library_missing WHERE media_file_id=$1"
            )
            .bind(row.id().as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap(),
            0
        );
        let current = media_files::get(&pool, row.id()).await.unwrap().unwrap();
        assert_eq!(current.row_version(), protected_version + 1);
        assert_eq!(current.last_seen_run_seq(), seq);

        assert!(current.delete_protected());
        println!(
            "current presence: stale version clears grace and preserves registration protection"
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

async fn manual(
    fx: &Fixture,
    task: TaskId,
    key: &str,
    directory: Option<&str>,
    force: bool,
) -> Uuid {
    let mut body = serde_json::json!({"mode":if directory.is_some(){"FULL"}else{"INCREMENTAL"},"force":force,"idempotency_key":key});
    if let Some(directory) = directory {
        body["directory"] = directory.into();
    }
    let (status, value) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/sync-tasks/{task}/run"),
        Some(TOKEN),
        Some(body),
    )
    .await;
    assert_eq!(status, 202, "{value}");
    assert_eq!(value["source"], "manual");
    assert_eq!(value["actions"], "upsert");
    value["request_id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
#[ignore]
async fn manual_requests_replay_options_wait_when_disabled_and_cancel_before_allocation() {
    event_cases::with_event_database(|pool| async move {
        let (fx,task,token,_) = setup(&pool).await;
        sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        let (id, duplicate) = tokio::join!(
            manual(&fx, task,"disabled",Some("/"),false),
            manual(&fx, task,"disabled",Some("/"),false)
        );
        assert_eq!(duplicate,id);
        dispatch_for_test(&fx.app,id).await.unwrap();
        let request = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        assert_eq!(request.state(),State::Waiting);
        assert_eq!(request.issue(),Some(vane_library::Issue::Disabled));
        let uri = format!("/api/v1/sync-tasks/{task}/library-requests/{id}");
        let (code,view) = admin_call(fx.app.clone(),"GET",&uri,Some(TOKEN),None).await;
        assert_eq!(code,200); assert!(view["run"].is_null());
        for body in [serde_json::json!({"mode":"FULL","directory":"/","force":true,"idempotency_key":"disabled"}),serde_json::json!({"mode":"INCREMENTAL","idempotency_key":"disabled"}),serde_json::json!({"mode":"FULL","directory":"Movie","idempotency_key":"disabled"})] {
            assert_eq!(admin_call(fx.app.clone(),"POST",&format!("/api/v1/sync-tasks/{task}/run"),Some(TOKEN),Some(body)).await.0,409);
        }
        assert_eq!(admin_call(fx.app.clone(),"GET",&uri,Some(&token),None).await.0,401);
        assert_eq!(admin_call(fx.app.clone(),"POST",&format!("/api/v1/sync-tasks/{task}/run"),Some(&token),Some(serde_json::json!({"directory":"/"}))).await.0,401);
        assert_eq!(admin_call(fx.app.clone(),"POST",&format!("{uri}/cancel"),Some(TOKEN),None).await.0,202);
        wait_state(&fx.app,id,State::Cancelled).await;
        assert!(sync_runs::get(&pool,vane_core::ids::SyncRunId::from_uuid(id)).await.unwrap().is_none());
        let forced = manual(&fx,task,"forced",Some("/"),true).await;
        wait_state(&fx.app,forced,State::Succeeded).await;
        assert!(!sync_tasks::get(&pool,task).await.unwrap().unwrap().enabled());
        sqlx::query("UPDATE sync_tasks SET fsync_files=NOT fsync_files WHERE id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        // Replay ignores current binding and never locates a new target.
        assert_eq!(manual(&fx,task,"forced",Some("/"),true).await,forced);
        let (_, page) = admin_call(fx.app.clone(),"GET",&format!("/api/v1/sync-tasks/{task}/library-requests?newest_first=true"),Some(TOKEN),None).await;
        assert_eq!(page["items"][0]["request_id"],forced.to_string());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn manual_path_admission_observes_a_wide_parent_with_default_quotas() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let mut entries = vec![directory("10", "Movie")];
        entries.extend((0..9999).map(|i| {
            directory(
                Box::leak((1000 + i).to_string().into_boxed_str()),
                &format!("Other-{i:05}"),
            )
        }));
        set_listing(&fx.storage, entries);
        let id = manual(&fx, task, "wide-parent", Some("Movie"), false).await;
        let request = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        assert_eq!(request.target().directory_id, "10");
        assert_eq!(request.target().relative_path, "Movie");
        let calls: Vec<_> = fx
            .storage
            .listing_calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(directory, _, _)| directory == "0")
            .map(|(_, offset, limit)| (*offset, *limit))
            .collect();
        assert_eq!(calls, (0..10).map(|i| (i * 1000, 1000)).collect::<Vec<_>>());
        assert_eq!(request.state(), State::Waiting);
        assert!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .is_empty()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn manual_requests_never_consume_another_paused_run() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let old = sync_runs::start_with_checkpoint(
            &pool,
            task,
            SyncRunMode::Incremental,
            0,
            0,
            Some(&serde_json::json!({"next_offset":0})),
        )
        .await
        .unwrap();
        sync_runs::set_status(&pool, old.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        let id = manual(&fx, task, "blocked", None, false).await;
        dispatch_for_test(&fx.app, id).await.unwrap();
        let saved = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        assert_eq!(saved.state(), State::Waiting);
        assert_eq!(saved.issue(), Some(vane_library::Issue::Busy));
        assert!(
            sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(id))
                .await
                .unwrap()
                .is_none()
        );
        repo::cancel(&pool, id).await.unwrap();
        wait_state(&fx.app, id, State::Cancelled).await;
        assert_eq!(
            sync_runs::get(&pool, old.id).await.unwrap().unwrap().status,
            "PAUSED_COOLDOWN"
        );
        assert_eq!(
            sync_tasks::get_row(&pool, task)
                .await
                .unwrap()
                .unwrap()
                .last_run_seq,
            1
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn manual_capacity_and_binding_guards_preserve_existing_requests() {
    event_cases::with_event_database(|pool| async move {
        use vane_library::{ManualOptions, ManualMode, ManualStore};
        let (fx, task, _, _) = setup(&pool).await;
        let id = manual(&fx, task, "original", Some("/"), false).await;
        let store = PgStore(pool.clone());
        let original = store.get(id).await.unwrap().unwrap();
        let options = ManualOptions { mode: ManualMode::Full, force: false };
        sqlx::query("INSERT INTO library_requests(id,task_id,idempotency_key,target,source,manual_options) SELECT gen_random_uuid(),task_id,'capacity-'||n,target,source,manual_options FROM library_requests CROSS JOIN generate_series(1,999) n WHERE id=$1")
            .bind(id).execute(&pool).await.unwrap();
        assert_eq!(store.accept_manual("excess", original.target(), options).await.unwrap_err(), vane_library::Error::Capacity);
        assert_eq!(store.accept_manual("original", original.target(), options).await.unwrap().id(), id);
        assert_eq!(admin_call(fx.app.clone(), "POST", &format!("/api/v1/sync-tasks/{task}/run"), Some(TOKEN), Some(serde_json::json!({"directory":"/","force":true,"idempotency_key":"forced-excess"}))).await.0, 429);
        repo::cancel(&pool, id).await.unwrap();
        wait_state(&fx.app, id, State::Cancelled).await;
        assert!(store.accept_manual("released", original.target(), options).await.is_ok());
        sqlx::query("UPDATE sync_tasks SET fsync_files=NOT fsync_files WHERE id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert_eq!(store.accept_manual("stale", original.target(), options).await.unwrap_err(), vane_library::Error::Changed);
        assert_eq!(store.accept_manual("original", original.target(), options).await.unwrap().id(), id);
        // Restore rejects options that bypassed the domain constructor.
        sqlx::query("UPDATE library_requests SET manual_options='{}' WHERE id=$1")
            .bind(id).execute(&pool).await.unwrap();
        assert!(repo::verify_restore(&pool).await.is_err());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn manual_recursive_scan_is_upsert_only_and_target_changes_require_review() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let first = manual(&fx, task, "initial", Some("/"), false).await;
        wait_state(&fx.app, first, State::Succeeded).await;
        fx.storage.dirs.lock().unwrap().insert("10".into(), vec![]);
        for key in ["absent-1", "absent-2", "absent-3"] {
            let id = manual(&fx, task, key, Some("/"), false).await;
            wait_state(&fx.app, id, State::Succeeded).await;
        }
        let file = vane_db::repos::media_files::get_by_file_id(&pool, task, "101")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(file.status(), vane_library::enums::FileStatus::Active);

        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        let moved = manual(&fx, task, "moved", Some("Movie"), false).await;
        fx.storage.ancestors.lock().unwrap().as_mut().unwrap()[0].1[1].1 = "Moved".into();
        wait_state(&fx.app, moved, State::NeedsReview).await;
        assert_eq!(
            PgStore(pool.clone())
                .get(moved)
                .await
                .unwrap()
                .unwrap()
                .issue(),
            Some(vane_library::Issue::TargetChanged)
        );
        assert_eq!(
            manual(&fx, task, "moved", Some("Movie"), false).await,
            moved
        );
        assert!(repo::verify_restore(&pool).await.unwrap() > 0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn manual_restart_preserves_root_mode_and_allocated_identity() {
    for directory in [Some("/"), None] {
        for allocate in [false, true] {
            event_cases::with_event_database(move |pool| async move {
                let (fx, task, _, _) = setup(&pool).await;
                let id = manual(&fx, task, "restart", directory, false).await;
                if allocate {
                    let request = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
                    drop(
                        fx.app
                            .engine
                            .try_reserve_library_request(&request)
                            .await
                            .unwrap(),
                    );
                    assert_eq!(
                        sqlx::query_scalar::<_, Option<Uuid>>(
                            "SELECT run_id FROM library_requests WHERE id=$1"
                        )
                        .bind(id)
                        .fetch_one(&pool)
                        .await
                        .unwrap(),
                        None
                    );
                    assert!(repo::verify_restore(&pool).await.unwrap() > 0);
                }
                let Fixture {
                    app: old,
                    storage,
                    env,
                    _dir: dir,
                    ..
                } = fx;
                let open115 = old.open115.clone();
                old.shutdown(Duration::from_secs(1)).await;
                drop(old);
                let restarted =
                    bootstrap_app_with_services(env, open115, storage, None, None).await;
                wait_state(&restarted, id, State::Succeeded).await;
                let rows = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].id, id);
                assert_eq!(
                    rows[0].mode,
                    if directory.is_some() {
                        "FULL"
                    } else {
                        "INCREMENTAL"
                    }
                );
                assert_eq!(rows[0].requested_target_id.as_deref(), Some("0"));
                assert_eq!(rows[0].scope_path.as_deref(), Some(""));
                assert_eq!(
                    PgStore(pool.clone())
                        .get(id)
                        .await
                        .unwrap()
                        .unwrap()
                        .target()
                        .relative_path,
                    ""
                );
                assert!(repo::verify_restore(&pool).await.unwrap() > 0);
                restarted.shutdown(Duration::from_secs(1)).await;
                drop(dir);
            })
            .await;
        }
    }
}

#[tokio::test]
#[ignore]
async fn manual_running_cancellation_through_either_api_stops_the_original_request() {
    for legacy in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, task, _, _) = setup(&pool).await;
            let id = manual(&fx, task, "cancel-running", Some("/"), false).await;
            set_listing_delay(&fx.storage, Duration::from_millis(500));
            dispatch_for_test(&fx.app, id).await.unwrap();
            assert!(fx.app.runs.active() > 0);
            let uri = if legacy {
                format!("/api/v1/sync-runs/{id}/cancel")
            } else {
                format!("/api/v1/sync-tasks/{task}/library-requests/{id}/cancel")
            };
            assert_eq!(
                admin_call(fx.app.clone(), "POST", &uri, Some(TOKEN), None)
                    .await
                    .0,
                202
            );
            wait_state(&fx.app, id, State::Cancelled).await;
            assert_eq!(
                sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(id))
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                "CANCELLED"
            );
            assert_eq!(
                manual(&fx, task, "cancel-running", Some("/"), false).await,
                id
            );
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn library_reservation_release_precedes_cancellation_and_capacity_reuse() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        let (status, body) = request(
            &fx.app,
            "POST",
            "/api/v1/library/requests",
            &token,
            Some("release-before-cancel"),
            Some(serde_json::json!({"path":"Movie"})),
        )
        .await;
        assert_eq!(status, 202, "{body}");
        let id: Uuid = body["request_id"].as_str().unwrap().parse().unwrap();
        let q = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run) =
            fx.app.engine.try_reserve_library_request(&q).await.unwrap()
        else {
            panic!("reservation");
        };
        assert_eq!(fx.app.engine.capacity.snapshot().running, 1);
        repo::cancel(&pool, id).await.unwrap();
        dispatch_for_test(&fx.app, id).await.unwrap();
        assert_ne!(
            PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Cancelled
        );
        run.release().await.unwrap();
        assert_eq!(fx.app.engine.capacity.snapshot().running, 0);
        // No retry sleep: release() confirms the PostgreSQL unlock before returning.
        dispatch_for_test(&fx.app, id).await.unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Cancelled
        );
        assert_eq!(
            sync_runs::get(&pool, SyncRunId::from_uuid(id))
                .await
                .unwrap()
                .unwrap()
                .status,
            "CANCELLED"
        );
        let lock = fx
            .app
            .locks
            .try_acquire(vane_db::lock::LockDomain::SyncTask, task.as_uuid())
            .await
            .unwrap()
            .unwrap();
        lock.unlock().await.unwrap();
        assert!(!std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn library_corrupt_fixed_checkpoint_requires_review_without_a_replacement_run() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        let (status, body) = request(&fx.app, "POST", "/api/v1/library/requests", &token, Some("checkpoint-review"), Some(serde_json::json!({"path":"Movie"}))).await;
        assert_eq!(status, 202, "{body}");
        let id: Uuid = body["request_id"].as_str().unwrap().parse().unwrap();
        let q = PgStore(pool.clone()).get(id).await.unwrap().unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run) = fx.app.engine.try_reserve_library_request(&q).await.unwrap() else { panic!("reservation"); };
        run.release().await.unwrap();
        sqlx::query("UPDATE sync_runs SET bfs_checkpoint=jsonb_set(bfs_checkpoint,'{target}','\"Other\"') WHERE id=$1").bind(id).execute(&pool).await.unwrap();
        assert!(fx.app.engine.try_reserve_library_request(&q).await.is_err());
        dispatch_for_test(&fx.app, id).await.unwrap();
        assert_eq!(PgStore(pool.clone()).get(id).await.unwrap().unwrap().state(), State::NeedsReview);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM sync_runs WHERE task_id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap(), 1);
        assert!(!std::path::Path::new(&format!("{}/library/Movie/Movie.strm",fx.root())).exists());
        repo::cancel(&pool,id).await.unwrap();
        dispatch_for_test(&fx.app,id).await.unwrap();
        assert_eq!(PgStore(pool.clone()).get(id).await.unwrap().unwrap().state(), State::Cancelled);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn independent_strm_outputs_share_listing_and_isolate_failed_root() {
    event_cases::with_event_database(|pool| async move {
        let (fx, source, token, _) = setup(&pool).await;
        let account = sync_tasks::get(&pool, source)
            .await
            .unwrap()
            .unwrap()
            .account_id();
        let options = serde_json::json!({"source_task_id":source.as_uuid()});
        let (child, _) = create_task_with_options(
            &fx.app,
            account,
            format!("{}/private", fx.root()),
            options.clone(),
        )
        .await;
        let summaries = vane_db::repos::console::task_summaries(&pool, None)
            .await
            .unwrap();
        for id in [source, child] {
            assert_eq!(summaries[&id.as_uuid()]["multi_output"], true);
        }
        let (failed, _) =
            create_task_with_options(&fx.app, account, format!("{}/offline", fx.root()), options)
                .await;
        std::fs::remove_dir(format!("{}/offline", fx.root())).unwrap();
        let dir = format!("{}/private/Movie", fx.root());
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["Movie.nfo", "poster.jpg", "Movie.srt"] {
            std::fs::write(format!("{dir}/{file}"), b"foreign").unwrap();
        }
        let id = submit(&fx, &token, "shared-list", "Movie").await;
        fx.storage.listing_calls.lock().unwrap().clear();
        wait_state(&fx.app, id, State::Succeeded).await;
        let calls = fx.storage.listing_calls.lock().unwrap().clone();
        assert_eq!(
            calls.iter().filter(|(dir, _, _)| dir == "10").count(),
            1,
            "{calls:?}"
        );
        let main =
            std::fs::read_to_string(format!("{}/library/Movie/Movie.strm", fx.root())).unwrap();
        let private = std::fs::read_to_string(format!("{dir}/Movie.strm")).unwrap();
        assert_eq!(main, private);
        assert!(main.ends_with("/p/115/12345/pcr1.mkv"));
        for file in ["Movie.nfo", "poster.jpg", "Movie.srt"] {
            assert_eq!(std::fs::read(format!("{dir}/{file}")).unwrap(), b"foreign");
        }
        let (file, key): (Uuid, String) = sqlx::query_as(
            "SELECT id,play_key FROM media_files WHERE task_id=$1 AND status='ACTIVE'",
        )
        .bind(child.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(private.contains(&key));
        let key = vane_core::ids::PlayKey::new(&key).unwrap();
        assert_eq!(key.as_str(), "pcr1");
        let identity = vane_db::repos::account_auth::required_identity(&pool, account)
            .await
            .unwrap();
        let hits = vane_db::repos::media_files::resolve_candidates(
            &pool,
            vane_core::enums::DriverKind::Open115,
            &identity,
            &key,
            None,
        )
        .await
        .unwrap();
        assert_eq!(hits.len(), 2);
        assert!(
            hits.iter()
                .any(|hit| hit.id == file && hit.task_id == child.as_uuid())
        );
        assert!(hits.iter().any(|hit| hit.task_id == source.as_uuid()));
        let status: String = sqlx::query_scalar(
            "SELECT status FROM sync_runs WHERE source_run_id=$1 AND task_id=$2",
        )
        .bind(id)
        .bind(failed.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(status, "ABORTED_ERROR");
        assert_eq!(repo::verify_restore(&pool).await.unwrap(), 1);
        std::fs::rename(
            format!("{}/library", fx.root()),
            format!("{}/disconnected", fx.root()),
        )
        .unwrap();
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .get_mut("10")
            .unwrap()
            .push(sfile("102", "Second.mkv", 700 * 1024 * 1024, "pcr2"));
        let second = submit(&fx, &token, "offline-primary", "Movie").await;
        assert!(
            until(
                || async {
                    dispatch_for_test(&fx.app, second).await.unwrap();
                    std::path::Path::new(&format!("{dir}/Second.strm")).exists()
                },
                Duration::from_secs(15)
            )
            .await
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn compat_webhook_does_not_swallow_consecutive_episodes_and_enforces_body_limit() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _task, token, _client) = setup(&pool).await;
        let uri = "/api/v1/library/webhook";

        // Unauthenticated oversized payload fails auth before body parsing.
        let oversized = serde_json::json!({
            "path": "Movie",
            "pad": "x".repeat(260 * 1024)
        });
        assert_eq!(
            request(
                &fx.app,
                "POST",
                uri,
                "invalid-token",
                None,
                Some(oversized.clone())
            )
            .await
            .0,
            401
        );
        // Authenticated oversized payload hits the explicit 256 KiB body limit.
        let (status, err) = request(&fx.app, "POST", uri, &token, None, Some(oversized)).await;
        assert_eq!(status, 413, "{err}");
        assert_eq!(err["error"]["code"], "payload_too_large");

        // 1) MoviePilot-style payload with target_diritem + target_item (no event_id):
        let ep1_body = serde_json::json!({
            "type": "transfer.complete",
            "data": {
                "transferinfo": {
                    "target_diritem": {"path": "/Movie"},
                    "target_item": {"path": "/Movie/S01E01.mkv"}
                }
            }
        });
        let (status, ep1) =
            request(&fx.app, "POST", uri, &token, None, Some(ep1_body.clone())).await;
        assert_eq!(status, 202, "{ep1}");
        let ep1_id: Uuid = ep1["request_id"].as_str().unwrap().parse().unwrap();
        wait_state(&fx.app, ep1_id, State::Succeeded).await;

        // Retrying the exact same file within the 5-minute window deduplicates.
        let (status, ep1_retry) = request(&fx.app, "POST", uri, &token, None, Some(ep1_body)).await;
        assert_eq!(status, 202, "{ep1_retry}");
        assert_eq!(ep1_retry["request_id"], ep1_id.to_string());

        // Episode 2 arrives in the SAME directory after Episode 1 finished: must NOT be swallowed.
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .get_mut("10")
            .unwrap()
            .push(sfile("102", "S01E02.mkv", 700 * 1024 * 1024, "pcr2"));
        let ep2_body = serde_json::json!({
            "type": "transfer.complete",
            "data": {
                "transferinfo": {
                    "target_diritem": {"path": "/Movie"},
                    "target_item": {"path": "/Movie/S01E02.mkv"}
                }
            }
        });
        let (status, ep2) = request(&fx.app, "POST", uri, &token, None, Some(ep2_body)).await;
        assert_eq!(status, 202, "{ep2}");
        let ep2_id: Uuid = ep2["request_id"].as_str().unwrap().parse().unwrap();
        assert_ne!(ep2_id, ep1_id);

        // Episode 3 arrives while Episode 2 is still waiting (unstarted): coalesces into Episode 2.
        let ep3_body = serde_json::json!({
            "type": "transfer.complete",
            "data": {
                "transferinfo": {
                    "target_diritem": {"path": "/Movie"},
                    "target_item": {"path": "/Movie/S01E03.mkv"}
                }
            }
        });
        let (status, ep3) = request(&fx.app, "POST", uri, &token, None, Some(ep3_body)).await;
        assert_eq!(status, 202, "{ep3}");
        assert_eq!(ep3["request_id"], ep2_id.to_string());
        wait_state(&fx.app, ep2_id, State::Succeeded).await;

        // 2) Directory-only payloads (no event_id, no file_path):
        // Waiting callbacks coalesce, but once settled a subsequent callback creates a new scan.
        let dir_only = serde_json::json!({"path": "Movie"});
        let (status, dir1) =
            request(&fx.app, "POST", uri, &token, None, Some(dir_only.clone())).await;
        assert_eq!(status, 202, "{dir1}");
        let dir1_id: Uuid = dir1["request_id"].as_str().unwrap().parse().unwrap();
        assert_ne!(dir1_id, ep2_id);

        let (status, dir1_burst) =
            request(&fx.app, "POST", uri, &token, None, Some(dir_only.clone())).await;
        assert_eq!(status, 202, "{dir1_burst}");
        assert_eq!(dir1_burst["request_id"], dir1_id.to_string());
        wait_state(&fx.app, dir1_id, State::Succeeded).await;

        let (status, dir2) = request(&fx.app, "POST", uri, &token, None, Some(dir_only)).await;
        assert_eq!(status, 202, "{dir2}");
        let dir2_id: Uuid = dir2["request_id"].as_str().unwrap().parse().unwrap();
        assert_ne!(dir2_id, dir1_id);
        wait_state(&fx.app, dir2_id, State::Succeeded).await;

        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn busy_independent_output_records_catchup_and_scheduler_closes_the_gap() {
    event_cases::with_event_database(|pool| async move {
        let (fx, source, token, _) = setup(&pool).await;
        let account = sync_tasks::get(&pool, source)
            .await
            .unwrap()
            .unwrap()
            .account_id();
        let child_root = format!("{}/busy-output", fx.root());
        std::fs::create_dir(&child_root).unwrap();
        let (child, _) = create_task_with_options(
            &fx.app,
            account,
            child_root.clone(),
            serde_json::json!({"source_task_id": source.as_uuid()}),
        )
        .await;

        // Hold the child output's task lock while the source task runs.
        let busy_guard = fx
            .app
            .locks
            .try_acquire(vane_db::LockDomain::SyncTask, child.as_uuid())
            .await
            .unwrap()
            .expect("child lock should be free");

        let id = submit(&fx, &token, "busy-fanout", "Movie").await;
        wait_state(&fx.app, id, State::Succeeded).await;

        // Source completed, child was skipped while busy and recorded catchup intent.
        assert!(
            sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap()
        );
        assert!(!std::path::Path::new(&format!("{child_root}/Movie/Movie.strm")).exists());

        // Once the child's task lock is free, the next scheduler tick admits a durable
        // single-directory Upsert library request and clears `needs_output_catchup`.
        busy_guard.unlock().await.unwrap();
        let scheduler = vane_server::Scheduler::new(fx.app.clone(), Default::default());
        scheduler.tick().await;
        assert!(
            !sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap()
        );
        let queued = repo::page(&pool, child.as_uuid(), None).await.unwrap();
        assert_eq!(queued.len(), 1);
        let catchup = &queued[0];
        assert_eq!(catchup.origin(), vane_library::Origin::Scheduled);
        assert_eq!(catchup.scope(), vane_library::Scope::Directory);
        assert_eq!(catchup.actions(), vane_library::Actions::Upsert);
        assert_eq!(catchup.target().relative_path, "Movie");
        assert!(catchup.key().starts_with("output-catchup:"));

        // A legacy gap without a proven scope cannot trigger another request.
        sqlx::query("UPDATE sync_tasks SET needs_output_catchup=true,catchup_at=now() WHERE id=$1")
            .bind(child.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        scheduler.tick().await;
        assert_eq!(
            repo::page(&pool, child.as_uuid(), None)
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(
            sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap()
        );
        // The standard library worker executes the durable request and writes the STRM
        // without advancing the child output's incremental watermark.
        wait_state(&fx.app, catchup.id(), State::Succeeded).await;
        scheduler.tick().await;
        assert_eq!(
            repo::page(&pool, child.as_uuid(), None)
                .await
                .unwrap()
                .len(),
            1
        );
        let full = manual(&fx, child, "manual-gap-check", Some("/"), false).await;
        wait_state(&fx.app, full, State::Succeeded).await;
        assert!(
            !sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap()
        );
        assert!(std::path::Path::new(&format!("{child_root}/Movie/Movie.strm")).exists());
        assert!(
            sync_tasks::get_row(&pool, child)
                .await
                .unwrap()
                .unwrap()
                .incremental_watermark
                .is_none()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn subsequent_incremental_fanout_does_not_clear_pending_output_catchup() {
    event_cases::with_event_database(|pool| async move {
        let (fx, source, token, _) = setup(&pool).await;
        fx.storage.dirs.lock().unwrap().insert(
            "20".into(),
            vec![sfile("201", "Other.mkv", 800 * 1024 * 1024, "pcr2")],
        );
        let account = sync_tasks::get(&pool, source)
            .await
            .unwrap()
            .unwrap()
            .account_id();
        let child_root = format!("{}/two-step-output", fx.root());
        std::fs::create_dir(&child_root).unwrap();
        let (child, _) = create_task_with_options(
            &fx.app,
            account,
            child_root.clone(),
            serde_json::json!({"source_task_id": source.as_uuid()}),
        )
        .await;

        // First fan-out discovers Movie A while output B is busy -> marks catchup.
        let busy_guard = fx
            .app
            .locks
            .try_acquire(vane_db::LockDomain::SyncTask, child.as_uuid())
            .await
            .unwrap()
            .expect("child lock should be free");
        let first = submit(&fx, &token, "fanout-movie-a", "Movie").await;
        wait_state(&fx.app, first, State::Succeeded).await;
        assert!(
            sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap()
        );
        assert!(!std::path::Path::new(&format!("{child_root}/Movie/Movie.strm")).exists());

        // Release B's lock, then run a second incremental fan-out discovering Movie C
        // before the scheduler has admitted catchup. B writes Movie C, yet MUST keep
        // `needs_output_catchup = true` because Movie A is still missing.
        busy_guard.unlock().await.unwrap();
        let second = submit(&fx, &token, "fanout-movie-c", "Other").await;
        wait_state(&fx.app, second, State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{child_root}/Other/Other.strm")).exists());
        assert!(!std::path::Path::new(&format!("{child_root}/Movie/Movie.strm")).exists());
        assert!(
            sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap(),
            "a later incremental fan-out must not clear pending output catchup"
        );

        // Scheduler durable catchup request takes ownership of the flag and fills Movie A.
        let scheduler = vane_server::Scheduler::new(fx.app.clone(), Default::default());
        scheduler.tick().await;
        assert!(
            !sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap()
        );
        let queued = repo::page(&pool, child.as_uuid(), None).await.unwrap();
        assert_eq!(queued.len(), 1);
        wait_state(&fx.app, queued[0].id(), State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{child_root}/Movie/Movie.strm")).exists());
        assert!(std::path::Path::new(&format!("{child_root}/Other/Other.strm")).exists());

        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn offline_mount_queues_output_catchup_while_file_conflict_remains_manual() {
    event_cases::with_event_database(|pool| async move {
        let (fx, source, token, _) = setup(&pool).await;
        fx.storage.dirs.lock().unwrap().insert(
            "20".into(),
            vec![sfile("201", "Other.mkv", 800 * 1024 * 1024, "pcr2")],
        );
        let account = sync_tasks::get(&pool, source)
            .await
            .unwrap()
            .unwrap()
            .account_id();
        let child_root = format!("{}/mount-output", fx.root());
        let offline_staging = format!("{}/mount-output-offline", fx.root());
        std::fs::create_dir(&child_root).unwrap();
        let (child, _) = create_task_with_options(
            &fx.app,
            account,
            child_root.clone(),
            serde_json::json!({"source_task_id": source.as_uuid()}),
        )
        .await;

        // Simulate temporarily unavailable output mount by moving the root aside.
        std::fs::rename(&child_root, &offline_staging).unwrap();
        let offline_run = submit(&fx, &token, "fanout-offline", "Movie").await;
        wait_state(&fx.app, offline_run, State::Succeeded).await;
        assert!(
            sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap(),
            "offline output mount must queue automatic catchup"
        );

        // Scheduler tick while mount is still offline defers admission without failing terminally.
        let scheduler = vane_server::Scheduler::new(fx.app.clone(), Default::default());
        scheduler.tick().await;
        assert!(
            sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap()
        );
        assert!(
            repo::page(&pool, child.as_uuid(), None)
                .await
                .unwrap()
                .is_empty()
        );

        // Restoring the original mount (same dev+ino) lets the next tick admit catchup and heal.
        std::fs::rename(&offline_staging, &child_root).unwrap();
        fx.storage.listing_calls.lock().unwrap().clear();
        scheduler.tick().await;
        assert!(
            !sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap()
        );
        let queued = repo::page(&pool, child.as_uuid(), None).await.unwrap();
        assert_eq!(queued.len(), 1);
        wait_state(&fx.app, queued[0].id(), State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{child_root}/Movie/Movie.strm")).exists());

        // 1) Externally modified managed file (per-file ownership conflict) stays manual.
        let modified = format!("{child_root}/Other/Other.strm");
        assert!(
            !std::path::Path::new(&modified).exists(),
            "catchup must not visit unrelated siblings"
        );
        assert!(
            !fx.storage
                .listing_calls
                .lock()
                .unwrap()
                .iter()
                .any(|(id, _, _)| id == "20")
        );
        let other = submit(&fx, &token, "seed-other-for-conflict", "Other").await;
        wait_state(&fx.app, other, State::Succeeded).await;
        assert!(std::path::Path::new(&modified).is_file());
        std::fs::write(&modified, b"manual modified strm\n").unwrap();
        let conflict_run = submit(&fx, &token, "fanout-modified-conflict", "Other").await;
        wait_state(&fx.app, conflict_run, State::Succeeded).await;
        assert_eq!(
            std::fs::read(&modified).unwrap(),
            b"manual modified strm\n",
            "externally modified file must stay untouched"
        );
        assert!(
            !sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap(),
            "per-file ownership conflicts must remain manual rather than queueing catchup"
        );

        // 2) Brand-new remote file blocked by an unmanaged foreign file (CONFLICT_CREATE)
        //    also stays manual and does NOT queue automatic catchup.
        fx.storage.dirs.lock().unwrap().insert(
            "20".into(),
            vec![
                sfile("201", "Other.mkv", 800 * 1024 * 1024, "pcr2"),
                sfile("202", "Fresh.mkv", 800 * 1024 * 1024, "pcr3"),
            ],
        );
        let foreign = format!("{child_root}/Other/Fresh.strm");
        std::fs::write(&foreign, b"manual foreign strm\n").unwrap();
        let create_conflict = submit(&fx, &token, "fanout-create-conflict", "Other").await;
        wait_state(&fx.app, create_conflict, State::Succeeded).await;
        assert_eq!(
            std::fs::read(&foreign).unwrap(),
            b"manual foreign strm\n",
            "foreign file must stay untouched"
        );
        assert!(
            !sync_tasks::needs_output_catchup(&pool, child)
                .await
                .unwrap(),
            "create conflicts must remain manual rather than queueing automatic catchup"
        );

        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn full_scan_adopts_unchanged_strm_after_task_recreation() {
    event_cases::with_event_database(|pool| async move {
        let (fx, source, token, _) = setup(&pool).await;
        let account = sync_tasks::get(&pool,source).await.unwrap().unwrap().account_id();
        let id = submit(&fx,&token,"original","Movie").await;
        wait_state(&fx.app,id,State::Succeeded).await;
        let root = format!("{}/library",fx.root());
        let file = format!("{root}/Movie/Movie.strm");
        let bytes = std::fs::read(&file).unwrap();
        let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
        let deleted = admin_call(fx.app.clone(),"DELETE",&format!("/api/v1/sync-tasks/{source}"),Some(TOKEN),None).await;
        assert_eq!(deleted.0,204,"{deleted:?}");
        let (next, _) = create_task(&fx.app,account,root,None).await;
        assert_ne!(next,source);
        let run = manual(&fx,next,"rebuild",Some("/"),false).await;
        wait_state(&fx.app,run,State::Succeeded).await;
        assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM media_files WHERE task_id=$1 AND play_key='pcr1' AND status='ACTIVE')").bind(next.as_uuid()).fetch_one(&pool).await.unwrap());
        assert_eq!(std::fs::read(&file).unwrap(),bytes);
        assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(),modified);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
