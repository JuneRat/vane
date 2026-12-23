#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `vane-server` against PostgreSQL 18: the real `PgManagedLookup`
//! fail-closed rule, `PgAccountDirectory` writes and the token orchestrator on
//! `PgCredentialStore` with the cross-process advisory lock. `#[ignore]`;
//! CI runs them with `VANE_TEST_DATABASE_URL`.
use vane_cloud::enums::AccountStatus;

#[path = "pg_server/authorization.rs"]
mod authorization;
mod common;

use std::{sync::Arc, time::Duration};

use common::*;
use sqlx::PgPool;
use vane_cloud::account::Account;
use vane_core::{
    crypto::MasterKey,
    enums::DriverKind,
    ids::{AccountId, PlayKey, TaskId},
};
use vane_db::{
    PgCredentialStore,
    pool::{connect, migrate},
    repos::{accounts, media_files, sync_tasks},
    rows::MediaFileRow,
};
use vane_drivers::{DriverRegistry, StorageDriver};
use vane_library_adapter::{QuotaGovernor, SystemClock};
use vane_proxy::{LinkResolver, ResolveError, ResolveRequest};
use vane_server::{
    AccountDirectory, DirectLinkResolver, OrchestratorConfig, PgAccountDirectory, PgManagedLookup,
    ResolverConfig, TokenOrchestrator,
};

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

#[tokio::test]
#[ignore]
async fn cloud_cooldown_write_failure_retries_and_restores_without_false_ack() {
    use vane_cloud::quota::{BreakerState, Domain, ManualClock};
    let Some(pool) = pool().await else { return };
    let key = MasterKey::from_high_entropy([31; 32]);
    let account = Account::register(
        &format!("cooldown-{}", tag()),
        DriverKind::Open115,
        creds("A", "R", 3600),
    )
    .unwrap();
    let id = account.id();
    let governor = QuotaGovernor::new(ManualClock::shared());
    governor.configure(id, account.limits());
    governor.on_rate_limited(id, Domain::Playback);
    let pending = governor.pending_cooldowns(id);
    let sink = PgAccountDirectory::new(pool.clone());
    assert_eq!(
        governor.flush_cooldowns(&sink).await,
        0,
        "missing account must fail its foreign key"
    );
    assert_eq!(governor.pending_cooldowns(id), pending);
    governor.align_cooldowns(governor.observe_cooldowns(id), None, None);
    assert_eq!(governor.breaker_state(id, Domain::Sync), BreakerState::Open);
    accounts::insert(&pool, &account, &key).await.unwrap();
    assert_eq!(governor.flush_cooldowns(&sink).await, 2);
    assert!(governor.pending_cooldowns(id).is_empty());
    let q = accounts::quota_state(&pool, id).await.unwrap().unwrap();
    for write in pending {
        let stored = match write.domain() {
            Domain::Sync => q.sync_cooldown_until,
            Domain::Playback => q.playback_cooldown_until,
        };
        // PostgreSQL timestamps preserve microseconds; time keeps nanoseconds.
        assert!((stored.unwrap() - write.until()).abs() < time::Duration::microseconds(1));
    }
    let restored = QuotaGovernor::new(ManualClock::shared());
    let observation = restored.observe_cooldowns(id);
    restored.align_cooldowns(
        observation,
        q.sync_cooldown_until,
        q.playback_cooldown_until,
    );
    assert_eq!(restored.breaker_state(id, Domain::Sync), BreakerState::Open);
    assert_eq!(
        restored.breaker_state(id, Domain::Playback),
        BreakerState::Open
    );
    accounts::set_sync_cooldown(&pool, id, None).await.unwrap();
    let observation = restored.observe_cooldowns(id);
    let q = accounts::quota_state(&pool, id).await.unwrap().unwrap();
    restored.align_cooldowns(
        observation,
        q.sync_cooldown_until,
        q.playback_cooldown_until,
    );
    assert_eq!(
        restored.breaker_state(id, Domain::Sync),
        BreakerState::HalfOpen
    );
    assert_eq!(
        restored.breaker_state(id, Domain::Playback),
        BreakerState::Open
    );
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
        vane_cloud::account::RateLimits::new(100.0, 100.0).unwrap(),
    )
    .await
    .unwrap();
    a
}

/// Insert an `ACTIVE` video row for `(task, account, play_key)`.
async fn active_file(pool: &PgPool, task: TaskId, account: AccountId, pk: &str) {
    let remote_root = numeric_id();
    let t = vane_library::entity::SyncTask::rehydrate(vane_library::entity::SyncTaskParams {
        id: task,
        name: format!("task-{}", tag()),
        account_id: account,
        remote_root_id: vane_core::ids::FileId::new(&remote_root).unwrap(),
        remote_root_path: vane_core::path::RemotePath::new(&format!("/Library-{remote_root}"))
            .unwrap(),
        local_root: vane_core::path::normalize_local_root(&format!("/mnt/{}", tag())).unwrap(),
        delete_budget: vane_library::entity::DeleteBudget::DEFAULT,
        soft_delete_scans: 2,
        path_policy: vane_core::path::PathPolicy::default(),
        fsync_files: false,
        sync_options: Default::default(),
        incremental_cron_expr: None,
        enabled: true,
    })
    .unwrap();
    sync_tasks::insert(pool, &t).await.unwrap();
    let f = vane_library::entity::MediaFile::begin_write(
        task,
        account,
        DriverKind::Open115,
        vane_core::ids::FileId::new(&numeric_id()).unwrap(),
        Some(PlayKey::new(pk).unwrap()),
        vane_library::enums::FileCategory::Video,
        "Movies/A.mkv",
        "Movies/A.strm",
        1,
        None,
        None,
        now(),
    )
    .unwrap();
    let row: MediaFileRow = media_files::insert(pool, &f).await.unwrap();
    let current = vane_library::entity::MediaFile::try_from(row).unwrap();
    media_files::transition(
        pool,
        current.id(),
        current.row_version(),
        &media_files::Transition {
            status: vane_library::enums::FileStatus::Active,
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
        Some(vane_db::PgLockManager::new(&pool)),
        Arc::new(QuotaGovernor::new(SystemClock::shared())),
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
        ResolverConfig::default(),
    )
    .unwrap();

    let uid = |account: &Account| {
        vane_core::ids::UserIdentity::parse(&account.id().as_uuid().as_u64_pair().1.to_string())
            .unwrap()
    };
    let play_key = PlayKey::new(&pk).unwrap();
    let shared = |user_id| ResolveRequest {
        driver: DriverKind::Open115,
        user_id,
        play_key: &play_key,
        media_server_id: None,
        user_agent: "Lavf/61.7.100",
        client_ip: None,
        class: vane_core::enums::QuotaClass::Playback,
    };
    for a in [&a1, &a2] {
        assert!(
            vane_db::repos::account_auth::bind_identity(&pool, a.id(), 1, uid(a).as_str())
                .await
                .unwrap()
        );
    }
    assert_eq!(
        resolver
            .resolve(shared(
                vane_core::ids::UserIdentity::parse("000000000000000").unwrap()
            ))
            .await
            .unwrap_err(),
        ResolveError::NotFound
    );
    assert!(driver.download_calls().is_empty());

    // A real account resolves even after the entire registered task is gone.
    sqlx::query("DELETE FROM sync_tasks WHERE id=$1")
        .bind(t2.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    // A client route also requires an enabled media server.
    let server = vane_media::MediaServer::register(
        &format!("server-{}", tag()),
        vane_media::ServerKind::Emby,
        vane_core::entity::UpstreamUrl::new("http://media.fixture:8096").unwrap(),
        vane_core::secret::SecretString::new("test-key"),
        Some(&format!("{}.fixture", tag())),
        None,
        vec![],
    )
    .unwrap();
    vane_db::repos::media_servers::insert(&pool, &server, &key)
        .await
        .unwrap();
    vane_db::repos::media_servers::set_task_bindings(&pool, t1, &[(server.id(), None)])
        .await
        .unwrap();
    let link = resolver
        .resolve(ResolveRequest {
            user_id: uid(&a1),
            driver: DriverKind::Open115,
            play_key: &PlayKey::new(&pk).unwrap(),
            media_server_id: Some(server.id()),
            user_agent: "Lavf/61.7.100",
            client_ip: None,
            class: vane_core::enums::QuotaClass::Playback,
        })
        .await
        .unwrap();
    assert_eq!(link.location, "https://cdn.example/pg.mkv");
    assert_eq!(driver.download_calls().len(), 1);

    // Same key, UA and IP must share a cache only within one verified UID.
    resolver.resolve(shared(uid(&a1))).await.unwrap();
    resolver.resolve(shared(uid(&a2))).await.unwrap();
    assert_eq!(driver.download_calls().len(), 2);

    // Directory writes land in account_quota_states / accounts.
    directory
        .extend_sync_cooldown(a1.id(), now() + time::Duration::minutes(30))
        .await
        .unwrap();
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
        resolver.resolve(shared(uid(&a1))).await.unwrap_err(),
        ResolveError::NotFound
    );
    assert_eq!(
        directory.info(a1.id()).await.unwrap().status(),
        AccountStatus::ReauthRequired
    );
    assert_eq!(
        directory.info(a1.id()).await.unwrap().limits().list_qps(),
        100.0
    );
    accounts::set_refresh_cooldown(&pool, a1.id(), Some(now()))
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
    let locks = vane_db::PgLockManager::new(&pool);
    let mut background = Vec::new();
    for _ in 0..4 {
        background.push(
            locks
                .acquire(vane_db::LockDomain::SyncTask, uuid::Uuid::now_v7())
                .await
                .unwrap(),
        );
    }
    let orchestrator = Arc::new(TokenOrchestrator::new(
        Arc::new(PgCredentialStore::new(pool.clone(), Arc::clone(&key))),
        {
            let mut reg = DriverRegistry::empty();
            reg.register(Arc::clone(&driver) as Arc<dyn StorageDriver>);
            reg
        },
        directory,
        Some(locks.clone()),
        Arc::new(QuotaGovernor::new(SystemClock::shared())),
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
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), h)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            "NEW"
        );
    }
    assert_eq!(driver.refresh_calls(), 1);
    let stored = accounts::load_encrypted_credentials(&pool, a.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.1, 2, "CAS bumped token_version in PostgreSQL");
    for guard in background {
        guard.unlock().await.unwrap();
    }
    locks.close().await;
}

#[tokio::test]
#[ignore]
async fn token_refresh_returns_the_advisory_session_to_the_pool() {
    let Some(pool) = pool().await else { return };
    let key = Arc::new(MasterKey::from_high_entropy([13u8; 32]));
    let a = account(&pool, &key).await;
    let locks = vane_db::PgLockManager::new(&pool);
    let mut guard = locks
        .acquire(vane_db::LockDomain::AccountTokenRefresh, a.id().as_uuid())
        .await
        .unwrap();
    let before: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(guard.connection())
        .await
        .unwrap();
    guard.unlock().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while locks.snapshots()[1].idle == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let orchestrator = TokenOrchestrator::new(
        Arc::new(PgCredentialStore::new(pool.clone(), Arc::clone(&key))),
        {
            let mut reg = DriverRegistry::empty();
            reg.register(Arc::clone(&driver) as Arc<dyn StorageDriver>);
            reg
        },
        MockDirectory::arc(vec![MockDirectory::active(a.id())]),
        Some(locks.clone()),
        Arc::new(QuotaGovernor::new(SystemClock::shared())),
        OrchestratorConfig {
            retry_backoff: Duration::from_millis(5),
            persist_backoff: Duration::from_millis(5),
            ..OrchestratorConfig::default()
        },
    );
    assert_eq!(
        orchestrator
            .call(a.id(), fail_while("ACCESS", DriverErrorKind::AuthExpired))
            .await
            .unwrap(),
        "NEW"
    );
    assert_eq!(driver.refresh_calls(), 1);
    assert_eq!(locks.snapshots()[1].admitted, 0);
    tokio::time::timeout(Duration::from_secs(2), async {
        while locks.snapshots()[1].idle == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut guard = locks
        .try_acquire(vane_db::LockDomain::AccountTokenRefresh, a.id().as_uuid())
        .await
        .unwrap()
        .unwrap();
    let after: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(guard.connection())
        .await
        .unwrap();
    assert_eq!(
        before, after,
        "confirmed refresh unlock recycles the actual lock session"
    );
    guard.unlock().await.unwrap();
    // An independent query-pool session can also acquire the released key.
    let guard = vane_db::PgAdvisoryLockGuard::try_acquire(
        &pool,
        vane_db::LockDomain::AccountTokenRefresh,
        a.id().as_uuid(),
    )
    .await
    .unwrap()
    .unwrap();
    guard.unlock().await.unwrap();
    locks.close().await;
    pool.close().await;
}
