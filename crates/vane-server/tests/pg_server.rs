//! `vane-server` against PostgreSQL 18: the real `PgManagedLookup`
//! fail-closed rule, `PgAccountDirectory` writes and the token orchestrator on
//! `PgCredentialStore` with the cross-process advisory lock. `#[ignore]`;
//! CI runs them with `VANE_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::{collections::HashSet, sync::Arc, time::Duration};

use common::*;
use sqlx::PgPool;
use vane_core::{
    crypto::MasterKey,
    entity::Account,
    enums::{AccountStatus, DriverKind},
    ids::{AccountId, PlayKey, TaskId},
};
use vane_db::{
    PgCredentialStore,
    pool::{connect, migrate},
    repos::{accounts, media_files, sync_tasks},
    rows::MediaFileRow,
};
use vane_drivers::{DriverRegistry, StorageDriver};
use vane_proxy::{LinkResolver, ResolveError, ResolveRequest};
use vane_server::{
    AccountDirectory, DirectLinkResolver, OrchestratorConfig, PgAccountDirectory, PgManagedLookup,
    ResolverConfig, TokenOrchestrator,
};
use vane_sync::{QuotaGovernor, SystemClock};

async fn pool() -> Option<PgPool> {
    let Ok(url) = std::env::var("VANE_TEST_DATABASE_URL") else {
        eprintln!("VANE_TEST_DATABASE_URL not set — skipping PostgreSQL integration test");
        return None;
    };
    let pool = connect(&url).await.unwrap();
    migrate(&pool).await.unwrap();
    Some(pool)
}

fn tag() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

/// A unique 19-digit id (file ids are digits only).
fn numeric_id() -> String {
    let digits: String = tag()
        .chars()
        .filter(char::is_ascii_digit)
        .take(19)
        .collect();
    format!("{:0>19}", digits)
}

async fn account(pool: &PgPool, key: &MasterKey) -> Account {
    let a = Account::register(
        &format!("acct-{}", tag()),
        DriverKind::Open115,
        creds("ACCESS", "REFRESH", 3600),
    )
    .unwrap();
    accounts::insert(pool, &a, key).await.unwrap();
    accounts::set_limits(
        pool,
        a.id(),
        vane_core::entity::RateLimits::new(100.0, 100.0).unwrap(),
    )
    .await
    .unwrap();
    a
}

/// Insert an `ACTIVE` video row for `(task, account, play_key)`.
async fn active_file(pool: &PgPool, task: TaskId, account: AccountId, pk: &str) {
    let t = vane_core::entity::SyncTask::rehydrate(vane_core::entity::SyncTaskParams {
        id: task,
        name: format!("task-{}", tag()),
        account_id: account,
        remote_root_id: vane_core::ids::FileId::new("0").unwrap(),
        remote_root_path: vane_core::path::RemotePath::new("/").unwrap(),
        local_root: vane_core::path::normalize_local_root(&format!("/mnt/{}", tag())).unwrap(),
        delete_budget: vane_core::entity::DeleteBudget::DEFAULT,
        soft_delete_scans: 2,
        path_policy: vane_core::path::PathPolicy::default(),
        fsync_files: false,
        sync_options: Default::default(),
        cron_expr: None,
        incremental_cron_expr: None,
        enabled: true,
    })
    .unwrap();
    sync_tasks::insert(pool, &t).await.unwrap();
    let f = vane_core::entity::MediaFile::begin_write(
        task,
        account,
        DriverKind::Open115,
        vane_core::ids::FileId::new(&numeric_id()).unwrap(),
        Some(PlayKey::new(pk).unwrap()),
        vane_core::enums::FileCategory::Video,
        "Movies/A.mkv",
        "Movies/A.strm",
        1,
        None,
        None,
        now(),
    )
    .unwrap();
    let row: MediaFileRow = media_files::insert(pool, &f).await.unwrap();
    let current = vane_core::entity::MediaFile::try_from(row).unwrap();
    media_files::transition(
        pool,
        current.id(),
        current.row_version(),
        &media_files::Transition {
            status: vane_core::enums::FileStatus::Active,
            local_rel_path: Some("Movies/A.strm".into()),
            pending_target_path: None,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore]
async fn pg_lookup_fails_closed_across_accounts_and_directory_writes_land() {
    let Some(pool) = pool().await else { return };
    let key = Arc::new(MasterKey::from_high_entropy([9u8; 32]));
    let a1 = account(&pool, &key).await;
    let a2 = account(&pool, &key).await;
    let (t1, t2) = (TaskId::generate(), TaskId::generate());
    let pk = format!("shared{}", &tag()[..12]);
    active_file(&pool, t1, a1.id(), &pk).await;
    active_file(&pool, t2, a2.id(), &pk).await;

    let driver = MockDriver::shared();
    driver.default_download("https://cdn.example/pg.mkv", Some(7200));
    let directory = Arc::new(PgAccountDirectory::new(pool.clone()));
    let store = Arc::new(PgCredentialStore::new(pool.clone(), Arc::clone(&key)));
    let orchestrator = Arc::new(TokenOrchestrator::new(
        store,
        {
            let mut reg = DriverRegistry::empty();
            reg.register(Arc::clone(&driver) as Arc<dyn StorageDriver>);
            reg
        },
        Arc::clone(&directory) as Arc<dyn AccountDirectory>,
        Some(pool.clone()),
        OrchestratorConfig {
            retry_backoff: Duration::from_millis(5),
            persist_backoff: Duration::from_millis(5),
            ..OrchestratorConfig::default()
        },
    ));
    let resolver = DirectLinkResolver::new(
        Arc::new(PgManagedLookup::new(pool.clone())),
        Arc::clone(&directory) as Arc<dyn AccountDirectory>,
        orchestrator,
        {
            let mut reg = DriverRegistry::empty();
            reg.register(Arc::clone(&driver) as Arc<dyn StorageDriver>);
            reg
        },
        Arc::new(QuotaGovernor::new(SystemClock::shared())),
        ResolverConfig::default(),
    )
    .unwrap();

    // Shared mode: two accounts own the key → refused, no link fetched.
    let err = resolver
        .resolve(ResolveRequest {
            driver: DriverKind::Open115,
            play_key: &PlayKey::new(&pk).unwrap(),
            allowed_tasks: None,
            user_agent: "Lavf/61.7.100",
            client_ip: None,
            class: vane_core::enums::QuotaClass::Playback,
        })
        .await
        .unwrap_err();
    assert!(
        matches!(&err, ResolveError::Ambiguous { accounts } if accounts.len() == 2),
        "{err:?}"
    );
    assert!(driver.download_calls().is_empty());

    // Scoped to task 1 → the real row resolves and the link is fetched once.
    let scoped = HashSet::from([t1]);
    let link = resolver
        .resolve(ResolveRequest {
            driver: DriverKind::Open115,
            play_key: &PlayKey::new(&pk).unwrap(),
            allowed_tasks: Some(&scoped),
            user_agent: "Lavf/61.7.100",
            client_ip: None,
            class: vane_core::enums::QuotaClass::Playback,
        })
        .await
        .unwrap();
    assert_eq!(link.location, "https://cdn.example/pg.mkv");
    assert_eq!(driver.download_calls().len(), 1);

    // Directory writes land in account_quota_states / accounts.
    let orchestrator = TokenOrchestrator::new(
        Arc::new(PgCredentialStore::new(pool.clone(), Arc::clone(&key))),
        {
            let mut reg = DriverRegistry::empty();
            reg.register(Arc::clone(&driver) as Arc<dyn StorageDriver>);
            reg
        },
        Arc::clone(&directory) as Arc<dyn AccountDirectory>,
        Some(pool.clone()),
        OrchestratorConfig::default(),
    );
    orchestrator.pause_sync(a1.id()).await.unwrap();
    let q = accounts::quota_state(&pool, a1.id())
        .await
        .unwrap()
        .unwrap();
    assert!(q.sync_cooldown_until.is_some_and(|u| u > now()));
    directory
        .set_status(a1.id(), AccountStatus::ReauthRequired)
        .await
        .unwrap();
    assert_eq!(
        directory.info(a1.id()).await.unwrap().status,
        AccountStatus::ReauthRequired
    );
    assert_eq!(
        directory.info(a1.id()).await.unwrap().limits.list_qps(),
        100.0
    );
    directory
        .set_refresh_cooldown(a1.id(), Some(now()))
        .await
        .unwrap();
    assert!(
        directory
            .refresh_cooldown_until(a1.id())
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
#[ignore]
async fn pg_token_orchestrator_refreshes_once_under_the_advisory_lock() {
    let Some(pool) = pool().await else { return };
    let key = Arc::new(MasterKey::from_high_entropy([11u8; 32]));
    let a = account(&pool, &key).await;
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let directory: Arc<dyn AccountDirectory> =
        MockDirectory::arc(vec![MockDirectory::active(a.id())]);
    let orchestrator = Arc::new(TokenOrchestrator::new(
        Arc::new(PgCredentialStore::new(pool.clone(), Arc::clone(&key))),
        {
            let mut reg = DriverRegistry::empty();
            reg.register(Arc::clone(&driver) as Arc<dyn StorageDriver>);
            reg
        },
        directory,
        Some(pool.clone()),
        OrchestratorConfig {
            retry_backoff: Duration::from_millis(5),
            persist_backoff: Duration::from_millis(5),
            ..OrchestratorConfig::default()
        },
    ));
    let mut handles = Vec::new();
    for _ in 0..6 {
        let o = Arc::clone(&orchestrator);
        let id = a.id();
        handles.push(tokio::spawn(async move {
            o.call(id, fail_while("ACCESS", DriverErrorKind::AuthExpired))
                .await
        }));
    }
    for h in handles {
        assert_eq!(h.await.unwrap().unwrap(), "NEW");
    }
    assert_eq!(driver.refresh_calls(), 1);
    let stored = accounts::load_encrypted_credentials(&pool, a.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.1, 2, "CAS bumped token_version in PostgreSQL");
}

#[tokio::test]
#[ignore]
async fn token_refresh_returns_the_advisory_session_to_the_pool() {
    let Ok(url) = std::env::var("VANE_TEST_DATABASE_URL") else {
        eprintln!("VANE_TEST_DATABASE_URL not set — skipping PostgreSQL integration test");
        return;
    };
    // A dedicated pool whose sessions carry a unique application_name, so the
    // test can tell whether the backend that held the advisory lock survived.
    let app_name = format!("vane-lock-test-{}", tag());
    let pool: PgPool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
        .after_connect({
            let app_name = app_name.clone();
            move |conn, _| {
                let app_name = app_name.clone();
                Box::pin(async move {
                    // `SET` takes no bind parameters; set_config does.
                    sqlx::query("SELECT set_config('application_name', $1, false)")
                        .bind(&app_name)
                        .execute(conn)
                        .await?;
                    Ok(())
                })
            }
        })
        .connect(&url)
        .await
        .unwrap();
    migrate(&pool).await.unwrap();
    let backend_pids = |pool: PgPool, app_name: String| async move {
        let pids: Vec<i32> = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity WHERE application_name = $1 ORDER BY pid",
        )
        .bind(&app_name)
        .fetch_all(&pool)
        .await
        .unwrap();
        pids
    };
    let key = Arc::new(MasterKey::from_high_entropy([13u8; 32]));
    let a = account(&pool, &key).await;
    let before = backend_pids(pool.clone(), app_name.clone()).await;
    assert!(
        before.len() >= 2,
        "the fixture already used the pool: {before:?}"
    );

    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let orchestrator = Arc::new(TokenOrchestrator::new(
        Arc::new(PgCredentialStore::new(pool.clone(), Arc::clone(&key))),
        {
            let mut reg = DriverRegistry::empty();
            reg.register(Arc::clone(&driver) as Arc<dyn StorageDriver>);
            reg
        },
        MockDirectory::arc(vec![MockDirectory::active(a.id())]),
        Some(pool.clone()),
        OrchestratorConfig {
            retry_backoff: Duration::from_millis(5),
            persist_backoff: Duration::from_millis(5),
            ..OrchestratorConfig::default()
        },
    ));
    // The refresh holds the advisory lock on one pooled session while the CAS
    // needs another. database.md §5.2 #3: afterwards the lock holder's backend
    // must still be alive — it was unlocked and recycled, not detached and
    // closed (which would burn one connection per refresh).
    let c = orchestrator
        .call(a.id(), fail_while("ACCESS", DriverErrorKind::AuthExpired))
        .await
        .unwrap();
    assert_eq!(c, "NEW");
    assert_eq!(driver.refresh_calls(), 1);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = backend_pids(pool.clone(), app_name.clone()).await;
    let lost: Vec<i32> = before
        .iter()
        .copied()
        .filter(|p| !after.contains(p))
        .collect();
    assert!(
        lost.is_empty(),
        "the advisory-lock session was destroyed instead of being returned: before {before:?}, after {after:?}"
    );
    // The lock itself is free again.
    let guard = vane_db::PgAdvisoryLockGuard::try_acquire(
        &pool,
        vane_db::LockDomain::AccountTokenRefresh,
        a.id().as_uuid(),
    )
    .await
    .unwrap()
    .expect("refresh lock still held");
    assert!(guard.unlock().await.unwrap());
    pool.close().await;
}
