//! Dispatcher integration: real PG18 and the same loopback KEEP provider.
use super::*;
use vane_core::ids::SyncRunId;
use vane_library::entity::SyncTask;
use vane_organizer::enums::OrganizerSyncStatus as HandoffStatus;
use vane_server::organizer_sync::{
    dispatch_for_test, resume_periodic_for_test, suspend_periodic_for_test,
};

#[path = "organizer_disposition.rs"]
mod disposition_cases;

#[path = "organizer_handoff_refresh.rs"]
mod refresh_handoff;

async fn archive_task(fx: &Fixture, account: AccountId) -> SyncTask {
    let root = format!("{}/archive-sync", fx.root());
    std::fs::create_dir_all(&root).unwrap();
    let task = SyncTask::create(
        "archive",
        account,
        FileId::new("20").unwrap(),
        "/Archive",
        &root,
        &[],
        240,
    )
    .unwrap();
    crate::common::insert_registered(&fx.app.pool, &task, None).await;
    task
}

fn archive_chains(fx: &Fixture, stored: &journal::StoredExecution) {
    let mut chains = fx.storage.ancestors.lock().unwrap();
    let nodes = chains.as_mut().unwrap();
    for (id, fact) in stored.journal.expected(false).unwrap() {
        if fact.is_dir && fact.parent_id == "20" && id != "80" {
            nodes.push((
                id.clone(),
                vec![
                    ("0".into(), "".into()),
                    ("20".into(), "Archive".into()),
                    (id, fact.name),
                ],
            ));
        }
    }
}

fn mirror_archives(fx: &Fixture, stored: &journal::StoredExecution) {
    let world = stored.journal.expected(false).unwrap();
    for (id, fact) in &world {
        if fact.is_dir && fact.parent_id == "20" && id != "80" {
            set_dir(
                &fx.storage,
                id,
                world
                    .iter()
                    .filter(|(_, f)| f.parent_id == *id)
                    .map(|(id, f)| SimpleEntry {
                        id: Box::leak(id.clone().into_boxed_str()),
                        name: f.name.clone(),
                        is_dir: f.is_dir,
                        size: f.size_bytes.parse().unwrap(),
                        pc: Some("test-pickcode"),
                        sha1: f.sha1.clone(),
                    })
                    .collect(),
            );
        }
    }
    archive_chains(fx, stored);
}

async fn completed_model(fx: &Fixture) -> (SyncTask, journal::StoredExecution, Vec<Uuid>) {
    suspend_periodic_for_test(&fx.app).await;
    let (account, _, preview, hash, selected) = setup(fx).await;
    let task = archive_task(fx, account).await;
    let mut stored = prepare_offline(&fx.app, preview, &hash, selected)
        .await
        .unwrap();
    let id = execution_id(&stored);
    sqlx::query("UPDATE organizer_executions SET environment='OPEN115' WHERE id=$1")
        .bind(id)
        .execute(&fx.app.pool)
        .await
        .unwrap();
    model_completion(fx, &mut stored, false).await;
    mirror_archives(fx, &stored);
    let ids = sync_request_ids(&fx.app.pool, id).await;
    (task, stored, ids)
}

async fn settle(fx: &Fixture) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while fx.app.runs.active() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn run_count(fx: &Fixture, task: TaskId) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sync_runs WHERE task_id=$1")
        .bind(task.as_uuid())
        .fetch_one(&fx.app.pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore]
async fn organizer_event_only_consumes_the_exact_materialized_generation() {
    use vane_db::repos::events;
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (task, stored, ids) = completed_model(&fx).await;
        let account = task.account_id();
        let revision = vane_server::library::revision_for_test(&fx.app);
        let saved = handoffs::get(&pool, ids[0]).await.unwrap().unwrap();
        let dir = &saved.handoff.directory().directory_id;
        let (file, fact) = stored
            .journal
            .expected(false)
            .unwrap()
            .into_iter()
            .find(|(_, f)| !f.is_dir && &f.parent_id == dir)
            .unwrap();
        let hint = json!({"id":"123","file_id":file,"is_dir":false,"parent_id":dir,"kind":6,
            "name":fact.name,"size":fact.size_bytes,"sha1":fact.sha1,
            "updated":(time::OffsetDateTime::now_utc().unix_timestamp()-10).to_string()});
        let encrypted = fx
            .app
            .key
            .seal(
                b"UID=42_A1; CID=fixture; SEID=fixture; KID=fixture",
                &vane_core::crypto::RowAad::EventCookie(account),
            )
            .unwrap();
        events::save_cookie(&pool, account, &encrypted)
            .await
            .unwrap();
        let task_id = task.id();
        let submit = |value: serde_json::Value| {
            let file = file.clone();
            let pool = pool.clone();
            async move {
                assert!(
                    events::commit_snapshot(&pool, account, 1, &json!([value]), &[(file, value)])
                        .await
                        .unwrap()
                );
                events::jobs(&pool, task_id).await.unwrap()
            }
        };
        assert_eq!(
            vane_db::repos::library_requests::next_delay(&pool)
                .await
                .unwrap(),
            Duration::ZERO
        );
        assert_eq!(
            vane_db::repos::media_refresh::next_delay(&pool)
                .await
                .unwrap(),
            Duration::from_secs(60)
        );
        assert_eq!(
            vane_db::repos::prewarm::next_delay(&pool).await.unwrap(),
            Duration::from_secs(60)
        );
        let first = submit(hint.clone()).await;
        assert_eq!(
            events::organizer_coverage(&pool, account, &revision, &first)
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(events::jobs(&pool, task.id()).await.unwrap()[0].pending);
        sqlx::query("UPDATE task_event_jobs SET pending_since=now()-interval '121 seconds'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            events::organizer_coverage(&pool, account, &revision, &first)
                .await
                .unwrap()
                .is_empty()
        );
        dispatch_for_test(&fx.app, ids[0]).await.unwrap();
        settle(&fx).await;
        dispatch_for_test(&fx.app, ids[0]).await.unwrap();
        for (key, value) in [
            ("name", json!("changed.mkv")),
            ("kind", json!(22)),
            ("is_dir", json!(true)),
            ("sha1", json!("")),
            ("size", json!("0")),
            ("updated", json!("9999999999")),
        ] {
            let mut changed = hint.clone();
            changed[key] = value;
            let jobs = submit(changed).await;
            assert!(
                events::organizer_coverage(&pool, account, &revision, &jobs)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        let latest = submit(hint.clone()).await;
        assert!(
            events::organizer_coverage(&pool, account, &revision, &first)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            events::organizer_coverage(&pool, account, "other", &latest)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            events::organizer_coverage(&pool, account, &revision, &latest)
                .await
                .unwrap(),
            vec![latest[0].id]
        );
        assert!(events::jobs(&pool, task.id()).await.unwrap().is_empty());
        // A late rename equivalent to the already imported state must not
        // reach either the current-position endpoint or directory listing.
        let mut rename = hint.clone();
        rename["kind"] = json!(24);
        submit(rename).await;
        sqlx::query("UPDATE task_event_jobs SET observed_at=now()-interval '16 seconds'")
            .execute(&pool)
            .await
            .unwrap();
        Mock::given(path("/files/get_info"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&wire)
            .await;
        fx.storage.listing_calls.lock().unwrap().clear();
        fx.app.events.tick(&fx.app).await.unwrap();
        assert!(events::jobs(&pool, task_id).await.unwrap().is_empty());
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        assert_eq!(run_count(&fx, task_id).await, 1);
        let mut created = json!({"id":"124","file_id":dir,"is_dir":true,"parent_id":"20","kind":17,
            "name":saved.handoff.directory().name,"updated":hint["updated"]});
        for parent in ["999", "20"] {
            created["parent_id"] = json!(parent);
            events::commit_snapshot(
                &pool,
                account,
                1,
                &json!([created]),
                &[(dir.clone(), created.clone())],
            )
            .await
            .unwrap();
            let jobs = events::jobs(&pool, task_id).await.unwrap();
            let covered = events::organizer_coverage(&pool, account, &revision, &jobs)
                .await
                .unwrap();
            assert_eq!(covered.len(), usize::from(parent == "20"));
        }
        // The same task and file are insufficient for a season. Its parent,
        // immediate path and successful observation sequence must agree too.
        sqlx::query("INSERT INTO cloud_dirs(task_id,dir_id,parent_dir_id,remote_rel_path,last_seen_run_seq)
            SELECT task_id,'8888',dir_id,remote_rel_path||'/Season 01',0 FROM cloud_dirs WHERE task_id=$1 AND dir_id=$2")
            .bind(task_id.as_uuid()).bind(dir).execute(&pool).await.unwrap();
        sqlx::query("UPDATE media_files m SET remote_rel_path=d.remote_rel_path||'/'||$3 FROM cloud_dirs d WHERE m.task_id=$1 AND m.file_id=$2 AND d.task_id=m.task_id AND d.dir_id='8888'")
            .bind(task_id.as_uuid()).bind(&file).bind(&fact.name).execute(&pool).await.unwrap();
        let mut nested=hint.clone();
        nested["parent_id"]=json!("8888");
        let jobs=submit(nested).await;
        assert!(events::organizer_coverage(&pool,account,&revision,&jobs).await.unwrap().is_empty());
        sqlx::query("UPDATE cloud_dirs d SET last_seen_run_seq=m.last_seen_run_seq FROM media_files m WHERE m.task_id=$1 AND m.file_id=$2 AND d.task_id=m.task_id AND d.dir_id='8888'")
            .bind(task_id.as_uuid()).bind(&file).execute(&pool).await.unwrap();
        assert_eq!(events::organizer_coverage(&pool,account,&revision,&jobs).await.unwrap(),vec![jobs.iter().find(|j| j.file_id==file).unwrap().id]);
        events::commit_snapshot(&pool, account, 1, &json!([]), &[(file, hint)])
            .await
            .unwrap();
        let missing = events::jobs(&pool, task.id()).await.unwrap();
        assert!(
            events::organizer_coverage(&pool, account, &revision, &missing)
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
async fn library_handoff_rolls_back_with_completion_and_recovers_exact_requests() {
    use vane_library::Store;
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await;
        suspend_periodic_for_test(&fx.app).await;
        let (account,_,preview,hash,selected)=setup(&fx).await;
        let task=archive_task(&fx,account).await;
        let mut stored=prepare_offline(&fx.app,preview,&hash,selected).await.unwrap();
        let id=execution_id(&stored);
        sqlx::query("UPDATE organizer_executions SET environment='OPEN115' WHERE id=$1").bind(id).execute(&pool).await.unwrap();
        model_completion(&fx,&mut stored,true).await;
        let before=journal::get(&pool,id).await.unwrap().unwrap();
        sqlx::query("ALTER TABLE library_requests ADD CONSTRAINT library_handoff_reject CHECK(false) NOT VALID").execute(&pool).await.unwrap();
        assert!(journal::checkpoint(&pool,&stored.plan,&stored.journal,stored.revision,&vane_server::library::revision_for_test(&fx.app)).await.is_err());
        assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().revision,before.revision);
        assert!(sync_request_ids(&pool,id).await.is_empty());
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM organizer_sync_completions").fetch_one(&pool).await.unwrap(); assert_eq!(count,0);
        sqlx::query("ALTER TABLE library_requests DROP CONSTRAINT library_handoff_reject").execute(&pool).await.unwrap();
        journal::checkpoint(&pool,&stored.plan,&stored.journal,stored.revision,&vane_server::library::revision_for_test(&fx.app)).await.unwrap();
        mirror_archives(&fx,&stored);
        let ids=sync_request_ids(&pool,id).await;
        assert_eq!(ids.len(),2);
        for request in &ids {
            let q=vane_db::repos::library_requests::PgStore(pool.clone()).get(*request).await.unwrap().unwrap();
            assert_eq!(q.origin(),vane_library::Origin::Organizer);
            assert!(sqlx::query("UPDATE library_requests SET organizer_request_id=NULL WHERE id=$1")
                .bind(request).execute(&pool).await.is_err(), "both origins cannot be null");
            assert_eq!(q.target().binding.task_id,task.id().as_uuid());
            sqlx::query("UPDATE library_requests SET target=jsonb_set(target,'{directory_id}', '\"999999\"') WHERE id=$1")
                .bind(request).execute(&pool).await.unwrap();
            assert!(vane_db::repos::library_requests::verify_restore(&pool).await.is_err(), "unallocated organizer target must match completion evidence");
            sqlx::query("UPDATE library_requests SET target=$2 WHERE id=$1")
                .bind(request).bind(serde_json::to_value(q.target()).unwrap()).execute(&pool).await.unwrap();
            dispatch_for_test(&fx.app,*request).await.unwrap(); settle(&fx).await;
            dispatch_for_test(&fx.app,*request).await.unwrap();
            let q=vane_db::repos::library_requests::PgStore(pool.clone()).get(*request).await.unwrap().unwrap();
            assert_eq!(q.state(),vane_library::State::Succeeded);
        }
        for request in &ids { dispatch_for_test(&fx.app,*request).await.unwrap(); }
        assert_eq!(run_count(&fx,task.id()).await,2);
        assert_eq!(vane_db::repos::library_requests::verify_restore(&pool).await.unwrap(),2);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_claims_block_current_and_new_libraries_until_verified_completion() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        suspend_periodic_for_test(&fx.app).await;
        let (account, _, preview, hash, selected) = setup(&fx).await;
        let task = archive_task(&fx, account).await;
        enable_live(&fx, true).await;
        let reservation =
            vane_server::organizer_execution::prepare_live(&fx.app, preview, &hash, selected)
                .await
                .unwrap();
        let id = execution_id(reservation.stored());
        let directory = FileId::new("901").unwrap();
        assert!(matches!(
            fx.app
                .engine
                .reserve_fixed_path(task.id(), SyncRunId::generate(), "ABP-123", &directory)
                .await,
            Err(vane_library_adapter::AdapterError::TaskBusy(_))
        ));
        // Releasing session guards models a stopped process; persistent claims still fence sync.
        let mut stored = reservation.release().await.unwrap();
        assert!(
            vane_db::repos::organizer_executions::blocks_task(&pool, task.id().as_uuid())
                .await
                .unwrap()
        );
        assert!(matches!(
            fx.app
                .engine
                .reserve_fixed_path(task.id(), SyncRunId::generate(), "ABP-123", &directory)
                .await,
            Err(vane_library_adapter::AdapterError::TaskBusy(_))
        ));
        let later = SyncTask::create(
            "later-library",
            account,
            FileId::new("0").unwrap(),
            "/",
            &format!("{}/later-library", fx.root()),
            &[],
            240,
        )
        .unwrap();
        sync_tasks::insert(&pool, &later).await.unwrap();
        assert!(
            vane_db::repos::organizer_executions::blocks_task(&pool, later.id().as_uuid())
                .await
                .unwrap()
        );
        assert!(sync_request_ids(&pool, id).await.is_empty());
        model_completion(&fx, &mut stored, false).await;
        assert!(
            !vane_db::repos::organizer_executions::blocks_task(&pool, task.id().as_uuid())
                .await
                .unwrap()
        );
        assert!(
            !vane_db::repos::organizer_executions::blocks_task(&pool, later.id().as_uuid())
                .await
                .unwrap()
        );
        // The broader new root is fenced, but completion keeps the most specific library.
        let handoff = handoffs::get(&pool, sync_request_ids(&pool, id).await[0])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(handoff.status, HandoffStatus::Pending);
        assert_eq!(
            handoff.handoff.snapshot().task.as_ref().unwrap().task_id,
            task.id().as_uuid().to_string()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn verified_keep_dispatches_fixed_runs_and_readonly_pagination_separates_sync_results() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        suspend_periodic_for_test(&fx.app).await;
        let (account, _, preview, hash, selected) = setup(&fx).await;
        let task = archive_task(&fx, account).await;
        let p = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;
        enable_live(&fx, true).await;
        fx.app.reload_servers().await.unwrap();
        let id = start_live(&fx, preview, &hash, selected).await;
        let stored = wait_execution(&fx, id).await;
        assert_eq!(
            stored.journal.snapshot().status,
            Status::Completed,
            "{:?}",
            stored.journal.snapshot().failure
        );
        assert_eq!(p.calls.load(SeqCst), 6);
        archive_chains(&fx, &stored);
        fx.storage.listing_paths.store(true, SeqCst);
        fx.storage.listing_calls.lock().unwrap().clear();
        fx.storage.ancestor_calls.lock().unwrap().clear();
        enable_live(&fx, false).await; // Normal sync is independent of the organizer write gate.
        fx.app.reload_servers().await.unwrap();
        let ids = sync_request_ids(&pool, id).await;
        assert_eq!(ids.len(), 2);
        // One sibling was deferred while the task was busy.
        sqlx::query("UPDATE library_requests SET issue='busy',retry_after=now()+interval '1 hour' WHERE id=$1")
            .bind(ids[1]).execute(&pool).await.unwrap();
        for request in &ids {
            assert!(vane_db::repos::library_requests::due(&pool, 16).await.unwrap().contains(request));
            dispatch_for_test(&fx.app, *request).await.unwrap();
            settle(&fx).await;
        }
        assert!(fx.storage.ancestor_calls.lock().unwrap().is_empty());
        assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), 2);
        for request in &ids {
            let saved = handoffs::get(&pool, *request).await.unwrap().unwrap();
            assert_eq!(saved.status, HandoffStatus::Accepted);
            assert_eq!(saved.sync_run_id, Some(*request));
            assert_eq!(
                handoffs::bound_run(&pool, &saved.handoff)
                    .await
                    .unwrap()
                    .unwrap()
                    .status()
                    .unwrap(),
                SyncRunStatus::Completed
            );
            dispatch_for_test(&fx.app, *request).await.unwrap();
        }
        assert_eq!(run_count(&fx, task.id()).await, 2);
        assert!(handoffs::due(&pool, 32).await.unwrap().is_empty());
        let files: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM media_files WHERE task_id=$1 AND status='ACTIVE'",
        )
        .bind(task.id().as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(files, 2);
        assert_eq!(p.calls.load(SeqCst), 6); // Sync never sends cloud writes.
        assert_eq!(fx.storage.dirs.lock().unwrap()["10"][0].name, "readme.txt");
        let path = format!("/api/v1/organizer/executions/{id}/sync?limit=1");
        let (status, _) = admin_call(fx.app.clone(), "GET", &path, None, None).await;
        assert_eq!(status, 401);
        let (status, page) = admin_call(fx.app.clone(), "GET", &path, Some(TOKEN), None).await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["captured"], true);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["sync_run"]["status"], "COMPLETED");
        let step = page["next_step"].as_i64().unwrap();
        let (_, next) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("{path}&after_step={step}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(next["items"].as_array().unwrap().len(), 1);
        assert!(next["next_step"].is_null());
        assert_ne!(
            next["items"][0]["request_id"],
            page["items"][0]["request_id"]
        );
        for query in ["limit=0", "limit=101", "after_step=-2", "unknown=1"] {
            let (status, _) = admin_call(
                fx.app.clone(),
                "GET",
                &format!("/api/v1/organizer/executions/{id}/sync?{query}"),
                Some(TOKEN),
                None,
            )
            .await;
            assert_eq!(status, 400);
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn both_admission_crash_windows_resume_the_same_run_without_rechecking_normal_new_files() {
    for associated in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, _) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            let (task, _, ids) = completed_model(&fx).await;
            let id = ids[0];
            let saved = handoffs::get(&pool, id).await.unwrap().unwrap();
            let binding = saved.handoff.snapshot().task.as_ref().unwrap();
            let reservation = fx
                .app
                .engine
                .reserve_fixed_path(
                    task.id(),
                    SyncRunId::from_uuid(id),
                    &binding.relative_path,
                    &FileId::new(&saved.handoff.directory().directory_id).unwrap(),
                )
                .await
                .unwrap();
            if associated {
                handoffs::accept(&pool, &saved.handoff).await.unwrap();
            }
            drop(reservation); // Simulate crash before RunRegistry.spawn.
            if associated {
                sqlx::query("UPDATE organizer_sync_requests SET retry_after=now() WHERE id=$1")
                    .bind(id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            assert!(handoffs::due(&pool, 32).await.unwrap().contains(&id));
            fx.storage
                .dirs
                .lock()
                .unwrap()
                .get_mut(&saved.handoff.directory().directory_id)
                .unwrap()
                .push(hashed("333", "normal-new.mp4"));
            dispatch_for_test(&fx.app, id).await.unwrap();
            settle(&fx).await;
            assert_eq!(
                handoffs::get(&pool, id).await.unwrap().unwrap().sync_run_id,
                Some(id)
            );
            assert_eq!(
                sync_runs::get(&pool, SyncRunId::from_uuid(id))
                    .await
                    .unwrap()
                    .unwrap()
                    .status()
                    .unwrap(),
                SyncRunStatus::Completed
            );
            assert_eq!(run_count(&fx, task.id()).await, 1);
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT last_run_seq FROM sync_tasks WHERE id=$1")
                    .bind(task.id().as_uuid())
                    .fetch_one(&pool)
                    .await
                    .unwrap(),
                1
            );
            dispatch_for_test(&fx.app, id).await.unwrap();
            assert_eq!(run_count(&fx, task.id()).await, 1);
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn first_admission_rejects_extra_changed_missing_files_and_replaced_or_moved_directories() {
    for fault in 0..7 {
        event_cases::with_event_database(move |pool| async move {
            let (fx, _) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            let (task, _, ids) = completed_model(&fx).await;
            let id = ids[0];
            let saved = handoffs::get(&pool, id).await.unwrap().unwrap();
            let dir = &saved.handoff.directory().directory_id;
            if fault < 4 {
                let mut dirs = fx.storage.dirs.lock().unwrap();
                let rows = dirs.get_mut(dir).unwrap();
                match fault {
                    0 => rows.push(hashed("333", "extra.mp4")),
                    1 => rows[0].sha1 = Some("b".repeat(40)),
                    2 => rows.clear(),
                    _ => rows[0].name = "unexpected.mp4".into(),
                }
            } else {
                let mut chains = fx.storage.ancestors.lock().unwrap();
                let chain = &mut chains
                    .as_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|(cid, _)| cid == dir)
                    .unwrap()
                    .1;
                match fault {
                    4 => chain[2].0 = "333".into(),
                    5 => chain[1].1 = "MovedArchive".into(),
                    _ => chain[1].0 = "333".into(),
                }
            }
            dispatch_for_test(&fx.app, id).await.unwrap();
            let saved = handoffs::get(&pool, id).await.unwrap().unwrap();
            assert_eq!(saved.status, HandoffStatus::NeedsReview);
            assert_eq!(
                saved.issue_code.as_deref(),
                Some(if fault < 4 {
                    "archive_facts_changed"
                } else {
                    "archive_root_changed"
                })
            );
            assert_eq!(run_count(&fx, task.id()).await, 0);
            dispatch_for_test(&fx.app, id).await.unwrap();
            assert_eq!(run_count(&fx, task.id()).await, 0);
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn disabled_busy_cooling_and_failed_reads_wait_without_consuming_other_runs() {
    for reason in 0..5 {
        event_cases::with_event_database(move |pool|async move {
            let (fx,_)=fixture_with(&pool,|w|Box::pin(mount_instant_flow(w))).await;
            let (task,_,ids)=completed_model(&fx).await;
            let id=ids[0]; let mut lock=None;
            match reason {
                0 => { sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1").bind(task.id().as_uuid()).execute(&pool).await.unwrap(); },
                1 => { lock=Some(fx.app.locks.try_acquire(LockDomain::SyncTask,task.id().as_uuid()).await.unwrap().unwrap()); },
                2 => { sqlx::query("INSERT INTO account_quota_states(account_id,sync_cooldown_until) VALUES($1,now()+interval '1 hour') ON CONFLICT(account_id) DO UPDATE SET sync_cooldown_until=excluded.sync_cooldown_until").bind(task.account_id().as_uuid()).execute(&pool).await.unwrap(); },
                3 => { *fx.storage.ancestors.lock().unwrap()=None; },
                _ => {
                    let other=sync_runs::start(&pool,task.id(),SyncRunMode::Incremental,0,0).await.unwrap();
                    sync_runs::set_status(&pool,other.id,SyncRunStatus::PausedCooldown,None).await.unwrap();
                }}
            fx.storage.listing_calls.lock().unwrap().clear();
            fx.storage.ancestor_calls.lock().unwrap().clear();
            dispatch_for_test(&fx.app,id).await.unwrap();
            if reason != 3 {
                assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
                assert!(fx.storage.ancestor_calls.lock().unwrap().is_empty());
            }
            let saved=handoffs::get(&pool,id).await.unwrap().unwrap();
            assert_eq!(saved.status,HandoffStatus::Pending);
            assert_eq!(saved.issue_code.as_deref(),Some(match reason {0=>"task_disabled",1|4=>"task_busy",2=>"rate_limited",_=>"upstream_unavailable"}));
            assert!(saved.sync_run_id.is_none());
            assert!(!handoffs::due(&pool,32).await.unwrap().contains(&id));
            assert_eq!(run_count(&fx,task.id()).await,if reason==4 {1} else {0});
            drop(lock);
            fx.app.shutdown(Duration::from_secs(1)).await;
        }).await;
    }
}

#[tokio::test]
#[ignore]
async fn accepted_binding_change_retains_original_run_and_stops_automatic_recovery() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (task, _, ids) = completed_model(&fx).await;
        let id = ids[0];
        let saved = handoffs::get(&pool, id).await.unwrap().unwrap();
        let binding = saved.handoff.snapshot().task.as_ref().unwrap();
        let admission = fx
            .app
            .engine
            .reserve_fixed_path(
                task.id(),
                SyncRunId::from_uuid(id),
                &binding.relative_path,
                &FileId::new(&saved.handoff.directory().directory_id).unwrap(),
            )
            .await
            .unwrap();
        handoffs::accept(&pool, &saved.handoff).await.unwrap();
        drop(admission);
        sqlx::query("UPDATE sync_tasks SET remote_root_path='/Elsewhere' WHERE id=$1")
            .bind(task.id().as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        dispatch_for_test(&fx.app, id).await.unwrap();
        let saved = handoffs::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(saved.status, HandoffStatus::NeedsReview);
        assert_eq!(saved.sync_run_id, Some(id));
        assert_eq!(saved.issue_code.as_deref(), Some("task_binding_changed"));
        assert_eq!(
            handoffs::bound_run(&pool, &saved.handoff)
                .await
                .unwrap()
                .unwrap()
                .status()
                .unwrap(),
            SyncRunStatus::Running
        );
        assert!(!handoffs::due(&pool, 32).await.unwrap().contains(&id));
        assert_eq!(run_count(&fx, task.id()).await, 1);
        assert!(matches!(
            fx.app
                .engine
                .reserve_fixed_path(
                    task.id(),
                    SyncRunId::generate(),
                    &binding.relative_path,
                    &FileId::new(&saved.handoff.directory().directory_id).unwrap(),
                )
                .await,
            Err(vane_library_adapter::AdapterError::TaskBusy(_))
        ));
        sync_runs::set_status(
            &pool,
            SyncRunId::from_uuid(id),
            SyncRunStatus::PausedCooldown,
            None,
        )
        .await
        .unwrap();
        assert!(matches!(
            fx.app
                .engine
                .reserve_fixed_path(
                    task.id(),
                    SyncRunId::generate(),
                    &binding.relative_path,
                    &FileId::new(&saved.handoff.directory().directory_id).unwrap(),
                )
                .await,
            Err(vane_library_adapter::AdapterError::TaskBusy(_))
        ));
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn concurrent_dispatch_and_live_owner_defer_never_duplicate_a_run() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (task, _, ids) = completed_model(&fx).await;
        let id = ids[0];
        let saved = handoffs::get(&pool, id).await.unwrap().unwrap();
        let binding = saved.handoff.snapshot().task.as_ref().unwrap();
        let admission = fx
            .app
            .engine
            .reserve_fixed_path(
                task.id(),
                SyncRunId::from_uuid(id),
                &binding.relative_path,
                &FileId::new(&saved.handoff.directory().directory_id).unwrap(),
            )
            .await
            .unwrap();
        handoffs::accept(&pool, &saved.handoff).await.unwrap();
        dispatch_for_test(&fx.app, id).await.unwrap();
        let saved = handoffs::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(saved.status, HandoffStatus::Accepted);
        assert_eq!(saved.issue_code.as_deref(), Some("task_busy"));
        assert!(!handoffs::due(&pool, 32).await.unwrap().contains(&id));
        drop(admission);
        let (a, b) = tokio::join!(
            dispatch_for_test(&fx.app, id),
            dispatch_for_test(&fx.app, id)
        );
        a.unwrap();
        b.unwrap();
        settle(&fx).await;
        assert_eq!(run_count(&fx, task.id()).await, 1);
        assert_eq!(
            sync_runs::get(&pool, SyncRunId::from_uuid(id))
                .await
                .unwrap()
                .unwrap()
                .status()
                .unwrap(),
            SyncRunStatus::Completed
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn app_restart_reconciles_and_recovers_both_fixed_request_crash_windows() {
    for associated in [false, true] {
        event_cases::with_event_database(move |pool|async move {
            let (fx,_wire)=fixture_with(&pool,|w|Box::pin(mount_instant_flow(w))).await;
            let (task,_,ids)=completed_model(&fx).await;
            let id=ids[0];let saved=handoffs::get(&pool,id).await.unwrap().unwrap();
            let binding=saved.handoff.snapshot().task.as_ref().unwrap();
            let admission=fx.app.engine.reserve_fixed_path(task.id(),SyncRunId::from_uuid(id),&binding.relative_path,&FileId::new(&saved.handoff.directory().directory_id).unwrap()).await.unwrap();
            if associated { handoffs::accept(&pool,&saved.handoff).await.unwrap(); }
            drop(admission);
            sqlx::query("UPDATE organizer_sync_requests SET retry_after=CASE WHEN id=$1 THEN now() ELSE now()+interval '1 hour' END").bind(id).execute(&pool).await.unwrap();
            let Fixture { app: old_app, storage, env, _dir, .. } = fx;
            let open115 = old_app.open115.clone();
            old_app.shutdown(Duration::from_secs(1)).await;
            // A process exit releases the recovery-journal owner before a new process opens it.
            drop(old_app);
            let restarted = bootstrap_app_with_services(env,open115,storage,None,None).await;
            tokio::time::timeout(Duration::from_secs(10),async {
                loop {
                    let saved=handoffs::get(&pool,id).await.unwrap().unwrap();
                    if saved.status==HandoffStatus::Accepted && handoffs::bound_run(&pool,&saved.handoff).await.unwrap().unwrap().status().unwrap()==SyncRunStatus::Completed { break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM sync_runs WHERE task_id=$1").bind(task.id().as_uuid()).fetch_one(&pool).await.unwrap();
            assert_eq!(count,1);
            assert_eq!(handoffs::get(&pool,id).await.unwrap().unwrap().sync_run_id,Some(id));
            restarted.shutdown(Duration::from_secs(1)).await;
        }).await;
    }
}

#[tokio::test]
#[ignore]
async fn live_partial_cancelled_and_unknown_mkdir_results_never_capture_sync_work() {
    for fault in [Fault::MissingReceipt, Fault::LostReply] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            suspend_periodic_for_test(&fx.app).await;
            let (account, _, preview, hash, selected) = setup(&fx).await;
            let task = archive_task(&fx, account).await;
            let p = provider(&fx, &wire, fault, 1, Arc::new(AtomicBool::new(false)), 0).await;
            enable_live(&fx, true).await;
            let id = start_live(&fx, preview, &hash, selected).await;
            let stored = wait_execution(&fx, id).await;
            assert_eq!(stored.journal.snapshot().status, Status::NeedsReview);
            assert_eq!(p.calls.load(SeqCst), 1);
            assert!(!handoffs::captured(&pool, id).await.unwrap());
            assert!(sync_request_ids(&pool, id).await.is_empty());
            assert_eq!(run_count(&fx, task.id()).await, 0);
            let (_, page) = admin_call(
                fx.app.clone(),
                "GET",
                &format!("/api/v1/organizer/executions/{id}/sync"),
                Some(TOKEN),
                None,
            )
            .await;
            assert_eq!(page["captured"], false);
            assert!(page["items"].as_array().unwrap().is_empty());
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        suspend_periodic_for_test(&fx.app).await;
        let (account, _, preview, hash, selected) = setup(&fx).await;
        let task = archive_task(&fx, account).await;
        let p = provider(
            &fx,
            &wire,
            Fault::SlowReply,
            2,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;
        enable_live(&fx, true).await;
        let id = start_live(&fx, preview, &hash, selected).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while p.calls.load(SeqCst) < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        journal::request_cancel(&pool, id).await.unwrap();
        let stored = wait_execution(&fx, id).await;
        assert_eq!(stored.journal.snapshot().status, Status::Cancelled);
        assert!(!handoffs::captured(&pool, id).await.unwrap());
        assert!(sync_request_ids(&pool, id).await.is_empty());
        assert_eq!(run_count(&fx, task.id()).await, 0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn periodic_worker_recovers_durable_requests_and_shutdown_preserves_undispatched_runs() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (task, _, ids) = completed_model(&fx).await;
        // Keep the other request outside this startup batch.
        sqlx::query(
            "UPDATE organizer_sync_requests SET retry_after=now()+interval '1 hour' WHERE id=$1",
        )
        .bind(ids[1])
        .execute(&pool)
        .await
        .unwrap();
        resume_periodic_for_test(&fx.app);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let saved = handoffs::get(&pool, ids[0]).await.unwrap().unwrap();
                if let Some(run) = handoffs::bound_run(&pool, &saved.handoff).await.unwrap()
                    && saved.status == HandoffStatus::Accepted
                    && run.status().unwrap() == SyncRunStatus::Completed
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(run_count(&fx, task.id()).await, 1);
        suspend_periodic_for_test(&fx.app).await;
        fx.app.runs.close(); // Simulate shutdown between reservation and spawn.
        dispatch_for_test(&fx.app, ids[1]).await.unwrap();
        let saved = handoffs::get(&pool, ids[1]).await.unwrap().unwrap();
        assert_eq!(saved.status, HandoffStatus::Accepted);
        assert_eq!(saved.issue_code.as_deref(), Some("server_stopping"));
        assert_eq!(
            handoffs::bound_run(&pool, &saved.handoff)
                .await
                .unwrap()
                .unwrap()
                .status()
                .unwrap(),
            SyncRunStatus::Running
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_notice_retries_without_replaying_archive_or_sync() {
    use vane_db::repos::alerts;
    event_cases::with_event_database(|pool| async move {
        let (fx, _) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (task, stored, ids) = completed_model(&fx).await;
        let id = execution_id(&stored);
        assert!(alerts::claim_organizer(&pool).await.unwrap().is_none());
        for request in &ids {
            let saved = handoffs::get(&pool,*request).await.unwrap().unwrap();
            handoffs::defer(&pool,&saved.handoff,true,"archive_root_changed").await.unwrap();
        }
        let (a,b) = tokio::join!(alerts::claim_organizer(&pool),alerts::claim_organizer(&pool));
        let claims: Vec<_> = [a.unwrap(),b.unwrap()].into_iter().flatten().collect();
        assert_eq!(claims.len(),1);
        let first=&claims[0];
        assert_eq!(first.id,id);
        alerts::finish_organizer(&pool,first,false).await.unwrap();
        assert!(alerts::claim_organizer(&pool).await.unwrap().is_none());
        let path=format!("/api/v1/organizer/executions/{id}/sync");
        let (_,page)=admin_call(fx.app.clone(),"GET",&path,Some(TOKEN),None).await;
        assert_eq!(page["notification"]["outcome"],"deferred","{page}");
        assert_eq!(page["notifications_enabled"],false);
        sqlx::query("UPDATE organizer_alerts SET eligible_at=now() WHERE execution_id=$1").bind(id).execute(&pool).await.unwrap();
        let receiver=wiremock::MockServer::start().await;
        let calls=std::sync::atomic::AtomicUsize::new(0);
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(move |_: &Request| ResponseTemplate::new(if calls.fetch_add(1,SeqCst)==0 {503} else {204}))
            .expect(2).mount(&receiver).await;
        let (status,_) = admin_call(fx.app.clone(),"PUT","/api/v1/settings/policies/notifications",Some(TOKEN),
            Some(json!({"expected_version":null,"value":{"enabled":true,"format":"webhook","url":receiver.uri()}}))).await;
        assert_eq!(status,200);
        tokio::time::timeout(Duration::from_secs(12),async {
            loop {
                let notice=serde_json::to_value(alerts::organizer_notice(&pool,id).await.unwrap()).unwrap();
                if notice["outcome"]=="acknowledged" {
                    assert_eq!(notice["rounds"],2);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.unwrap();
        alerts::finish_organizer(&pool,first,false).await.unwrap();
        let (_,page)=admin_call(fx.app.clone(),"GET",&path,Some(TOKEN),None).await;
        assert_eq!(page["notification"]["outcome"],"acknowledged");
        assert_eq!(page["notifications_enabled"],true);
        assert!(alerts::claim_organizer(&pool).await.unwrap().is_none());
        let requests=receiver.received_requests().await.unwrap();
        assert_eq!(requests.len(),2);
        assert_eq!(requests[0].body,requests[1].body);
        let body:serde_json::Value=serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["event"],"organizer_needs_review");
        assert_eq!(body["entity_id"],id.to_string());
        assert_eq!(body["entity_name"],"收件箱整理");
        assert_eq!(sync_request_ids(&pool,id).await,ids);
        assert_eq!(run_count(&fx,task.id()).await,0);
        assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().revision,stored.revision);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn manual_selection_mixes_files_and_folders_and_hands_off_only_selected_media() {
    manual_batch("KEEP").await;
}

#[tokio::test]
#[ignore]
async fn manual_selection_recycles_only_confirmed_leftovers() {
    manual_batch("DELETE").await;
}
async fn check_recycled_events(pool: &sqlx::PgPool, task: &SyncTask, execution: Uuid) {
    use vane_db::repos::events;
    let account = task.account_id();
    let at: i64 = sqlx::query_scalar("SELECT floor(extract(epoch FROM updated_at))::bigint FROM organizer_executions WHERE id=$1")
        .bind(execution).fetch_one(pool).await.unwrap();
    events::save_cookie(pool, account, b"fixture")
        .await
        .unwrap();
    let deletion = |id: &str, name: &str, dir: bool| {
        json!({
            "id":id,"kind":22,"file_id":id,"name":name,"is_dir":dir,"parent_id":"0","updated":at.to_string()
        })
    };
    let mut snapshot = vec![
        deletion("105", "ad.txt", false),
        deletion("106", "ad2.txt", false),
        deletion("50", "collection", true),
        deletion("53", "ads", true),
        deletion("102", "MUKD-586.mp4", false),
    ];
    let mut hints: Vec<_> = snapshot
        .iter()
        .map(|h| (h["file_id"].as_str().unwrap().to_owned(), h.clone()))
        .collect();
    hints[2].1 = json!({"id":"1","kind":6,"file_id":"50","is_dir":true,"name":"collection","parent_id":"10","updated":(at-60).to_string()});
    // The second file has conflicting evidence. The nested directory is managed.
    snapshot.push(json!({"kind":6,"file_id":"106","updated":(at+1).to_string()}));
    sqlx::query("INSERT INTO cloud_dirs(task_id,dir_id,parent_dir_id,remote_rel_path,last_seen_run_seq) VALUES ($1,'53','20','ads',1)")
        .bind(task.id().as_uuid()).execute(pool).await.unwrap();
    let full = json!(snapshot);
    events::commit_snapshot(pool, account, 1, &full, &hints)
        .await
        .unwrap();
    let jobs = events::jobs(pool, task.id()).await.unwrap();
    assert_eq!(jobs.len(), 5);
    let check = || events::settle_recycled(pool, account, 1, &jobs);
    assert!(
        events::settle_recycled(pool, account, 2, &jobs)
            .await
            .unwrap()
            .is_empty()
    );
    events::commit_partial(pool, account, 1, &full, &[])
        .await
        .unwrap();
    assert!(check().await.unwrap().is_empty());
    events::commit_snapshot(pool, account, 1, &json!([]), &[])
        .await
        .unwrap();
    assert!(check().await.unwrap().is_empty());
    events::commit_snapshot(pool, account, 1, &full, &[])
        .await
        .unwrap();
    // A complete snapshot does not clear a gap left by the partial read.
    assert!(check().await.unwrap().is_empty());
    assert!(events::acknowledge_gap(pool, account).await.unwrap());
    for root in ["/Inbox/child", "/Inbox"] {
        sqlx::query("UPDATE sync_tasks SET remote_root_path=$1 WHERE id=$2")
            .bind(root)
            .bind(task.id().as_uuid())
            .execute(pool)
            .await
            .unwrap();
        assert!(check().await.unwrap().is_empty());
    }
    sqlx::query("UPDATE sync_tasks SET remote_root_path='/Archive' WHERE id=$1")
        .bind(task.id().as_uuid())
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(check().await.unwrap().len(), 2);
    let mut remaining: Vec<_> = events::jobs(pool, task.id())
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.file_id)
        .collect();
    remaining.sort();
    assert_eq!(remaining, ["102", "106", "53"]);
    assert!(check().await.unwrap().is_empty());
}

async fn manual_batch(mode: &'static str) {
    event_cases::with_event_database(move |pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        suspend_periodic_for_test(&fx.app).await;
        crate::organizer_cases::chains(&fx);
        let account = create_account(&fx.app, "manual-policy").await;
        sqlx::query("UPDATE accounts SET quota_config=quota_config || $2 WHERE id=$1")
            .bind(account.as_uuid())
            .bind(json!({"list_qps":100.0,"qpm":1000,"qph":10000}))
            .execute(&pool)
            .await
            .unwrap();
        let task = archive_task(&fx, account).await;
        let folder = |id, name: &str| SimpleEntry {
            id,
            name: name.into(),
            is_dir: true,
            size: 0,
            pc: None,
            sha1: None,
        };
        set_dir(
            &fx.storage,
            "10",
            vec![
                hashed("100", "ABP-123-ch.mp4"),
                folder("50", "collection"),
                hashed("101", "unselected.mkv"),
                folder("51", "private"),
            ],
        );
        set_dir(
            &fx.storage,
            "50",
            vec![hashed("102", "MUKD-586.mp4"), hashed("104","MUKD-586.zh.srt"), folder("53", "ads")],
        );
        set_dir(&fx.storage, "53", vec![hashed("105", "ad.txt"),hashed("106","ad2.txt")]);
        set_dir(&fx.storage, "51", vec![hashed("103", "unrelated.mkv")]);
        let inline_path = mode == "KEEP";
        fx.storage.listing_paths.store(inline_path, std::sync::atomic::Ordering::Relaxed);
        fx.storage.ancestor_calls.lock().unwrap().clear();
        let (status, listing) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/accounts/{account}/directories?parent_id=10&include_files=true"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200, "{listing}");
        assert_eq!(fx.storage.ancestor_calls.lock().unwrap().len(), usize::from(!inline_path));
        fx.storage.listing_paths.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(listing["files"].as_array().unwrap().len(), 2);
        assert!(!listing.to_string().contains("pickcode-never-expose"));
        let mut body = json!({"name":"manual","manual":true,"account_id":account.to_string(),
            "target_dir_id":"20","target_dir_path":"/Archive","config":{"cleanup_mode":mode,
                "addons":[{"name":"LTX","position":"SUFFIX","text":"LTX","separator":"-","file":true,"folder":false}],
                "addon_order":[] }});
        if mode=="KEEP" { body["target_dir_id"]=json!("40");body["target_dir_path"]=json!("/Other"); }
        let (code, rule) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/organizer/rules",
            Some(TOKEN),
            Some(body.clone()),
        )
        .await;
        assert_eq!(code, 201, "{rule}");
        assert_eq!(rule["manual"], true);
        let id = rule["id"].as_str().unwrap();
        let uri = format!("/api/v1/organizer/rules/{id}");
        body["name"] = json!("another");
        body["config"]["check_minutes"] = json!(10);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/organizer/rules",
                Some(TOKEN),
                Some(body)
            )
            .await
            .0,
            400
        );
        assert_ne!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("{uri}/plan"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            200
        );
        let mut selection = json!({"account_id":account.to_string(),"rule_hash":rule["rule_hash"],
            "parent_id":"10","parent_path":"/Inbox","ids":["100","50"],"addon_order":["LTX"]});
        if mode=="KEEP" {selection["target_dir_id"]=json!("20"); selection["target_dir_path"]=json!("/Archive");}
        for (field, value) in [
            ("target_dir_id",json!("10")),("target_dir_path",json!("/Wrong")),
            ("addon_order",json!(["missing"])),
            ("addon_order",json!(["LTX","LTX"])),
            ("ids", json!(["100", "100"])),
            ("ids", json!(["102"])),
            ("ids", json!([])),
            ("rule_hash", json!("stale")),
            ("account_id", json!(Uuid::now_v7())),
            ("parent_path", json!("/Changed")),
            ("parent_id", json!("20")),
        ] {
            let mut invalid = selection.clone();
            invalid[field] = value;
            assert_ne!(
                admin_call(
                    fx.app.clone(),
                    "POST",
                    &format!("{uri}/selection"),
                    Some(TOKEN),
                    Some(invalid)
                )
                .await
                .0,
                200
            );
        }
        fx.storage.listing_paths.store(inline_path, SeqCst);
        fx.storage.ancestor_calls.lock().unwrap().clear();
        let (code, plan) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("{uri}/selection"),
            Some(TOKEN),
            Some(selection),
        )
        .await;
        assert_eq!(code, 200, "{plan}");
        assert_eq!(fx.storage.ancestor_calls.lock().unwrap().len(), if inline_path { 0 } else { 2 });
        assert_eq!(plan["source_path"], "/Inbox");
        if mode=="KEEP" {assert_eq!(plan["target_path"],"/Archive");}
        assert_eq!(plan["addon_order"],json!(["LTX"]));
        for item in plan["items"].as_array().unwrap(){
            assert!(item["files"][0]["target_name"].as_str().unwrap().ends_with("-LTX.mp4"));
            assert!(!item["folder_name"].as_str().unwrap().contains("LTX"));
        }
        assert_eq!(plan["items"].as_array().unwrap().len(), 2);
        assert!(!plan.to_string().contains("unselected"));
        let selected: Vec<_> = plan["execution_supported_item_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(selected.len(), 2, "{plan}");
        let _provider = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;
        enable_live(&fx, true).await;
        fx.storage.listing_calls.lock().unwrap().clear();
        fx.storage.ancestor_calls.lock().unwrap().clear();
        fx.storage.listing_paths.store(true,std::sync::atomic::Ordering::Relaxed);
        let execution = if mode == "DELETE" {
            let endpoint = format!(
                "/api/v1/organizer/runs/{}/execute",
                plan["run_id"].as_str().unwrap()
            );
            let mut args = json!({"plan_hash":plan["plan_hash"],"selected_item_ids":selected});
            for count in [0, 2] {
                args["confirm_recycle_count"] = json!(count);
                assert_eq!(
                    admin_call(
                        fx.app.clone(),
                        "POST",
                        &endpoint,
                        Some(TOKEN),
                        Some(args.clone())
                    )
                    .await
                    .0,
                    400
                );
            }
            args["confirm_recycle_count"] = json!(4);
            let (code, value) =
                admin_call(fx.app.clone(), "POST", &endpoint, Some(TOKEN), Some(args)).await;
            assert_eq!(code, 202, "{value}");
            Uuid::parse_str(value["execution_id"].as_str().unwrap()).unwrap()
        } else {
            start_live(
                &fx,
                Uuid::parse_str(plan["run_id"].as_str().unwrap()).unwrap(),
                plan["plan_hash"].as_str().unwrap(),
                selected,
            )
            .await
        };
        let done = wait_execution(&fx, execution).await;
        assert_eq!(done.journal.snapshot().status, Status::Completed);
        let requests = sync_request_ids(&pool, execution).await;
        assert_eq!(requests.len(), 2);
        for request in requests {
            let saved = handoffs::get(&pool, request).await.unwrap().unwrap();
            assert_eq!(saved.completion.effective_rule().target_dir_id, "20");
            assert_eq!(saved.handoff.snapshot().task.as_ref().unwrap().task_id, task.id().as_uuid().to_string());
            assert!(saved.handoff.directory().absolute_path.starts_with("/Archive/"));
        }
        if mode=="KEEP" {
            let root:(String,String)=sqlx::query_as("SELECT root_id,root_path FROM organizer_claim_scopes WHERE execution_id=$1").bind(execution).fetch_one(&pool).await.unwrap();
            assert_eq!(root,("20".into(),"/Archive".into()));
            assert_eq!(sqlx::query_scalar::<_,String>("SELECT target_dir_id FROM organizer_rules WHERE id=$1").bind(Uuid::parse_str(id).unwrap()).fetch_one(&pool).await.unwrap(),"40");
            assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM organizer_task_claims WHERE execution_id=$1").bind(execution).fetch_one(&pool).await.unwrap(),1);
        }
        {
            let reads=fx.storage.listing_calls.lock().unwrap();
            let scans=|parent:&str| reads.iter().filter(|(id,_,_)|id==parent).count();
            if mode == "KEEP" {
                assert_eq!((scans("10"), scans("20"), scans("53")), (1, 1, 1));
                assert!(fx.storage.ancestor_calls.lock().unwrap().is_empty());
            } else {
                // Real observations before and after cleanup, including the
                // stale first delete response and checks of empty directories.
                assert_eq!(scans("10"), scans("20"));
                assert!(scans("53") >= 3);
                assert!(scans("10") >= 6);
            }
            assert_eq!(scans("51"),0);
        }
        let calls=wire.received_requests().await.unwrap();
        let batches=|path:&str|calls.iter().filter(|r|r.url.path()==path).map(|r|fields(r)["file_ids"].clone()).collect::<Vec<_>>();
        assert!(batches("/open/ufile/move").iter().any(|ids|ids=="102,104"||ids=="104,102"));
        if mode=="DELETE" {
            let deletes=batches("/open/ufile/delete");
            assert_eq!(deletes.len(),3);
            assert!(matches!(deletes[0].as_str(),"105,106"|"106,105"));
            assert_eq!(&deletes[1..],["53","50"]);
            check_recycled_events(&pool, &task, execution).await;
        }
        {
            let dirs = fx.storage.dirs.lock().unwrap();
            assert!(dirs["10"].iter().any(|r| r.id == "101"));
            assert!(dirs["51"].iter().any(|r| r.id == "103"));
            assert_eq!(dirs["10"].iter().any(|r| r.id == "50"), mode == "KEEP");
            assert_eq!(dirs["53"].is_empty(), mode == "DELETE");
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_priority_defers_only_same_account_rotations_and_releases_queued_work() {
    use vane_db::repos::library_requests as requests;
    use vane_library::{Issue, State};
    use vane_server::library::{rotate_for_test, suspend_for_test};
    event_cases::with_event_database(|pool| async move {
        let (fx, _wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        suspend_for_test(&fx.app).await;
        let (account, _, preview, hash, selected) = setup(&fx).await;
        let other = fx.insert_account("other-rotation").await;
        enable_live(&fx, true).await;
        for (id, owner) in [("30", account), ("40", account), ("50", other)] {
            let path = format!("/Root{id}");
            fx.storage
                .ancestors
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .push((
                    id.into(),
                    vec![("0".into(), "".into()), (id.into(), format!("Root{id}"))],
                ));
            set_dir(&fx.storage, id, vec![]);
            let local = format!("{}{}", fx.root(), path);
            std::fs::create_dir_all(&local).unwrap();
            let task = SyncTask::create(
                &format!("rotation{id}"),
                owner,
                FileId::new(id).unwrap(),
                &path,
                &local,
                &[],
                240,
            )
            .unwrap();
            crate::common::insert_registered(&pool, &task, None).await;
            sqlx::query("INSERT INTO library_coverage(task_id,directory_id,binding_generation,relative_path,event_hint) SELECT id,remote_root_id,library_generation,'',true FROM sync_tasks WHERE id=$1").bind(task.id().as_uuid()).execute(&pool).await.unwrap();
            if id == "30" {
                rotate_for_test(&fx.app, 1).await.unwrap();
            }
        }
        let list = || async {
            sqlx::query_as::<_, (String, Uuid)>(
                "SELECT target->>'directory_id',id FROM library_requests ORDER BY 1",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        let first = list().await;
        assert_eq!(first.len(), 1);
        let queued = first[0].1;
        let lease =
            vane_server::organizer_execution::prepare_live(&fx.app, preview, &hash, selected)
                .await
                .unwrap();
        assert!(
            journal::claims(&pool, execution_id(lease.stored()))
                .await
                .unwrap()
                .is_empty()
        );
        rotate_for_test(&fx.app, 1).await.unwrap();
        let during = list().await;
        assert_eq!(during.len(), 2);
        assert_eq!(during[1].0, "50");
        fx.storage.ancestor_calls.lock().unwrap().clear();
        vane_server::library::dispatch_for_test(&fx.app, queued)
            .await
            .unwrap();
        assert!(fx.storage.ancestor_calls.lock().unwrap().is_empty());
        let waiting = vane_library::Store::get(&requests::PgStore(pool.clone()), queued)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(waiting.state(), State::Waiting);
        assert_eq!(waiting.issue(), Some(Issue::Busy));
        lease.release().await.unwrap();
        rotate_for_test(&fx.app, 32).await.unwrap();
        let after = list().await;
        assert_eq!(after.len(), 3);
        assert_eq!(after[1].0, "40");
        crate::library_cases::wait_state(&fx.app, queued, State::Succeeded).await;
        assert_eq!(list().await.len(), 3);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_event_routes_new_inbox_items_but_keeps_ambiguous_jobs() {
    use vane_db::repos::events;
    event_cases::with_event_database(|pool| async move {
        let (fx, _wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (account, rule, _, _, _) = setup(&fx).await;
        let task = archive_task(&fx, account).await;
        sqlx::query("UPDATE organizer_rules SET config_json=config_json || $2 WHERE id=$1")
            .bind(rule)
            .bind(json!({"auto_execute":true}))
            .execute(&pool)
            .await
            .unwrap();
        events::save_cookie(&pool, account, b"fixture")
            .await
            .unwrap();
        let hints: Vec<_> = [
            ("111", 2, "10"),
            ("112", 17, "10"),
            ("113", 22, "10"),
            ("114", 2, "20"),
            ("115", 6, "10"),
        ]
        .into_iter()
        .map(|(file, kind, parent)| {
            (
                file.to_string(),
                json!({"id":file,"kind":kind,"file_id":file,"parent_id":parent,"is_dir":kind==17}),
            )
        })
        .collect();
        let snapshot = json!(hints.iter().map(|(_, v)| v).collect::<Vec<_>>());
        events::commit_observation(
            &pool,
            account,
            1,
            &snapshot,
            &hints,
            events::Observation::Complete,
            &["10".into(), "20".into()],
        )
        .await
        .unwrap();
        let mut jobs: Vec<_> = events::jobs(&pool, task.id())
            .await
            .unwrap()
            .into_iter()
            .map(|j| j.file_id)
            .collect();
        jobs.sort();
        assert_eq!(jobs, ["113", "114", "115"]);
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT event_due IS NOT NULL FROM organizer_checks")
                .fetch_one(&pool)
                .await
                .unwrap()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_in_place_only_renames_selected_files() {
    event_cases::with_event_database(|pool| async move {
        let (fx,wire)=fixture_with(&pool,|w| Box::pin(mount_instant_flow(w))).await;
        suspend_periodic_for_test(&fx.app).await;
        crate::organizer_cases::chains(&fx);
        let account=create_account(&fx.app,"in-place").await;
        let (code,rule)=admin_call(fx.app.clone(),"POST","/api/v1/organizer/rules",Some(TOKEN),Some(json!({
            "manual":true,"name":"rename","account_id":account.to_string(),"target_dir_id":"20","target_dir_path":"/Archive","config":{"cleanup_mode":"DELETE"}
        }))).await;
        assert_eq!(code,201,"{rule}");
        let p=provider(&fx,&wire,Fault::None,0,Arc::new(AtomicBool::new(false)),0).await;
        enable_live(&fx,true).await;
        let uri=format!("/api/v1/organizer/rules/{}/selection",rule["id"].as_str().unwrap());
        let selection=json!({"rename_only":true,"account_id":account.to_string(),"rule_hash":rule["rule_hash"],"parent_id":"10","parent_path":"/Inbox","ids":["100"]});
        let preview=||admin_call(fx.app.clone(),"POST",&uri,Some(TOKEN),Some(selection.clone()));
        set_dir(&fx.storage,"10",vec![hashed("100","ABP-123-ch.mp4"),hashed("101","unselected.mp4")]);
        let (status,plan)=preview().await;
        assert_eq!(status,200,"{plan}");
        assert_eq!(plan["cleanup_mode"],"KEEP");
        assert_eq!(plan["target_path"],"/Inbox");
        let name=plan["items"][0]["files"][0]["target_name"].as_str().unwrap();
        set_dir(&fx.storage,"10",vec![hashed("100","ABP-123-ch.mp4"),hashed("101",&name.to_lowercase())]);
        let (status,conflict)=preview().await;
        assert_eq!(status,200,"{conflict}");
        assert_eq!(conflict["items"][0]["status"],"SKIP_TARGET_EXISTS");
        assert_eq!(p.calls.load(SeqCst),0);
        set_dir(&fx.storage,"10",vec![hashed("100","ABP-123-ch.mp4"),hashed("101","unselected.mp4")]);
        let id=start_live(&fx,Uuid::parse_str(plan["run_id"].as_str().unwrap()).unwrap(),plan["plan_hash"].as_str().unwrap(),vec![plan["items"][0]["item_id"].as_str().unwrap().to_owned()]).await;
        let done=wait_execution(&fx,id).await;
        assert_eq!(done.journal.snapshot().status,Status::Completed);
        assert_eq!(p.calls.load(SeqCst),1);
        assert!(matches!(done.journal.commands(),[ExecutionCommand::RenameFile{..}]));
        let (code,home) = admin_call(fx.app.clone(),"GET","/api/v1/overview/recent",Some(TOKEN),None).await;
        assert_eq!(code,200);
        assert_eq!(home["organizing"][0]["id"],id.to_string());
        assert_eq!(home["organizing"][0]["status"],"COMPLETED");
        assert_eq!(home["organizing"][0]["rule"],"rename");
        assert_eq!(p.calls.load(SeqCst),1);
        assert_eq!(fx.storage.dirs.lock().unwrap()["10"][0].name,name);
        assert_eq!(fx.storage.dirs.lock().unwrap()["10"][1].name,"unselected.mp4");
        let ids=sync_request_ids(&pool,id).await;
        assert_eq!(ids.len(),1);
        assert_eq!(handoffs::get(&pool,ids[0]).await.unwrap().unwrap().status,HandoffStatus::NoMatch);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_in_place_updates_owned_root_files_once() {
    event_cases::with_event_database(|pool| async move {
        let (fx,wire)=fixture_with(&pool,|w| Box::pin(mount_instant_flow(w))).await;
        suspend_periodic_for_test(&fx.app).await;
        crate::organizer_cases::chains(&fx);
        let account=create_account(&fx.app,"in-place").await;
        let (code,rule)=admin_call(fx.app.clone(),"POST","/api/v1/organizer/rules",Some(TOKEN),Some(json!({
            "manual":true,"name":"rename","account_id":account.to_string(),"target_dir_id":"20","target_dir_path":"/Archive","config":{"cleanup_mode":"DELETE"}
        }))).await;
        assert_eq!(code,201,"{rule}");
        let p=provider(&fx,&wire,Fault::None,0,Arc::new(AtomicBool::new(false)),0).await;
        enable_live(&fx,true).await;
        let uri=format!("/api/v1/organizer/rules/{}/selection",rule["id"].as_str().unwrap());
        let selection=json!({"rename_only":true,"account_id":account.to_string(),"rule_hash":rule["rule_hash"],"parent_id":"20","parent_path":"/Archive","ids":["100","101"]});
        let preview=||admin_call(fx.app.clone(),"POST",&uri,Some(TOKEN),Some(selection.clone()));
        let task=archive_task(&fx,account).await;
        let mut sub=hashed("101","ABP-123-ch.srt");
        sub.size=3;
        sub.sha1=Some("a9993e364706816aba3e25717850c26c9cd0d89d".into());
        let download=wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET")).respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(b"abc")).mount(&download).await;
        fx.storage.default_download(Box::leak(format!("{}/subtitle",download.uri()).into_boxed_str()),Some(7200));
        set_dir(&fx.storage,"20",vec![hashed("100","ABP-123-ch.mp4"),sub]);
        let (code,result)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/sync-tasks/{}/run",task.id()),Some(TOKEN),Some(json!({"mode":"FULL","directory":"/"}))).await;
        assert_eq!(code,202,"{result}");
        let initial:Uuid=sqlx::query_scalar("SELECT id FROM library_requests WHERE source='manual'").fetch_one(&pool).await.unwrap();
        dispatch_for_test(&fx.app,initial).await.unwrap();
        wait_runs(&pool,task.id(),1).await;
        settle(&fx).await;
        let root=std::path::PathBuf::from(fx.root()).join("archive-sync");
        let old=root.join("ABP-123-ch.strm");
        let content=std::fs::read(&old).unwrap();
        assert_eq!(std::fs::read(root.join("ABP-123-ch.srt")).unwrap(),b"abc");
        let (status,plan)=preview().await;
        assert_eq!(status,200,"{plan}");
        assert_eq!(plan["items"][0]["files"].as_array().unwrap().len(),2,"{plan}");
        let id=start_live(&fx,Uuid::parse_str(plan["run_id"].as_str().unwrap()).unwrap(),plan["plan_hash"].as_str().unwrap(),vec![plan["items"][0]["item_id"].as_str().unwrap().to_owned()]).await;
        let done=wait_execution(&fx,id).await;
        assert_eq!(done.journal.snapshot().status,Status::Completed);
        assert_eq!(p.calls.load(SeqCst),2);
        let ids=sync_request_ids(&pool,id).await;
        assert_eq!(ids.len(),1);
        dispatch_for_test(&fx.app,ids[0]).await.unwrap();
        settle(&fx).await;
        let result:(String,String,Option<String>)=sqlx::query_as("SELECT scope_kind,status,issue FROM library_requests WHERE id=$1").bind(ids[0]).fetch_one(&pool).await.unwrap();
        assert_eq!(result,("directory".into(),"succeeded".into(),None));
        for file in plan["items"][0]["files"].as_array().unwrap(){
            let mut path=root.join(file["target_name"].as_str().unwrap());
            if file["subtitle"]==true {assert_eq!(std::fs::read(path).unwrap(),b"abc");} else {
                path.set_extension("strm"); assert_eq!(std::fs::read(path).unwrap(),content);
            }
        }
        assert!(!old.exists() && !root.join("ABP-123-ch.srt").exists());
        let file="100".to_string();
        let fact=done.journal.expected(false).unwrap().remove(&file).unwrap();
        let hint=json!({"id":"123","file_id":file,"is_dir":false,"parent_id":"20","kind":24,
            "name":fact.name,"size":fact.size_bytes,"sha1":fact.sha1,
            "updated":(time::OffsetDateTime::now_utc().unix_timestamp()-10).to_string()});
        use vane_db::repos::events;
        let revision=vane_server::library::revision_for_test(&fx.app);
        let encrypted = fx
            .app
            .key
            .seal(
                b"UID=42_A1; CID=fixture; SEID=fixture; KID=fixture",
                &vane_core::crypto::RowAad::EventCookie(account),
            )
            .unwrap();
        events::save_cookie(&pool, account, &encrypted)
            .await
            .unwrap();
        let task_id = task.id();
        let submit = |value: serde_json::Value| {
            let file = file.clone();
            let pool = pool.clone();
            async move {
                assert!(
                    events::commit_snapshot(&pool, account, 1, &json!([value]), &[(file, value)])
                        .await
                        .unwrap()
                );
                events::jobs(&pool, task_id).await.unwrap()
            }
        };
        let jobs=submit(hint.clone()).await;
        assert_eq!(events::organizer_coverage(&pool,account,&revision,&jobs).await.unwrap().len(),1);
        let mut later=hint;
        later["name"]=json!("later.mp4");
        let jobs=submit(later).await;
        assert!(events::organizer_coverage(&pool,account,&revision,&jobs).await.unwrap().is_empty());
        assert!(events::jobs(&pool,task.id()).await.unwrap()[0].pending);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_in_place_renames_directory_without_touching_descendants() {
    event_cases::with_event_database(|pool| async move {
        let (fx,wire)=fixture_with(&pool,|w| Box::pin(mount_instant_flow(w))).await;
        suspend_periodic_for_test(&fx.app).await;
        crate::organizer_cases::chains(&fx);
        let account=create_account(&fx.app,"in-place").await;
        let (code,rule)=admin_call(fx.app.clone(),"POST","/api/v1/organizer/rules",Some(TOKEN),Some(json!({
            "manual":true,"name":"rename","account_id":account.to_string(),"target_dir_id":"20","target_dir_path":"/Archive","config":{"cleanup_mode":"DELETE"}
        }))).await;
        assert_eq!(code,201,"{rule}");
        let p=provider(&fx,&wire,Fault::None,0,Arc::new(AtomicBool::new(false)),0).await;
        enable_live(&fx,true).await;
        let uri=format!("/api/v1/organizer/rules/{}/selection",rule["id"].as_str().unwrap());
        let selection=json!({"rename_only":true,"account_id":account.to_string(),"rule_hash":rule["rule_hash"],"parent_id":"20","parent_path":"/Archive","ids":["50"]});
        let preview=||admin_call(fx.app.clone(),"POST",&uri,Some(TOKEN),Some(selection.clone()));
        let task=archive_task(&fx,account).await;
        let dir=|id,name:&str|SimpleEntry{id,name:name.into(),is_dir:true,size:0,pc:None,sha1:None};
        set_dir(&fx.storage,"20",vec![dir("50","ABP-123-ch")]);
        set_dir(&fx.storage,"50",vec![dir("51","Nested")]);
        set_dir(&fx.storage,"51",vec![hashed("100","original.mp4")]);
        let chain=|folder:&str|{
            let mut nodes=fx.storage.ancestors.lock().unwrap();
            let nodes=nodes.as_mut().unwrap();
            nodes.retain(|(id,_)|id!="50" && id!="51");
            let mut path=vec![("0".to_string(),String::new()),("20".to_string(),"Archive".into()),("50".to_string(),folder.into())];
            nodes.push(("50".into(),path.clone()));
            path.push(("51".into(),"Nested".into()));
            nodes.push(("51".into(),path));
        };
        chain("ABP-123-ch");
        let (code,result)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/sync-tasks/{}/run",task.id()),Some(TOKEN),Some(json!({"mode":"FULL","directory":"/"}))).await;
        assert_eq!(code,202,"{result}");
        let initial:Uuid=sqlx::query_scalar("SELECT id FROM library_requests WHERE source='manual'").fetch_one(&pool).await.unwrap();
        dispatch_for_test(&fx.app,initial).await.unwrap();
        wait_runs(&pool,task.id(),1).await;
        settle(&fx).await;
        let root=std::path::PathBuf::from(fx.root()).join("archive-sync");
        let old=root.join("ABP-123-ch/Nested/original.strm");
        let content=std::fs::read(&old).unwrap();
        let note=old.with_extension("txt");
        std::fs::write(&note,b"owned by user").unwrap();
        let (status,plan)=preview().await;
        assert_eq!(status,200,"{plan}");
        let name=plan["items"][0]["folder_name"].as_str().unwrap();
        assert_eq!(plan["items"][0]["files"],json!([]));
        let id=start_live(&fx,Uuid::parse_str(plan["run_id"].as_str().unwrap()).unwrap(),plan["plan_hash"].as_str().unwrap(),vec![plan["items"][0]["item_id"].as_str().unwrap().to_owned()]).await;
        let done=wait_execution(&fx,id).await;
        assert_eq!(done.journal.snapshot().status,Status::Completed);
        assert_eq!(p.calls.load(SeqCst),1);
        chain(name);
        let ids=sync_request_ids(&pool,id).await;
        assert_eq!(ids.len(),1);
        dispatch_for_test(&fx.app,ids[0]).await.unwrap();
        settle(&fx).await;
        let result:(String,String,Option<String>)=sqlx::query_as("SELECT scope_kind,status,issue FROM library_requests WHERE id=$1").bind(ids[0]).fetch_one(&pool).await.unwrap();
        assert_eq!(result,("subtree".into(),"succeeded".into(),None));
        assert_eq!(std::fs::read(root.join(name).join("Nested/original.strm")).unwrap(),content);
        assert!(!old.exists());
        assert_eq!(std::fs::read(&note).unwrap(),b"owned by user");
        let file="50".to_string();
        let hint=json!({"id":"123","file_id":file,"is_dir":true,"parent_id":"20","kind":20,"name":name,
            "updated":(time::OffsetDateTime::now_utc().unix_timestamp()-10).to_string()});
        use vane_db::repos::events;
        let revision=vane_server::library::revision_for_test(&fx.app);
        let encrypted = fx
            .app
            .key
            .seal(
                b"UID=42_A1; CID=fixture; SEID=fixture; KID=fixture",
                &vane_core::crypto::RowAad::EventCookie(account),
            )
            .unwrap();
        events::save_cookie(&pool, account, &encrypted)
            .await
            .unwrap();
        let task_id = task.id();
        let submit = |value: serde_json::Value| {
            let file = file.clone();
            let pool = pool.clone();
            async move {
                assert!(
                    events::commit_snapshot(&pool, account, 1, &json!([value]), &[(file, value)])
                        .await
                        .unwrap()
                );
                events::jobs(&pool, task_id).await.unwrap()
            }
        };
        let jobs=submit(hint.clone()).await;
        assert_eq!(events::organizer_coverage(&pool,account,&revision,&jobs).await.unwrap().len(),1);
        let mut later=hint;
        later["name"]=json!("later.mp4");
        let jobs=submit(later).await;
        assert!(events::organizer_coverage(&pool,account,&revision,&jobs).await.unwrap().is_empty());
        assert!(events::jobs(&pool,task.id()).await.unwrap()[0].pending);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_in_place_recovers_lost_reply_without_a_default_target() {
    event_cases::with_event_database(|pool| async move {
        let (fx,wire)=fixture_with(&pool,|w| Box::pin(mount_instant_flow(w))).await;
        suspend_periodic_for_test(&fx.app).await;
        crate::organizer_cases::chains(&fx);
        let account=create_account(&fx.app,"in-place").await;
        let (code,rule)=admin_call(fx.app.clone(),"POST","/api/v1/organizer/rules",Some(TOKEN),Some(json!({
            "manual":true,"name":"rename","account_id":account.to_string(),"config":{"cleanup_mode":"DELETE"}
        }))).await;
        assert_eq!(code,201,"{rule}");
        let p=provider(&fx,&wire,Fault::LostReply,1,Arc::new(AtomicBool::new(false)),0).await;
        enable_live(&fx,true).await;
        let uri=format!("/api/v1/organizer/rules/{}/selection",rule["id"].as_str().unwrap());
        let selection=json!({"rename_only":true,"account_id":account.to_string(),"rule_hash":rule["rule_hash"],"parent_id":"10","parent_path":"/Inbox","ids":["100"]});
        let preview=||admin_call(fx.app.clone(),"POST",&uri,Some(TOKEN),Some(selection.clone()));
        set_dir(&fx.storage,"10",vec![hashed("100","ABP-123-ch.mp4"),hashed("101","unselected.mp4")]);
        let mut missing=selection.clone();
        missing["rename_only"]=json!(false);
        let (code,_)=admin_call(fx.app.clone(),"POST",&uri,Some(TOKEN),Some(missing)).await;
        assert!((400..500).contains(&code));
        let (status,plan)=preview().await;
        assert_eq!(status,200,"{plan}");
        let id=start_live(&fx,Uuid::parse_str(plan["run_id"].as_str().unwrap()).unwrap(),plan["plan_hash"].as_str().unwrap(),vec![plan["items"][0]["item_id"].as_str().unwrap().to_owned()]).await;
        let done=wait_execution(&fx,id).await;
        assert_eq!(done.journal.snapshot().status,Status::NeedsReview);
        assert_eq!(done.journal.snapshot().steps[0].status,StepStatus::InFlight);
        assert!(sync_request_ids(&pool,id).await.is_empty());
        assert_eq!(p.calls.load(SeqCst),1);
        let (status,_) = admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/executions/{id}/resume"),Some(TOKEN),Some(json!({}))).await;
        assert_eq!(status,202);
        assert_eq!(wait_execution(&fx,id).await.journal.snapshot().status,Status::Completed);
        assert_eq!(p.calls.load(SeqCst),1);
        assert_eq!(sync_request_ids(&pool,id).await.len(),1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
