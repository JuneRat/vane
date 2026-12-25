use super::*;
use vane_core::ids::{AccountId, SyncRunId};
use vane_db::repos::events as queue;
use vane_library::{
    Binding, Error, Issue,
    events::{Batch, Member, Store as EventStore},
};

async fn source(fx: &Fixture, task: TaskId) -> Binding {
    let binding = repo::binding(
        &fx.app.pool,
        task.as_uuid(),
        vane_server::library::revision_for_test(&fx.app),
    )
    .await
    .unwrap()
    .0;
    let account = AccountId::from_uuid(binding.account_id);
    let cookie = fx
        .app
        .key
        .seal(
            b"UID=42_A1; CID=c; SEID=s; KID=k",
            &vane_core::crypto::RowAad::EventCookie(account),
        )
        .unwrap();
    queue::save_cookie(&fx.app.pool, account, &cookie)
        .await
        .unwrap();
    binding
}
async fn hints(pool: &PgPool, binding: &Binding, ids: &[String]) {
    let account = AccountId::from_uuid(binding.account_id);
    let generation = queue::source(pool, account)
        .await
        .unwrap()
        .unwrap()
        .generation;
    let hints = ids
        .iter()
        .map(|id| {
            (
                id.clone(),
                serde_json::json!({"file_id":id,"parent_id":"0","is_dir":false}),
            )
        })
        .collect::<Vec<_>>();
    assert!(
        queue::commit_partial(pool, account, generation, &serde_json::json!([]), &hints)
            .await
            .unwrap()
    );
    sqlx::query(
        "UPDATE task_event_jobs SET observed_at=now()-interval '16 seconds' WHERE task_id=$1",
    )
    .bind(binding.task_id)
    .execute(pool)
    .await
    .unwrap();
}
async fn selection(pool: &PgPool, binding: &Binding, directory: &str) -> Batch {
    let account = AccountId::from_uuid(binding.account_id);
    let generation = queue::source(pool, account)
        .await
        .unwrap()
        .unwrap()
        .generation;
    let jobs = queue::due_jobs(pool, account).await.unwrap();
    Batch::new(
        generation,
        jobs.into_iter()
            .map(|j| {
                Member::new(
                    j.id,
                    j.generation,
                    j.file_id,
                    directory.to_owned(),
                    false,
                    false,
                    false,
                )
                .unwrap()
            })
            .collect(),
    )
    .unwrap()
}
async fn claim_count(pool: &PgPool, id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM task_event_jobs WHERE library_request_id=$1 AND run_generation IS NOT NULL").bind(id).fetch_one(pool).await.unwrap()
}

#[tokio::test]
#[ignore]
async fn event_duplicate_admissions_replay_original_membership_and_positions() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let binding = source(&fx, task).await;
        hints(
            &pool,
            &binding,
            &["9223372036854775800".into(), "102".into()],
        )
        .await;
        let batch = selection(&pool, &binding, "10").await;
        let mut workers = Vec::new();
        for _ in 0..8 {
            let (store, binding, batch) = (PgStore(pool.clone()), binding.clone(), batch.clone());
            workers.push(tokio::spawn(async move {
                store.accept_events(&binding, &batch).await.unwrap()
            }));
        }
        let mut ids = Vec::new();
        for w in workers {
            ids.push(w.await.unwrap().id());
        }
        assert!(ids.iter().all(|id| *id == ids[0]));
        let changed = Batch::new(
            1,
            batch
                .members()
                .iter()
                .map(|m| {
                    Member::new(
                        m.job_id(),
                        m.generation(),
                        m.file_id().into(),
                        "20".into(),
                        true,
                        false,
                        true,
                    )
                    .unwrap()
                })
                .collect(),
        )
        .unwrap();
        let q = PgStore(pool.clone())
            .accept_events(&binding, &changed)
            .await
            .unwrap();
        assert_eq!(q.events(), Some(&batch));
        assert_eq!(claim_count(&pool, q.id()).await, 2);
        // Already admitted work and receipts survive Cookie generation changes.
        queue::set_enabled(&pool, AccountId::from_uuid(binding.account_id), false)
            .await
            .unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .accept_events(&binding, &batch)
                .await
                .unwrap()
                .id(),
            q.id()
        );
        wait_state(&fx.app, q.id(), State::Succeeded).await;
        assert_eq!(claim_count(&pool, q.id()).await, 0);
        let (_, view) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/sync-tasks/{task}/library-requests/{}", q.id()),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(view["request"]["source"], "event_batch");
        assert_eq!(view["request"]["scope"], "selection");
        assert!(
            view["request"]["events"]["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["file_id"] == "9223372036854775800")
        );
        assert_eq!(repo::verify_restore(&pool).await.unwrap(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn event_admission_rolls_back_partial_claims_and_rejects_stale_generations() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,_,_)=setup(&pool).await;
        let binding=source(&fx,task).await;
        hints(&pool,&binding,&["101".into(),"102".into()]).await;
        let batch=selection(&pool,&binding,"10").await;
        sqlx::query("CREATE FUNCTION fail_event_claim() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.library_request_id IS NOT NULL THEN RAISE EXCEPTION 'injected claim failure'; END IF; RETURN NEW; END $$").execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER fail_claim BEFORE UPDATE ON task_event_jobs FOR EACH ROW EXECUTE FUNCTION fail_event_claim()").execute(&pool).await.unwrap();
        assert_eq!(PgStore(pool.clone()).accept_events(&binding,&batch).await.unwrap_err(),Error::Unavailable);
        assert!(repo::page(&pool,binding.task_id,None).await.unwrap().is_empty());
        sqlx::query("DROP TRIGGER fail_claim ON task_event_jobs").execute(&pool).await.unwrap();
        // A newer observation wins even after current-object resolution has finished.
        let last=batch.members().last().unwrap().file_id().to_owned();
        hints(&pool,&binding,&[last]).await;
        assert_eq!(PgStore(pool.clone()).accept_events(&binding,&batch).await.unwrap_err(),Error::Changed);
        assert!(repo::page(&pool,binding.task_id,None).await.unwrap().is_empty());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM task_event_jobs WHERE run_generation IS NOT NULL").fetch_one(&pool).await.unwrap(),0);
        let fresh=selection(&pool,&binding,"10").await;
        queue::set_enabled(&pool,AccountId::from_uuid(binding.account_id),true).await.unwrap();
        assert_eq!(PgStore(pool.clone()).accept_events(&binding,&fresh).await.unwrap_err(),Error::Changed);
        let fresh=selection(&pool,&binding,"10").await;
        sqlx::query("INSERT INTO recovery_admission(singleton,held) VALUES(true,true)").execute(&pool).await.unwrap();
        assert_eq!(PgStore(pool.clone()).accept_events(&binding,&fresh).await.unwrap_err(),Error::Changed);
        sqlx::query("DELETE FROM recovery_admission").execute(&pool).await.unwrap();
        let q=PgStore(pool.clone()).accept_events(&binding,&fresh).await.unwrap();
        assert_eq!(claim_count(&pool,q.id()).await,2);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_capacity_cooldown_and_restart_retain_exact_selection_and_run() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,_,_)=setup(&pool).await;
        let binding=source(&fx,task).await;
        hints(&pool,&binding,&["101".into()]).await;
        let batch=selection(&pool,&binding,"10").await;
        let q=PgStore(pool.clone()).accept_events(&binding,&batch).await.unwrap();
        let first=fx.app.engine.capacity.try_acquire().unwrap();
        let second=fx.app.engine.capacity.try_acquire().unwrap();
        dispatch_for_test(&fx.app,q.id()).await.unwrap();
        assert_eq!(PgStore(pool.clone()).get(q.id()).await.unwrap().unwrap().issue(),Some(Issue::Capacity));
        assert_eq!(claim_count(&pool,q.id()).await,1);
        drop(first);drop(second);
        sqlx::query("INSERT INTO account_quota_states(account_id,sync_cooldown_until) VALUES($1,now()+interval '1 hour') ON CONFLICT(account_id) DO UPDATE SET sync_cooldown_until=excluded.sync_cooldown_until").bind(binding.account_id).execute(&pool).await.unwrap();
        dispatch_for_test(&fx.app,q.id()).await.unwrap();
        assert_eq!(PgStore(pool.clone()).get(q.id()).await.unwrap().unwrap().issue(),Some(Issue::RateLimited));
        sqlx::query("UPDATE account_quota_states SET sync_cooldown_until=NULL WHERE account_id=$1").bind(binding.account_id).execute(&pool).await.unwrap();
        let run=sync_runs::start_event_request(&pool,&q).await.unwrap();
        repo::verify_restore(&pool).await.unwrap();
        // Allocation exists, association/launch did not happen. Startup pauses the owned run.
        vane_library_adapter::reconcile_startup(&pool,&vane_db::PgLockManager::new(&pool),"event restart").await.unwrap();
        wait_state(&fx.app,q.id(),State::Succeeded).await;
        let runs=sync_runs::list_for_task(&pool,task,10).await.unwrap();
        assert_eq!(runs.len(),1);
        assert_eq!(runs[0].id,run.id.as_uuid());
        assert_eq!(runs[0].id,q.id());
        assert_eq!(runs[0].mode,"EVENT");
        assert_eq!(runs[0].scope_kind,"selection");
        assert_eq!(queue::counts(&pool,AccountId::from_uuid(binding.account_id)).await.unwrap(),(0,0));
        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm",fx.root())).exists());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_settlement_crash_keeps_newer_hints_and_coverage_gaps() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,_,_)=setup(&pool).await;
        let binding=source(&fx,task).await;
        hints(&pool,&binding,&["101".into()]).await;
        let batch=selection(&pool,&binding,"10").await;
        let q=PgStore(pool.clone()).accept_events(&binding,&batch).await.unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run)=fx.app.engine.try_reserve_library_request(&q).await.unwrap() else { panic!() };
        repo::bind_run(&pool,&q).await.unwrap();
        run.run().await.unwrap();
        hints(&pool,&binding,&["101".into()]).await;
        sqlx::query("UPDATE account_event_sources SET coverage_gap=true WHERE account_id=$1").bind(binding.account_id).execute(&pool).await.unwrap();
        sqlx::query("CREATE FUNCTION fail_event_settlement() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF OLD.run_generation IS NOT NULL AND NEW.run_generation IS NULL THEN RAISE EXCEPTION 'injected settlement failure'; END IF; RETURN NEW; END $$").execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER fail_settlement BEFORE UPDATE ON task_event_jobs FOR EACH ROW EXECUTE FUNCTION fail_event_settlement()").execute(&pool).await.unwrap();
        assert!(dispatch_for_test(&fx.app,q.id()).await.is_err());
        assert_eq!(PgStore(pool.clone()).get(q.id()).await.unwrap().unwrap().state(),State::Waiting);
        assert_eq!(claim_count(&pool,q.id()).await,1);
        sqlx::query("DROP TRIGGER fail_settlement ON task_event_jobs").execute(&pool).await.unwrap();
        wait_state(&fx.app,q.id(),State::Succeeded).await;
        let job=queue::job(&pool,task,batch.members()[0].job_id()).await.unwrap().unwrap();
        assert_eq!(job.generation,2);
        assert!(job.pending);
        assert!(!job.needs_review);
        assert_eq!(claim_count(&pool,q.id()).await,0);
        assert!(queue::source(&pool,AccountId::from_uuid(binding.account_id)).await.unwrap().unwrap().coverage_gap);
        let next=selection(&pool,&binding,"20").await;
        let next=PgStore(pool.clone()).accept_events(&binding,&next).await.unwrap();
        assert_ne!(q.id(),next.id());
        // Replaying settlement of the old terminal request cannot release the new claim.
        PgStore(pool.clone()).update(q.id(),State::Succeeded,None).await.unwrap();
        assert_eq!(claim_count(&pool,next.id()).await,1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_unknown_positions_are_reviewed_without_cleanup_and_retry_is_independent() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let binding = source(&fx, task).await;
        hints(&pool, &binding, &["101".into()]).await;
        let batch = selection(&pool, &binding, "10").await;
        let member = &batch.members()[0];
        let batch = Batch::new(
            1,
            vec![
                Member::new(
                    member.job_id(),
                    1,
                    "101".into(),
                    "10".into(),
                    false,
                    true,
                    true,
                )
                .unwrap(),
            ],
        )
        .unwrap();
        let q = PgStore(pool.clone())
            .accept_events(&binding, &batch)
            .await
            .unwrap();
        wait_state(&fx.app, q.id(), State::NeedsReview).await;
        assert_eq!(q.actions(), vane_library::Actions::Upsert);
        assert_eq!(
            queue::counts(&pool, AccountId::from_uuid(binding.account_id))
                .await
                .unwrap(),
            (0, 1)
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_observations")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        queue::retry(&pool, task, member.job_id()).await.unwrap();
        assert_eq!(
            queue::due_jobs(&pool, AccountId::from_uuid(binding.account_id))
                .await
                .unwrap()
                .len(),
            1
        );
        repo::cancel(&pool, q.id()).await.unwrap();
        wait_state(&fx.app, q.id(), State::Cancelled).await;
        assert_eq!(
            queue::counts(&pool, AccountId::from_uuid(binding.account_id))
                .await
                .unwrap(),
            (1, 0)
        );
        assert_eq!(
            queue::due_jobs(&pool, AccountId::from_uuid(binding.account_id))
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
async fn event_busy_legacy_run_is_not_adopted_and_unallocated_cancel_settles_members() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let binding = source(&fx, task).await;
        let old = sync_runs::start_with_checkpoint(
            &pool,
            task,
            SyncRunMode::Event,
            0,
            0,
            Some(&serde_json::json!({"requests":[{"directory_id":"20","recursive":false}]})),
        )
        .await
        .unwrap();
        sync_runs::set_status(&pool, old.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        hints(&pool, &binding, &["101".into()]).await;
        let batch = selection(&pool, &binding, "10").await;
        let q = PgStore(pool.clone())
            .accept_events(&binding, &batch)
            .await
            .unwrap();
        dispatch_for_test(&fx.app, q.id()).await.unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .get(q.id())
                .await
                .unwrap()
                .unwrap()
                .issue(),
            Some(Issue::Busy)
        );
        repo::cancel(&pool, q.id()).await.unwrap();
        wait_state(&fx.app, q.id(), State::Cancelled).await;
        assert!(
            sync_runs::get(&pool, SyncRunId::from_uuid(q.id()))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            sync_runs::get(&pool, old.id).await.unwrap().unwrap().status,
            "PAUSED_COOLDOWN"
        );
        assert_eq!(claim_count(&pool, q.id()).await, 0);
        assert_eq!(
            queue::counts(&pool, AccountId::from_uuid(binding.account_id))
                .await
                .unwrap(),
            (0, 1)
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn event_overflow_remains_pending_and_restore_rejects_invalid_membership() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,_,_)=setup(&pool).await;
        let binding=source(&fx,task).await;
        hints(&pool,&binding,&(101..166).map(|n|n.to_string()).collect::<Vec<_>>()).await;
        let batch=selection(&pool,&binding,"20").await;
        assert_eq!(batch.members().len(),64);
        let q=PgStore(pool.clone()).accept_events(&binding,&batch).await.unwrap();
        repo::verify_restore(&pool).await.unwrap();
        sqlx::query("UPDATE task_event_jobs SET run_generation=999 WHERE id=$1").bind(batch.members()[0].job_id()).execute(&pool).await.unwrap();
        assert!(repo::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE task_event_jobs SET run_generation=1 WHERE id=$1").bind(batch.members()[0].job_id()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE library_requests SET event_batch=jsonb_set(event_batch,'{members,0,generation}','0') WHERE id=$1").bind(q.id()).execute(&pool).await.unwrap();
        assert!(repo::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE library_requests SET event_batch=$2 WHERE id=$1").bind(q.id()).bind(serde_json::to_value(&batch).unwrap()).execute(&pool).await.unwrap();
        wait_state(&fx.app,q.id(),State::Succeeded).await;
        assert_eq!(queue::counts(&pool,AccountId::from_uuid(binding.account_id)).await.unwrap(),(1,0));
        let remaining=selection(&pool,&binding,"20").await;
        assert_eq!(remaining.members().len(),1);
        let second=PgStore(pool.clone()).accept_events(&binding,&remaining).await.unwrap();
        wait_state(&fx.app,second.id(),State::Succeeded).await;
        assert_eq!(queue::counts(&pool,AccountId::from_uuid(binding.account_id)).await.unwrap(),(0,0));
        // Queue retention may remove acknowledged jobs; the request still carries its audit.
        sqlx::query("UPDATE task_event_jobs SET updated_at=now()-interval '8 days'").execute(&pool).await.unwrap();
        queue::cleanup(&pool).await.unwrap();
        assert_eq!(repo::verify_restore(&pool).await.unwrap(),2);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_admission_rechecks_configuration_after_waiting_for_locks() {
    for change in ["enabled=false", "fsync_files=NOT fsync_files"] {
        event_cases::with_event_database(move |pool|async move {
            let (fx,task,_,_)=setup(&pool).await;
            let binding=source(&fx,task).await;
            hints(&pool,&binding,&["101".into()]).await;
            let batch=selection(&pool,&binding,"10").await;
            let mut edit=pool.begin().await.unwrap();
            let pid:i32=sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *edit).await.unwrap();
            sqlx::query(&format!("UPDATE sync_tasks SET {change} WHERE id=$1")).bind(task.as_uuid()).execute(&mut *edit).await.unwrap();
            let store=PgStore(pool.clone());
            let accepting=tokio::spawn(async move {store.accept_events(&binding,&batch).await});
            assert!(until(||async {sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))").bind(pid).fetch_one(&pool).await.unwrap()},Duration::from_secs(5)).await);
            edit.commit().await.unwrap();
            assert_eq!(accepting.await.unwrap().unwrap_err(),Error::Changed);
            assert!(repo::page(&pool,task.as_uuid(),None).await.unwrap().is_empty());
            fx.app.shutdown(Duration::from_secs(1)).await;
        }).await;
    }
}

#[tokio::test]
#[ignore]
async fn event_cancellation_waits_for_owned_run_and_preserves_later_hint() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let binding = source(&fx, task).await;
        hints(&pool, &binding, &["101".into()]).await;
        let batch = selection(&pool, &binding, "10").await;
        let q = PgStore(pool.clone())
            .accept_events(&binding, &batch)
            .await
            .unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run) =
            fx.app.engine.try_reserve_library_request(&q).await.unwrap()
        else {
            panic!()
        };
        repo::bind_run(&pool, &q).await.unwrap();
        PgStore(pool.clone())
            .update(q.id(), State::Running, None)
            .await
            .unwrap();
        hints(&pool, &binding, &["101".into()]).await;
        repo::cancel(&pool, q.id()).await.unwrap();
        dispatch_for_test(&fx.app, q.id()).await.unwrap();
        assert_eq!(
            PgStore(pool.clone())
                .get(q.id())
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Running
        );
        assert_eq!(claim_count(&pool, q.id()).await, 1);
        run.run().await.unwrap();
        wait_state(&fx.app, q.id(), State::Cancelled).await;
        assert_eq!(claim_count(&pool, q.id()).await, 0);
        let job = queue::job(&pool, task, batch.members()[0].job_id())
            .await
            .unwrap()
            .unwrap();
        assert!(job.pending);
        assert!(!job.needs_review);
        assert_eq!(job.generation, 2);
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
async fn event_directory_selection_keeps_subtrees_but_never_expands_root_recursively() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let binding = source(&fx, task).await;
        hints(&pool, &binding, &["0".into(), "10".into()]).await;
        let seed = selection(&pool, &binding, "0").await;
        let batch = Batch::new(
            1,
            seed.members()
                .iter()
                .map(|m| {
                    Member::new(
                        m.job_id(),
                        m.generation(),
                        m.file_id().into(),
                        m.file_id().into(),
                        true,
                        false,
                        false,
                    )
                    .unwrap()
                })
                .collect(),
        )
        .unwrap();
        let q = PgStore(pool.clone())
            .accept_events(&binding, &batch)
            .await
            .unwrap();
        wait_state(&fx.app, q.id(), State::NeedsReview).await;
        let runs = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
        assert_eq!(runs[0].stats["truncated_dirs"], 1);
        assert_eq!(runs[0].stats["event_hints"], 2);
        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        // Root itself is shallow; the unselected Other directory is not visited.
        assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), 2);
        assert!(
            queue::jobs(&pool, task)
                .await
                .unwrap()
                .iter()
                .all(|j| j.needs_review
                    && j.issue_code.as_deref()
                        == Some(vane_library::enums::EventIssue::Bound.as_str()))
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn event_mixed_batch_reviews_only_the_unknown_members_in_a_shared_directory() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        // A sibling of the task root is confirmed outside for all 44 hints.
        sqlx::query(
            "UPDATE sync_tasks SET remote_root_id='20',remote_root_path='/Other' WHERE id=$1",
        )
        .bind(task.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let binding = source(&fx, task).await;
        let files: Vec<_> = (101..145).map(|id| id.to_string()).collect();
        hints(&pool, &binding, &files).await;
        let seed = selection(&pool, &binding, "10").await;
        assert_eq!(seed.members().len(), 44);
        let members = seed
            .members()
            .iter()
            .map(|m| {
                Member::new(
                    m.job_id(),
                    m.generation(),
                    m.file_id().into(),
                    "10".into(),
                    false,
                    m.file_id() >= "133",
                    false,
                )
                .unwrap()
            })
            .collect();
        let batch = Batch::new(1, members).unwrap();
        let q = PgStore(pool.clone())
            .accept_events(&binding, &batch)
            .await
            .unwrap();
        wait_state(&fx.app, q.id(), State::NeedsReview).await;
        assert_eq!(claim_count(&pool, q.id()).await, 0);
        let run = sync_runs::get(&pool, SyncRunId::from_uuid(q.id()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            run.stats["event_outside_directories"],
            serde_json::json!(["10"])
        );
        assert_eq!(run.stats["directory_requests"], 0);
        let reviewed = queue::jobs(&pool, task).await.unwrap();
        assert_eq!(reviewed.len(), 12);
        assert!(
            reviewed
                .iter()
                .all(|j| j.needs_review && !j.pending && j.file_id.as_str() >= "133")
        );
        let cleared: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM task_event_jobs WHERE library_request_id=$1
            AND NOT pending AND NOT needs_review AND issue_code IS NULL",
        )
        .bind(q.id())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(cleared, 32);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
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
async fn outside_deletions_require_the_same_verified_object_and_continuous_coverage() {
    event_cases::with_event_database(|pool| check_outside_deletions(pool, false)).await;
}

#[tokio::test]
#[ignore]
async fn outside_deletions_reuse_only_verified_members_of_an_incomplete_batch() {
    event_cases::with_event_database(|pool| check_outside_deletions(pool, true)).await;
}

async fn check_outside_deletions(pool: PgPool, mixed: bool) {
    let (fx, task, _, _) = setup(&pool).await;
    sqlx::query("UPDATE sync_tasks SET remote_root_id='20',remote_root_path='/Other',created_at=now()-interval '1 hour' WHERE id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
    let binding = source(&fx, task).await;
    let account = AccountId::from_uuid(binding.account_id);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let original: Vec<_> = [
        "10", "101", "102", "103", "104", "105", "106", "107", "108", "109", "110", "111", "112",
    ]
    .into_iter()
    .map(|id| {
        (
            id.to_owned(),
            serde_json::json!({
                "id":format!("1{id}"),"kind":if id=="10"{17}else{2},
                "file_id":id,"parent_id":if id=="10"{"0"}else{"10"},
                "is_dir":id=="10","name":id,"sha1":"a".repeat(40),"size":"42",
                "updated":(now-60).to_string()
            }),
        )
    })
    .collect();
    let snapshot = serde_json::json!(original.iter().map(|(_, h)| h).collect::<Vec<_>>());
    queue::commit_snapshot(&pool, account, 1, &snapshot, &original)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE task_event_jobs SET observed_at=now()-interval '16 seconds' WHERE task_id=$1",
    )
    .bind(task.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let seed = selection(&pool, &binding, "10").await;
    let members = seed
        .members()
        .iter()
        .map(|m| {
            Member::new(
                m.job_id(),
                m.generation(),
                m.file_id().into(),
                "10".into(),
                m.file_id() == "10",
                mixed && m.file_id() == "102", // unresolved position
                mixed && m.file_id() == "103", // previously managed
            )
            .unwrap()
        })
        .collect();
    let q = PgStore(pool.clone())
        .accept_events(&binding, &Batch::new(1, members).unwrap())
        .await
        .unwrap();
    let expected = if mixed {
        State::NeedsReview
    } else {
        State::Succeeded
    };
    wait_state(&fx.app, q.id(), expected).await;
    // The deletion must postdate the completed run, at 115's second precision.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let deleted = time::OffsetDateTime::now_utc().unix_timestamp().to_string();
    let mut changes = original.clone();
    for (id, h) in &mut changes {
        h["id"] = format!("2{id}").into();
        h["kind"] = 22.into();
        h["parent_id"] = "0".into();
        h["updated"] = deleted.clone().into();
    }
    if mixed {
        // All members share an outside directory. Only the first two have
        // independently verified positions and no prior ownership.
        let live = serde_json::json!(changes.iter().take(4).map(|(_, h)| h).collect::<Vec<_>>());
        queue::commit_snapshot(&pool, account, 1, &live, &changes[..4])
            .await
            .unwrap();
        let states: Vec<(String, bool, bool)> = sqlx::query_as(
            "SELECT file_id, pending, needs_review FROM task_event_jobs
             WHERE task_id=$1 AND generation=2 ORDER BY file_id",
        )
        .bind(task.as_uuid())
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            states,
            [
                ("10".into(), false, false),
                ("101".into(), false, false),
                ("102".into(), false, true),
                ("103".into(), false, true),
            ]
        );
        let stored = PgStore(pool.clone()).get(q.id()).await.unwrap().unwrap();
        assert_eq!(stored.state(), State::NeedsReview);
        assert_eq!(stored.issue(), Some(Issue::Incomplete));
        assert_eq!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .len(),
            1
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
        return;
    }
    changes[2].1["name"] = "different".into();
    changes[3].1["sha1"] = "b".repeat(40).into();
    changes[4].1["updated"] = (now - 90).to_string().into();
    sqlx::query("UPDATE task_event_jobs SET generation=generation+1 WHERE file_id='105'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO library_coverage(task_id,directory_id,binding_generation,relative_path) VALUES($1,'106',1,'protected')")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO media_files(task_id,account_id,driver_kind,file_id,file_category,remote_rel_path,size_bytes,status) VALUES($1,$2,'OPEN115','110','VIDEO','Movie.mkv',42,'ACTIVE')")
            .bind(task.as_uuid()).bind(binding.account_id).execute(&pool).await.unwrap();
    let mut live: Vec<_> = changes[..8].iter().map(|(_, h)| h.clone()).collect();
    live.push(serde_json::json!({"kind":6,"file_id":"107","is_dir":false}));
    // 108 disappeared from the snapshot. 109 has no deletion until a gap.
    live.extend([
        original[9].1.clone(),
        changes[10].1.clone(),
        original[11].1.clone(),
        original[12].1.clone(),
    ]);
    let mut first = changes[..9].to_vec();
    first.push(changes[10].clone());
    queue::commit_snapshot(&pool, account, 1, &serde_json::json!(live), &first)
        .await
        .unwrap();
    let settled:Vec<String>=sqlx::query_scalar("SELECT file_id FROM task_event_jobs WHERE NOT pending AND NOT needs_review AND generation=2 ORDER BY file_id")
            .fetch_all(&pool).await.unwrap();
    assert_eq!(settled, ["10", "101"]);
    // A parent move can change the position without a separate file event.
    let moved = serde_json::json!({"file_id":"99","kind":6,"is_dir":true,"updated":deleted});
    queue::commit_snapshot(
        &pool,
        account,
        1,
        &serde_json::json!([changes[12].1, moved, original[9].1, original[11].1]),
        &changes[12..],
    )
    .await
    .unwrap();
    queue::commit_partial(&pool, account, 1, &serde_json::json!([]), &[])
        .await
        .unwrap();
    queue::commit_snapshot(
        &pool,
        account,
        1,
        &serde_json::json!([changes[9].1, original[11].1]),
        &changes[9..10],
    )
    .await
    .unwrap();
    assert!(queue::acknowledge_gap(&pool, account).await.unwrap());
    queue::commit_snapshot(
        &pool,
        account,
        1,
        &serde_json::json!([changes[11].1]),
        &changes[11..12],
    )
    .await
    .unwrap();
    assert_eq!(queue::jobs(&pool, task).await.unwrap().len(), 11);
    assert_eq!(
        sync_runs::list_for_task(&pool, task, 10)
            .await
            .unwrap()
            .len(),
        1
    );
    fx.app.shutdown(Duration::from_secs(1)).await;
}
