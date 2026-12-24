use super::*;
use vane_library::{Issue, Origin, schedule::Store as CronStore};
use vane_server::library::revision_for_test;

const NOW: i64 = 1_800_000_000;
async fn enable(pool: &PgPool, task: TaskId, expr: &str) {
    sqlx::query("UPDATE sync_tasks SET incremental_cron_expr=$2 WHERE id=$1")
        .bind(task.as_uuid())
        .bind(expr)
        .execute(pool)
        .await
        .unwrap();
}
async fn poll(fx: &Fixture, task: TaskId, now: i64) -> Option<vane_library::Request> {
    PgStore(fx.app.pool.clone())
        .poll(task.as_uuid(), &revision_for_test(&fx.app), now)
        .await
        .unwrap()
}
async fn cursor(pool: &PgPool, task: TaskId) -> (Uuid, i64, Option<i64>) {
    sqlx::query_as(
        "SELECT generation,advanced_at,next_due FROM library_cron_cursors WHERE task_id=$1",
    )
    .bind(task.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore]
async fn cron_idle_polls_check_cursor_math_and_restore_requires_canonical_text() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        enable(&pool, task, "* * * * *").await;
        assert!(poll(&fx, task, NOW).await.is_none());
        assert!(
            vane_db::repos::library_cron::due_tasks(&pool, NOW + 59)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            vane_db::repos::library_cron::due_tasks(&pool, NOW + 60)
                .await
                .unwrap(),
            vec![task.as_uuid()]
        );
        let initial = cursor(&pool, task).await;
        assert_eq!(initial.2, Some(NOW + 60));
        for now in [NOW - 1, NOW + 59] {
            assert!(poll(&fx, task, now).await.is_none());
            assert_eq!(cursor(&pool, task).await, initial);
        }
        // A later valid occurrence still skips the first due minute.
        sqlx::query("UPDATE library_cron_cursors SET next_due=$2 WHERE task_id=$1")
            .bind(task.as_uuid())
            .bind(NOW + 120)
            .execute(&pool)
            .await
            .unwrap();
        let result = PgStore(pool.clone())
            .poll(task.as_uuid(), &revision_for_test(&fx.app), NOW + 1)
            .await;
        assert!(matches!(result, Err(vane_library::Error::Invalid)));
        assert!(
            vane_db::repos::library_cron::verify_restore(&pool)
                .await
                .is_err()
        );
        sqlx::query(
            "UPDATE library_cron_cursors SET next_due=$2, expression='* * * * *' WHERE task_id=$1",
        )
        .bind(task.as_uuid())
        .bind(initial.2)
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            vane_db::repos::library_cron::verify_restore(&pool)
                .await
                .is_err()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn cron_duplicate_polls_restart_and_missed_intervals_share_one_identity() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        enable(&pool, task, "* * * * * *").await;
        assert!(poll(&fx, task, NOW).await.is_none());
        let mut polls = Vec::new();
        for _ in 0..8 {
            let store = PgStore(pool.clone());
            let revision = revision_for_test(&fx.app);
            polls.push(tokio::spawn(async move {
                store
                    .poll(task.as_uuid(), &revision, NOW + 3600)
                    .await
                    .unwrap()
            }));
        }
        let mut accepted = Vec::new();
        for job in polls {
            if let Some(q) = job.await.unwrap() {
                accepted.push(q);
            }
        }
        assert_eq!(accepted.len(), 1);
        let q = &accepted[0];
        assert_eq!(q.origin(), Origin::Cron);
        assert_eq!(q.cron().unwrap().due_at(), NOW + 1);
        assert_eq!(cursor(&pool, task).await.2, Some(NOW + 3601));
        assert_eq!(
            PgStore(pool.clone())
                .get(q.id())
                .await
                .unwrap()
                .unwrap()
                .key(),
            q.key()
        );
        // A restarted producer cannot create a duplicate or queue behind review.
        PgStore(pool.clone())
            .update(q.id(), State::NeedsReview, Some(Issue::Incomplete))
            .await
            .unwrap();
        assert!(poll(&fx, task, NOW + 7200).await.is_none());
        assert_eq!(cursor(&pool, task).await.2, Some(NOW + 3601));
        repo::cancel(&pool, q.id()).await.unwrap();
        wait_state(&fx.app, q.id(), State::Cancelled).await;
        let catchup = poll(&fx, task, NOW + 7200).await.unwrap();
        assert_ne!(catchup.id(), q.id());
        assert_eq!(catchup.cron().unwrap().due_at(), NOW + 3601);
        assert_eq!(cursor(&pool, task).await.2, Some(NOW + 7201));
        vane_db::repos::library_cron::verify_restore(&pool)
            .await
            .unwrap();
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn cron_generation_changes_reset_only_future_admission() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        enable(&pool, task, "* * * * * *").await;
        poll(&fx, task, NOW).await;
        let original = cursor(&pool, task).await.0;
        let q = poll(&fx, task, NOW + 1).await.unwrap();
        // Detect A -> B -> A even when no producer observed B.
        enable(&pool, task, "0 * * * * *").await;
        enable(&pool, task, "* * * * * *").await;
        assert!(poll(&fx, task, NOW + 60).await.is_none());
        assert_ne!(cursor(&pool, task).await.0, original);
        assert_eq!(cursor(&pool, task).await.2, Some(NOW + 61));
        enable(&pool, task, "").await;
        assert!(poll(&fx, task, NOW + 70).await.is_none());
        sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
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
            Some(Issue::Disabled)
        );
        assert!(poll(&fx, task, NOW + 80).await.is_none());
        // Re-enable does not retarget the already accepted request.
        sqlx::query("UPDATE sync_tasks SET enabled=true,fsync_files=NOT fsync_files WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        dispatch_for_test(&fx.app, q.id()).await.unwrap();
        let saved = PgStore(pool.clone()).get(q.id()).await.unwrap().unwrap();
        assert_eq!(saved.state(), State::NeedsReview);
        assert_eq!(saved.issue(), Some(Issue::BindingChanged));
        assert_eq!(saved.target(), q.target());
        enable(&pool, task, "* * * * * *").await;
        poll(&fx, task, NOW + 90).await;
        let before = cursor(&pool, task).await;
        sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        assert!(poll(&fx, task, NOW + 100).await.is_none());
        assert_eq!(cursor(&pool, task).await, before);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn cron_capacity_and_failed_transaction_keep_the_due_cursor() {
    event_cases::with_event_database(|pool| async move {
        let (fx,task,token,_) = setup(&pool).await;
        enable(&pool,task,"* * * * * *").await;
        poll(&fx,task,NOW).await;
        let before = cursor(&pool,task).await;
        // Fail after the request insert, at cursor advancement: neither survives.
        sqlx::query("CREATE FUNCTION reject_cron_cursor() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected cursor failure'; END $$").execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER fail_cursor BEFORE UPDATE ON library_cron_cursors FOR EACH ROW EXECUTE FUNCTION reject_cron_cursor()").execute(&pool).await.unwrap();
        assert!(PgStore(pool.clone()).poll(task.as_uuid(),&revision_for_test(&fx.app),NOW+10).await.is_err());
        assert_eq!(cursor(&pool,task).await,before);
        assert!(repo::page(&pool,task.as_uuid(),None).await.unwrap().is_empty());
        sqlx::query("DROP TRIGGER fail_cursor ON library_cron_cursors").execute(&pool).await.unwrap();
        let seed = submit(&fx,&token,"capacity-seed","Movie").await;
        sqlx::query("INSERT INTO library_requests(id,caller_id,task_id,idempotency_key,target) SELECT gen_random_uuid(),caller_id,task_id,'capacity-'||n,target FROM library_requests CROSS JOIN generate_series(1,9999) n WHERE id=$1")
            .bind(seed).execute(&pool).await.unwrap();
        assert_eq!(PgStore(pool.clone()).poll(task.as_uuid(),&revision_for_test(&fx.app),NOW+20).await.unwrap_err(),vane_library::Error::Capacity);
        assert_eq!(cursor(&pool,task).await,before);
        sqlx::query("UPDATE library_requests SET status='cancelled' WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert_eq!(poll(&fx,task,NOW+30).await.unwrap().cron().unwrap().due_at(),NOW+1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn cron_recovery_latch_blocks_cursor_and_request_admission() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        enable(&pool, task, "* * * * * *").await;
        poll(&fx, task, NOW).await;
        let before = cursor(&pool, task).await;
        sqlx::query("INSERT INTO recovery_admission(singleton,held) VALUES(true,true)")
            .execute(&pool)
            .await
            .unwrap();
        assert!(poll(&fx, task, NOW + 10).await.is_none());
        assert_eq!(cursor(&pool, task).await, before);
        assert!(
            repo::page(&pool, task.as_uuid(), None)
                .await
                .unwrap()
                .is_empty()
        );
        sqlx::query("DELETE FROM recovery_admission")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            poll(&fx, task, NOW + 20)
                .await
                .unwrap()
                .cron()
                .unwrap()
                .due_at(),
            NOW + 1
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn cron_waits_behind_legacy_run_and_cancels_without_adopting_it() {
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
        enable(&pool, task, "* * * * * *").await;
        poll(&fx, task, NOW).await;
        let q = poll(&fx, task, NOW + 1).await.unwrap();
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
        assert_eq!(
            sync_runs::get(&pool, old.id).await.unwrap().unwrap().status,
            "PAUSED_COOLDOWN"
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
async fn cron_capacity_cooldown_and_crash_resume_the_exact_owned_run() {
    event_cases::with_event_database(|pool| async move {
        let (fx,task,_,_) = setup(&pool).await;
        enable(&pool,task,"* * * * * *").await;
        poll(&fx,task,NOW).await;
        let q = poll(&fx,task,NOW+1).await.unwrap();
        let first = fx.app.engine.capacity.try_acquire().unwrap();
        let second = fx.app.engine.capacity.try_acquire().unwrap();
        dispatch_for_test(&fx.app,q.id()).await.unwrap();
        assert_eq!(PgStore(pool.clone()).get(q.id()).await.unwrap().unwrap().issue(),Some(Issue::Capacity));
        drop(first); drop(second);
        sqlx::query("INSERT INTO account_quota_states(account_id,sync_cooldown_until) VALUES($1,now()+interval '1 hour') ON CONFLICT(account_id) DO UPDATE SET sync_cooldown_until=excluded.sync_cooldown_until")
            .bind(q.target().binding.account_id).execute(&pool).await.unwrap();
        dispatch_for_test(&fx.app,q.id()).await.unwrap();
        assert_eq!(PgStore(pool.clone()).get(q.id()).await.unwrap().unwrap().issue(),Some(Issue::RateLimited));
        assert!(sqlx::query_scalar::<_,bool>("SELECT q.retry_after=s.sync_cooldown_until FROM library_requests q
            JOIN sync_tasks t ON t.id=q.task_id JOIN account_quota_states s ON s.account_id=t.account_id WHERE q.id=$1")
            .bind(q.id()).fetch_one(&pool).await.unwrap());
        sqlx::query("UPDATE account_quota_states SET sync_cooldown_until=NULL WHERE account_id=$1").bind(q.target().binding.account_id).execute(&pool).await.unwrap();
        // Crash between fixed run allocation and bind/launch.
        let allocated = sync_runs::start_scan_request(&pool,&q,&serde_json::json!({"next_offset":0})).await.unwrap();
        repo::verify_restore(&pool).await.unwrap();
        dispatch_for_test(&fx.app,q.id()).await.unwrap();
        wait_state(&fx.app,q.id(),State::Succeeded).await;
        let rows = sync_runs::list_for_task(&pool,task,10).await.unwrap();
        assert_eq!(rows.len(),1);
        assert_eq!(rows[0].id,allocated.id.as_uuid());
        assert_eq!(rows[0].id,q.id());
        assert_eq!(rows[0].mode,"INCREMENTAL");
        assert_eq!(rows[0].scope_path.as_deref(),Some(""));
        assert!(poll(&fx,task,NOW+1).await.is_none());
        let (_,view) = admin_call(fx.app.clone(),"GET",&format!("/api/v1/sync-tasks/{task}/library-requests/{}",q.id()),Some(TOKEN),None).await;
        assert_eq!(view["request"]["source"],"cron");
        assert_eq!(view["request"]["cron"]["due_at"],NOW+1);
        assert!(view["request"]["manual"].is_null());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn cron_running_cancellation_settles_only_its_owned_run() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        enable(&pool, task, "* * * * * *").await;
        poll(&fx, task, NOW).await;
        let q = poll(&fx, task, NOW + 1).await.unwrap();
        // Hold the real task reservation across cancellation: settlement must
        // wait for the owner to reach its checkpoint and release the lock.
        let run = match fx.app.engine.try_reserve_library_request(&q).await.unwrap() {
            vane_library_adapter::PathRequestAdmission::Reserved(run) => run,
            _ => panic!("fresh cron must reserve"),
        };
        repo::bind_run(&pool, &q).await.unwrap();
        PgStore(pool.clone())
            .update(q.id(), State::Running, None)
            .await
            .unwrap();
        let uri = format!(
            "/api/v1/sync-tasks/{task}/library-requests/{}/cancel",
            q.id()
        );
        assert_eq!(
            admin_call(fx.app.clone(), "POST", &uri, Some(TOKEN), None)
                .await
                .0,
            202
        );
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
        let owned = sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(q.id()))
            .await
            .unwrap()
            .unwrap();
        assert!(owned.cancel_requested);
        run.run().await.unwrap();
        wait_state(&fx.app, q.id(), State::Cancelled).await;
        assert_eq!(
            sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(q.id()))
                .await
                .unwrap()
                .unwrap()
                .status,
            "CANCELLED"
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
async fn cron_admission_rechecks_changes_committed_while_waiting_for_task_lock() {
    for change in [
        "enabled=false",
        "incremental_cron_expr=NULL",
        "fsync_files=NOT fsync_files",
    ] {
        event_cases::with_event_database(move |pool| async move {
            let (fx,task,_,_) = setup(&pool).await;
            enable(&pool,task,"* * * * * *").await;
            poll(&fx,task,NOW).await;
            let before = cursor(&pool,task).await;
            let mut edit = pool.begin().await.unwrap();
            let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *edit).await.unwrap();
            sqlx::query(&format!("UPDATE sync_tasks SET {change} WHERE id=$1")).bind(task.as_uuid()).execute(&mut *edit).await.unwrap();
            let store = PgStore(pool.clone());
            let revision = revision_for_test(&fx.app);
            let polling = tokio::spawn(async move { store.poll(task.as_uuid(),&revision,NOW+10).await });
            assert!(until(|| async {
                sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))")
                    .bind(pid).fetch_one(&pool).await.unwrap()
            },Duration::from_secs(5)).await);
            edit.commit().await.unwrap();
            assert!(tokio::time::timeout(Duration::from_secs(5),polling).await.unwrap().unwrap().unwrap().is_none());
            assert!(repo::page(&pool,task.as_uuid(),None).await.unwrap().is_empty());
            if change.starts_with("fsync") {
                let after = cursor(&pool,task).await;
                assert_ne!(after.0,before.0);
                assert_eq!(after.2,Some(NOW+11));
            } else { assert_eq!(cursor(&pool,task).await,before); }
            fx.app.shutdown(Duration::from_secs(1)).await;
        }).await;
    }
}
