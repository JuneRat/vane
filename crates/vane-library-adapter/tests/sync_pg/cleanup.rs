use super::*;
use std::sync::atomic::Ordering::SeqCst;
use vane_drivers::ObjectPresence;

async fn freeze(engine: &LibraryRuntime, task: &SyncTask, driver: &MockDriver) {
    let strict = with_budget(
        task,
        BudgetThresholds::new(0, 0, 0).unwrap(),
        DeleteBudget::DEFAULT.meta,
    );
    sync_tasks::update(&engine.pool, &strict).await.unwrap();
    driver.root(vec![file("801", "Keep.mkv", 100 * MB, "keep", None)]);
    run(engine, task).await;
    driver.root(vec![]);
    run(engine, task).await;
    assert_eq!(
        run(engine, task).await.stats.frozen,
        0,
        "two immediate observations do not substitute for time"
    );
    elapse_cleanup_grace(engine, task).await;
    assert_eq!(run(engine, task).await.status, SyncRunStatus::DeleteFrozen);
    driver.presence_calls.store(0, SeqCst);
}

async fn wait_probe(driver: &MockDriver, count: u32) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while driver.presence_calls.load(SeqCst) < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore]
async fn full_unknown_never_advances_and_present_resets_independent_grace() {
    super::approval_cases::with_approval_database(|pool| async move {
        let (_, _, t, driver, _, engine, dir) = setup_in_pool(pool).await;
        driver.root(vec![file("801", "Keep.mkv", 100 * MB, "keep", None)]);
        run(&engine, &t).await;
        driver.root(vec![]);
        for result in [Presence::Unknown, Presence::ForeignId] {
            *driver.presence.lock().unwrap() = result;
            assert_eq!(run(&engine, &t).await.stats.deleted, 0);
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM library_missing")
                .fetch_one(&engine.pool)
                .await
                .unwrap();
            assert_eq!(count, 0);
        }
        *driver.presence.lock().unwrap() = Presence::Missing;
        run(&engine, &t).await;
        let row = row_by_file_id(&engine.pool, t.id(), "801").await.unwrap();
        let run_id: uuid::Uuid = sqlx::query_scalar(
            "SELECT last_observation_id FROM library_missing WHERE media_file_id=$1",
        )
        .bind(row.id().as_uuid())
        .fetch_one(&engine.pool)
        .await
        .unwrap();
        let first = vane_db::repos::library_cleanup::missing(
            &engine.pool,
            run_id,
            row.id(),
            sync_runs::get(&engine.pool, vane_core::ids::SyncRunId::from_uuid(run_id))
                .await
                .unwrap()
                .unwrap()
                .seq(),
            row.row_version(),
        )
        .await
        .unwrap();
        assert_eq!(
            first.unwrap().0,
            1,
            "same original observation is idempotent"
        );
        elapse_cleanup_grace(&engine, &t).await;
        *driver.presence.lock().unwrap() = Presence::Present(vec!["801"]);
        assert_eq!(run(&engine, &t).await.stats.deleted, 0);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM library_missing")
            .fetch_one(&engine.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        assert!(dir.path().join("Keep.strm").is_file());
        *driver.presence.lock().unwrap() = Presence::Missing;
        assert_eq!(run(&engine, &t).await.stats.deleted, 0);
        let count: i32 =
            sqlx::query_scalar("SELECT observations FROM library_missing WHERE media_file_id=$1")
                .bind(row.id().as_uuid())
                .fetch_one(&engine.pool)
                .await
                .unwrap();
        assert_eq!(count, 1, "new missing interval starts from one");
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn full_policy_revision_change_restarts_independent_grace() {
    super::approval_cases::with_approval_database(|pool| async move {
        let (_, _, t, driver, _, engine, dir) = setup_in_pool(pool).await;
        driver.root(vec![file("801", "Keep.mkv", 100 * MB, "keep", None)]);
        run(&engine, &t).await;
        driver.root(vec![]);
        run(&engine, &t).await;
        elapse_cleanup_grace(&engine, &t).await;
        let generation: i64 =
            sqlx::query_scalar("SELECT library_generation FROM sync_tasks WHERE id=$1")
                .bind(t.id().as_uuid())
                .fetch_one(&engine.pool)
                .await
                .unwrap();
        let mut policy = (*engine.policy()).clone();
        policy.config.max_concurrent_dir_fetches += 1;
        engine.set_policy(policy);
        assert_eq!(run(&engine, &t).await.stats.deleted, 0);
        let (count, fresh): (i32, bool) = sqlx::query_as(
            "SELECT observations,first_missing_at>now()-interval '1 minute' FROM library_missing",
        )
        .fetch_one(&engine.pool)
        .await
        .unwrap();
        assert_eq!((count, fresh), (1, true));
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT library_generation FROM sync_tasks WHERE id=$1")
                .bind(t.id().as_uuid())
                .fetch_one(&engine.pool)
                .await
                .unwrap(),
            generation
        );
        assert!(dir.path().join("Keep.strm").is_file());
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn approval_rechecks_each_original_id_immediately_before_effect() {
    for final_fact in [
        ObjectPresence::Unknown,
        ObjectPresence::Present(vane_core::ids::FileId::new("801").unwrap()),
    ] {
        super::approval_cases::with_approval_database(|pool| async move {
            let (_, _, t, driver, _, engine, dir) = setup_in_pool(pool).await;
            freeze(&engine, &t, &driver).await;
            driver
                .presence_results
                .lock()
                .unwrap()
                .extend([ObjectPresence::Missing, final_fact.clone()]);
            let report = engine
                .approve_pending(t.id(), ApprovalSelection::All)
                .await
                .unwrap();
            assert!(report.resolved.is_empty());
            assert_eq!(driver.presence_calls.load(SeqCst), 2);
            assert!(dir.path().join("Keep.strm").is_file());
            if matches!(final_fact, ObjectPresence::Unknown) {
                assert_eq!(report.left_pending, 1);
                assert!(report.aborted.is_some());
                assert_eq!(
                    pending_deletes::list_pending(&engine.pool, t.id())
                        .await
                        .unwrap()
                        .len(),
                    1
                );
            } else {
                assert_eq!(report.cancelled_reappeared.len(), 1);
                let count: i64 = sqlx::query_scalar("SELECT count(*) FROM library_missing")
                    .fetch_one(&engine.pool)
                    .await
                    .unwrap();
                assert_eq!(count, 0);
            }
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn approval_final_probe_fences_binding_account_policy_recovery_and_rows() {
    for change in [
        "binding",
        "account",
        "policy",
        "recovery",
        "protection",
        "version",
        "pending",
    ] {
        super::approval_cases::with_approval_database(move |pool| async move {
            let (_, _, t, driver, _, engine, dir) = setup_in_pool(pool).await;
            freeze(&engine, &t, &driver).await;
            let engine = Arc::new(engine);
            let gate = Arc::new(tokio::sync::Semaphore::new(0));
            *driver.presence_gate.lock().unwrap() = Some(gate.clone());
            driver.presence_gate_after.store(1, SeqCst);
            let running = { let engine=engine.clone(); let id=t.id(); tokio::spawn(async move { engine.approve_pending(id, ApprovalSelection::All).await }) };
            wait_probe(&driver, 2).await;
            match change {
                "binding" => { sqlx::query("UPDATE sync_tasks SET remote_root_path='/Changed' WHERE id=$1").bind(t.id().as_uuid()).execute(&engine.pool).await.unwrap(); }
                "account" => { sqlx::query("UPDATE accounts SET status='REAUTH_REQUIRED' WHERE id=$1").bind(t.account_id().as_uuid()).execute(&engine.pool).await.unwrap(); }
                "policy" => { let policy=engine.policy(); engine.set_policy((*policy).clone()); }
                "recovery" => { vane_db::repos::recovery::prepare(&engine.pool).await.unwrap(); }
                "protection" => { sqlx::query("UPDATE media_files SET delete_protected=true WHERE task_id=$1").bind(t.id().as_uuid()).execute(&engine.pool).await.unwrap(); }
                "version" => { sqlx::query("UPDATE media_files SET row_version=row_version+1 WHERE task_id=$1").bind(t.id().as_uuid()).execute(&engine.pool).await.unwrap(); }
                "pending" => { sqlx::query("UPDATE pending_deletes SET expected_row_version=expected_row_version+1 WHERE task_id=$1").bind(t.id().as_uuid()).execute(&engine.pool).await.unwrap(); }
                _ => unreachable!(),
            }
            gate.add_permits(1);
            let report=tokio::time::timeout(std::time::Duration::from_secs(10),running).await.unwrap().unwrap().unwrap();
            assert!(report.resolved.is_empty(), "{change}: {report:?}");
            assert!(dir.path().join("Keep.strm").is_file(), "{change}");
            assert!(report.aborted.is_some() || !report.skipped_stale.is_empty(), "{change}: {report:?}");
        }).await;
    }
}

#[tokio::test]
#[ignore]
async fn cancellation_during_full_original_id_query_preserves_file_and_grace() {
    super::approval_cases::with_approval_database(|pool| async move {
        let (_, _, t, driver, _, engine, dir) = setup_in_pool(pool).await;
        driver.root(vec![file("801", "Keep.mkv", 100 * MB, "keep", None)]);
        run(&engine, &t).await;
        driver.root(vec![]);
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *driver.presence_gate.lock().unwrap() = Some(gate.clone());
        driver.presence_calls.store(0, SeqCst);
        let engine = Arc::new(engine);
        let running = {
            let engine = engine.clone();
            let id = t.id();
            tokio::spawn(async move { engine.run_scoped_full(id, "", RunOptions::default()).await })
        };
        wait_probe(&driver, 1).await;
        sqlx::query(
            "UPDATE sync_runs SET cancel_requested=true WHERE task_id=$1 AND status='RUNNING'",
        )
        .bind(t.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
        gate.add_permits(1);
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(result.report().status, SyncRunStatus::Cancelled);
        assert!(dir.path().join("Keep.strm").is_file());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM library_missing")
            .fetch_one(&engine.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn full_cleanup_observation_restore_rejects_changed_scope_and_preserves_grace() {
    super::approval_cases::with_approval_database(|pool| async move {
        let (_, _, t, driver, _, engine, _dir) = setup_in_pool(pool).await;
        freeze(&engine,&t,&driver).await;
        assert!(vane_db::repos::library_cleanup::verify_restore(&engine.pool).await.unwrap()>0);
        sqlx::query("UPDATE library_cleanup_observations SET snapshot=jsonb_set(snapshot,'{path}','\"Other\"') WHERE run_id IN (SELECT last_observation_id FROM library_missing)").execute(&engine.pool).await.unwrap();
        assert!(vane_db::repos::library_cleanup::verify_restore(&engine.pool).await.is_err());
        assert_eq!(pending_deletes::list_pending(&engine.pool,t.id()).await.unwrap().len(),1);
    }).await;
}
