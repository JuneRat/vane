use super::*;

use vane_cloud::credentials::CredentialStore;

#[tokio::test]
#[ignore]
async fn encrypted_recovery_replays_real_postgres_cas_after_write_timeout() {
    let Some(pool) = pool().await else { return };
    let root = tempfile::tempdir().unwrap();
    let key = Arc::new(MasterKey::from_high_entropy([9; 32]));
    let account = account(&pool, &key).await;
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM accounts WHERE id=$1 FOR UPDATE")
        .bind(account.id().as_uuid())
        .execute(&mut *blocker)
        .await
        .unwrap();
    let failed_writes = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET statement_timeout='100ms'")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("PG_NEW", "PG_REFRESH")));
    let mut drivers = DriverRegistry::empty();
    drivers.register(driver.clone());
    let directory = Arc::new(PgAccountDirectory::new(pool.clone()));
    let locks = vane_db::PgLockManager::new(&pool);
    let before = PgCredentialStore::new(pool.clone(), key.clone())
        .load(account.id())
        .await
        .unwrap();
    let o = TokenOrchestrator::new(
        Arc::new(PgCredentialStore::new(failed_writes.clone(), key.clone())),
        drivers.clone(),
        directory.clone(),
        Some(locks.clone()),
        Arc::new(vane_cloud::quota::QuotaGovernor::new(
            vane_cloud::quota::SystemClock::shared(),
        )),
        OrchestratorConfig {
            persist_attempts: 1,
            ..Default::default()
        },
    )
    .with_recovery(root.path(), key.clone())
    .unwrap();
    assert_eq!(
        o.refresh_rejected(account.id(), before.credentials())
            .await
            .unwrap()
            .access_token()
            .expose(),
        "PG_NEW"
    );
    o.drain_refreshes_until(tokio::time::Instant::now() + Duration::from_secs(1))
        .await;
    drop(o);
    failed_writes.close().await;
    blocker.rollback().await.unwrap();
    let store = Arc::new(PgCredentialStore::new(pool.clone(), key.clone()));
    assert_eq!(
        store.load(account.id()).await.unwrap().token_version(),
        before.token_version()
    );
    let restarted = TokenOrchestrator::new(
        store.clone(),
        drivers,
        directory,
        Some(locks.clone()),
        Arc::new(vane_cloud::quota::QuotaGovernor::new(
            vane_cloud::quota::SystemClock::shared(),
        )),
        OrchestratorConfig::default(),
    )
    .with_recovery(root.path(), key)
    .unwrap();
    restarted.recover_pending().await.unwrap();
    let after = store.load(account.id()).await.unwrap();
    assert_eq!(after.token_version(), before.token_version() + 1);
    assert_eq!(after.credentials().access_token().expose(), "PG_NEW");
    assert_eq!(driver.refresh_calls(), 1);
    assert_eq!(
        std::fs::read_dir(root.path().join("token-recovery"))
            .unwrap()
            .count(),
        0
    );
    drop(restarted);
    locks.close().await;
    accounts::delete(&pool, account.id()).await.unwrap();
    pool.close().await;
}
