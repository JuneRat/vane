use super::*;
use std::time::Duration;

/// The table lock used to inject a SELECT timeout must not block other tests.
/// Each body gets its own migrated database; cleanup also runs after a panic.
async fn with_approval_database<F, Fut>(body: F)
where
    F: FnOnce(sqlx::PgPool) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let Some(admin) = pool().await else { return };
    let name = format!("vane_approval_{}", uuid::Uuid::now_v7().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let options = admin.connect_options().as_ref().clone().database(&name);
    let result = tokio::spawn(async move {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(10)
            .connect_with(options)
            .await
            .unwrap();
        vane_db::pool::migrate(&pool).await.unwrap();
        body(pool).await;
    })
    .await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error.into_panic());
    }
}

#[tokio::test]
#[ignore]
async fn approval_database_read_failures_preserve_pending_and_allow_retry() {
    with_approval_database(|pool| async move {
        let (_, _, t, driver, _, mut engine, dir) = setup_in_pool(pool).await;
        driver.root(vec![file("981", "Keep.mkv", 100 * MB, "pckeep", Some(&"9".repeat(40)))]);
        let strict = with_budget(&t, BudgetThresholds::new(0, 0, 0).unwrap(), DeleteBudget::DEFAULT.meta);
        sync_tasks::update(&engine.pool, &strict).await.unwrap();
        run(&engine, &t).await;
        driver.root(vec![]);
        run(&engine, &t).await;
        assert_eq!(run(&engine, &t).await.status, SyncRunStatus::DeleteFrozen);
        let pending = pending_deletes::list_pending(&engine.pool, t.id()).await.unwrap();
        assert_eq!(pending.len(), 1);
        let id = pending[0].id;
        let file_id = pending[0].media_file_id;
        let before = row_by_file_id(&engine.pool, t.id(), "981").await.unwrap();
        let original_pool = engine.pool.clone();

        // SELECT media_files times out, while the following pending_deletes
        // UPDATE can succeed. This is the exact old SKIPPED_STALE failure mode.
        let fault_pool = sqlx::postgres::PgPoolOptions::new().max_connections(1)
            .after_connect(|connection, _| Box::pin(async move {
                sqlx::query("SET statement_timeout='100ms'").execute(connection).await?;
                Ok(())
            }))
            .connect_with(original_pool.connect_options().as_ref().clone()).await.unwrap();
        let mut blocker = original_pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE media_files IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker).await.unwrap();
        engine.pool = fault_pool.clone();
        let error = tokio::time::timeout(Duration::from_secs(5), engine.approve_pending(
            t.id(), ApprovalSelection::All, ApprovalOptions::default(),
        )).await.unwrap().unwrap_err();
        assert!(matches!(error, vane_sync::SyncError::Db(vane_db::DbError::Sqlx(_))), "{error:?}");
        let count = sqlx::query("UPDATE pending_deletes SET resolution=resolution WHERE id=$1")
            .bind(id).execute(&engine.pool).await.unwrap().rows_affected();
        assert_eq!(count, 1, "a write after the failed read remains possible");
        assert_eq!(pending_deletes::list_pending(&engine.pool, t.id()).await.unwrap()[0].id, id);
        assert!(dir.path().join("Keep.strm").is_file());
        blocker.rollback().await.unwrap();
        engine.pool = original_pool;
        fault_pool.close().await;
        assert_eq!(row_by_file_id(&engine.pool, t.id(), "981").await.unwrap(), before);

        // The primary file still decodes successfully, but the holders query
        // encounters a malformed non-owning row and fails domain restoration.
        let shadow: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO media_files (task_id, account_id, driver_kind, file_id, play_key,
             file_category, remote_rel_path, local_rel_path, size_bytes, status, last_seen_at)
             SELECT task_id, account_id, driver_kind, '982', play_key,
             file_category, '../invalid.mkv', local_rel_path, size_bytes, 'CONFLICT_CREATE', last_seen_at
             FROM media_files WHERE id=$1 RETURNING id"
        ).bind(file_id).fetch_one(&engine.pool).await.unwrap();
        assert!(media_files::get(&engine.pool, before.id()).await.unwrap().is_some());
        assert!(media_files::find_by_local_path(&engine.pool, t.id(), "Keep.strm").await.is_err());
        let error = engine.approve_pending(t.id(), ApprovalSelection::All, ApprovalOptions::default())
            .await.unwrap_err();
        assert!(matches!(error, vane_sync::SyncError::Db(_)), "{error:?}");
        assert_eq!(pending_deletes::list_pending(&engine.pool, t.id()).await.unwrap()[0].id, id);
        assert_eq!(row_by_file_id(&engine.pool, t.id(), "981").await.unwrap(), before);
        assert!(dir.path().join("Keep.strm").is_file());
        sqlx::query("DELETE FROM media_files WHERE id=$1").bind(shadow).execute(&engine.pool).await.unwrap();

        // After both faults clear, the same approval remains executable.
        let report = engine.approve_pending(t.id(), ApprovalSelection::All, ApprovalOptions::default())
            .await.unwrap();
        assert_eq!(report.resolved, vec![id]);
        assert!(report.skipped_stale.is_empty() && report.aborted.is_none());
        assert!(!dir.path().join("Keep.strm").exists());
        assert_eq!(row_by_file_id(&engine.pool, t.id(), "981").await.unwrap().status(), FileStatus::Deleted);
    }).await;
}

#[tokio::test]
#[ignore]
async fn approval_quota_feedback_follows_real_search_and_listing_results() {
    use std::sync::atomic::Ordering::SeqCst;
    use vane_core::enums::QuotaClass;
    use vane_sync::quota::Refusal;
    use vane_sync::{BreakerState, Channel, Domain, ManualClock, QuotaGovernor};
    for (has_sha, replay) in [(true, false), (false, false), (true, true)] {
        let Some((key, a, t, driver, _, mut engine, dir)) = setup().await else {
            return;
        };
        driver.root(vec![file(
            "991",
            "Keep.mkv",
            100 * MB,
            "keep",
            has_sha.then_some(&"9".repeat(40)),
        )]);
        let strict = with_budget(
            &t,
            BudgetThresholds::new(0, 0, 0).unwrap(),
            DeleteBudget::DEFAULT.meta,
        );
        sync_tasks::update(&engine.pool, &strict).await.unwrap();
        run(&engine, &t).await;
        driver.root(vec![]);
        run(&engine, &t).await;
        run(&engine, &t).await;
        let pending_id = pending_deletes::list_pending(&engine.pool, t.id())
            .await
            .unwrap()[0]
            .id;
        let clock = ManualClock::shared();
        engine.governor = Arc::new(QuotaGovernor::new(clock.clone()));
        let source = Arc::new(RotatingCredentialSource {
            store: vane_db::PgCredentialStore::new(engine.pool.clone(), key),
            pool: engine.pool.clone(),
            refreshes: Default::default(),
            marks: Default::default(),
        });
        engine.creds = source.clone();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        if has_sha {
            *driver.search.lock().unwrap() = if replay {
                Search::AuthThenRateLimited
            } else {
                Search::RateLimited
            };
            *driver.search_gate.lock().unwrap() = Some(gate.clone());
        } else {
            driver.behavior("0", Behavior::RateLimited);
            driver.list_gates.lock().unwrap().insert("0", gate.clone());
            driver.clear_calls();
        }
        engine.governor.on_rate_limited(a.id(), Domain::Sync);
        clock.advance(Duration::from_secs(1801));
        let engine = Arc::new(engine);
        let running = {
            let engine = engine.clone();
            let id = t.id();
            tokio::spawn(async move {
                engine
                    .approve_pending(id, ApprovalSelection::All, ApprovalOptions::default())
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            while if has_sha {
                driver.search_calls.load(SeqCst) == 0
            } else {
                driver.calls().is_empty()
            } {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            engine.governor.breaker_state(a.id(), Domain::Sync),
            BreakerState::HalfOpen
        );
        clock.advance(Duration::from_secs(1));
        assert!(
            matches!(
                engine
                    .governor
                    .try_acquire(a.id(), Channel::List, QuotaClass::Background),
                Err(Refusal::RetryAt(_))
            ),
            "no second probe while HTTP is unfinished"
        );
        gate.add_permits(2); // auth rejection, then the one allowed replay
        let report = tokio::time::timeout(Duration::from_secs(5), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(report.aborted.is_some() && report.resolved.is_empty());
        assert_eq!(report.left_pending, 1);
        assert_eq!(source.refreshes.load(SeqCst), u32::from(replay));
        assert_eq!(
            engine.governor.breaker_state(a.id(), Domain::Sync),
            BreakerState::Open
        );
        assert_eq!(engine.governor.factor(a.id(), Domain::Sync), 0.25);
        assert_eq!(
            engine.governor.breaker_state(a.id(), Domain::Playback),
            BreakerState::Closed
        );
        let cooldown = accounts::quota_state(&engine.pool, a.id())
            .await
            .unwrap()
            .unwrap()
            .sync_cooldown_until
            .unwrap();
        assert!(cooldown > OffsetDateTime::now_utc());
        let calls = (driver.search_calls.load(SeqCst), driver.calls().len());
        let report = engine
            .approve_pending(t.id(), ApprovalSelection::All, ApprovalOptions::default())
            .await
            .unwrap();
        assert!(report.aborted.is_some());
        assert_eq!(
            (driver.search_calls.load(SeqCst), driver.calls().len()),
            calls,
            "local refusal sends no HTTP"
        );
        assert_eq!(
            engine.governor.factor(a.id(), Domain::Sync),
            0.25,
            "local refusal is not a second 429"
        );
        assert_eq!(
            accounts::quota_state(&engine.pool, a.id())
                .await
                .unwrap()
                .unwrap()
                .sync_cooldown_until,
            Some(cooldown)
        );
        assert_eq!(
            pending_deletes::list_pending(&engine.pool, t.id())
                .await
                .unwrap()[0]
                .id,
            pending_id
        );
        assert!(dir.path().join("Keep.strm").exists());

        // A newly constructed governor also respects the durable cooldown.
        let fresh = QuotaGovernor::new(clock.clone());
        fresh.seed_cooldowns(a.id(), Some(cooldown), None);
        assert_eq!(
            fresh.breaker_state(a.id(), Domain::Sync),
            BreakerState::Open
        );
        // Cooldown expiry admits a real successful probe and only then closes.
        accounts::set_sync_cooldown(&engine.pool, a.id(), None)
            .await
            .unwrap();
        clock.advance(Duration::from_secs(1801));
        *driver.search.lock().unwrap() = Search::Missing;
        *driver.search_gate.lock().unwrap() = None;
        driver.list_gates.lock().unwrap().clear();
        driver.behavior("0", Behavior::Ok);
        let report = engine
            .approve_pending(t.id(), ApprovalSelection::All, ApprovalOptions::default())
            .await
            .unwrap();
        assert_eq!(report.resolved, vec![pending_id]);
        assert_eq!(
            engine.governor.breaker_state(a.id(), Domain::Sync),
            BreakerState::Closed
        );
        assert!(!dir.path().join("Keep.strm").exists());
    }
}
