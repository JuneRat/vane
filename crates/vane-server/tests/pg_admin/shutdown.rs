use super::*;

async fn isolated<F, Fut>(body: F)
where
    F: FnOnce(PgPool) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let Some(admin) = pg().await else { return };
    let name = format!("vane_shutdown_{}", uuid::Uuid::now_v7().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let options = admin.connect_options().as_ref().clone().database(&name);
    let result = tokio::spawn(async move {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_with(options)
            .await
            .unwrap();
        migrate(&pool).await.unwrap();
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
async fn scheduler_released_from_database_wait_cannot_dispatch_after_drain() {
    isolated(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, "scheduler").await;
        let (task, _) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        let run = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0).await.unwrap();
        sync_runs::commit_page(&pool, run.id, &[], &serde_json::json!({"next_offset":0})).await.unwrap();
        sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None).await.unwrap();
        let scheduler = Arc::new(Scheduler::new(app.clone(), SchedulerConfig::default()));
        let mut blocker = pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *blocker).await.unwrap();
        sqlx::query("LOCK TABLE sync_tasks IN ACCESS EXCLUSIVE MODE").execute(&mut *blocker).await.unwrap();
        let ticking = { let s = scheduler.clone(); tokio::spawn(async move { s.tick().await }) };
        assert!(until(|| async {
            sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))")
                .bind(pid).fetch_one(&pool).await.unwrap()
        }, Duration::from_secs(5)).await);
        app.begin_shutdown();
        app.runs.drain(Duration::from_millis(50)).await;
        blocker.rollback().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), ticking).await.unwrap().unwrap();
        assert_eq!(scheduler.running(), 0, "rejected scheduler slot is released");
        assert_eq!(app.runs.active(), 0);
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        assert_eq!(sync_runs::get(&pool, run.id).await.unwrap().unwrap().status, "PAUSED_COOLDOWN");
        app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn closed_admission_creates_no_run_and_preserves_paused_run() {
    isolated(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, "admission").await;
        let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        app.begin_shutdown();
        let (status, body) = trigger(app, id).await;
        assert_eq!(status, 503, "{body}");
        let rows = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
        assert!(
            rows.is_empty(),
            "closed capacity rejects before a durable reservation"
        );
        assert!(!lock_held(&pool, id).await);
        assert_eq!(app.runs.active(), 0);
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        let run = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        sync_runs::commit_page(&pool, run.id, &[], &serde_json::json!({"next_offset":0}))
            .await
            .unwrap();
        sync_runs::set_status(&pool, run.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        let (status, body) = admin_call(
            app.clone(),
            "POST",
            &format!("/api/v1/sync-tasks/{id}/run"),
            Some(TOKEN),
            Some(serde_json::json!({"mode":"INCREMENTAL"})),
        )
        .await;
        assert_eq!(status, 503, "{body}");
        assert_eq!(
            sync_runs::get(&pool, run.id).await.unwrap().unwrap().status,
            "PAUSED_COOLDOWN"
        );
        assert!(!lock_held(&pool, id).await);
        app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn final_quota_flush_and_pool_close_cannot_extend_shutdown_budget() {
    isolated(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, "flush").await;
        app.governor
            .on_rate_limited(account, vane_sync::Domain::Playback);
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE account_quota_states IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let start = Instant::now();
        tokio::time::timeout(
            Duration::from_secs(2),
            app.shutdown(Duration::from_millis(150)),
        )
        .await
        .unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(app.pool.is_closed());
        assert_eq!(app.runs.active(), 0);
        blocker.rollback().await.unwrap();
    })
    .await;
}
