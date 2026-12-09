//! PostgreSQL 18 integration tests (docs/database.md §1). Marked `#[ignore]`;
//! CI runs them against `postgres:18-alpine` with `VANE_TEST_DATABASE_URL`.
//! Without the variable they return immediately, so `cargo test -- --ignored`
//! on a database-less machine stays green.
//!
//! Test-only crate: fixtures and helper functions outside `#[test]` may
//! `unwrap()` just like the test bodies themselves.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use vane_media::{MediaServer, ServerKind};

use std::{sync::Arc, time::Duration};

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_cloud::{
    account::{Account, QuotaParams, RateLimits},
    credentials::{CredentialStore, CredentialStoreError, Credentials},
};
use vane_core::{
    crypto::MasterKey,
    entity::UpstreamUrl,
    enums::{DriverKind, PendingDeleteResolution, SyncRunMode, SyncRunStatus},
    ids::{AccountId, FileId, MediaFileId, PlayKey, TaskId},
    secret::SecretString,
};
use vane_db::{
    DbError, LockDomain, PgAdvisoryLockGuard, PgCredentialStore, connect, migrate,
    pool::assert_server_capabilities,
    repos::{
        accounts, cloud_dirs, media_files, media_servers, pending_deletes, sync_runs, sync_tasks,
    },
    rows::{CloudDirRecord, ResolveOutcome, StagedItem, fail_closed_select, seal_credentials},
};
use vane_library::{
    entity::{MediaFile, SyncTask, SyncTaskParams},
    enums::{FileCategory, FileStatus},
};

#[cfg(test)]
mod support {
    use super::*;

    /// The test database URL, when configured.
    pub(crate) fn database_url() -> Option<String> {
        std::env::var("VANE_TEST_DATABASE_URL").ok()
    }

    pub(crate) async fn pool() -> Option<PgPool> {
        let Some(url) = database_url() else {
            eprintln!("VANE_TEST_DATABASE_URL not set — skipping PostgreSQL integration test");
            return None;
        };
        let pool = connect(&url).await.unwrap();
        migrate(&pool).await.unwrap();
        Some(pool)
    }

    pub(crate) fn key() -> Arc<MasterKey> {
        Arc::new(MasterKey::from_high_entropy([42u8; 32]))
    }

    pub(crate) fn creds(tag: &str) -> Credentials {
        let now = OffsetDateTime::now_utc();
        Credentials::new(
            SecretString::new(format!("access-{tag}")),
            SecretString::new(format!("refresh-{tag}")),
            now + time::Duration::hours(2),
            now + time::Duration::days(365),
        )
        .unwrap()
    }

    pub(crate) fn tag() -> String {
        Uuid::now_v7().simple().to_string()
    }

    pub(crate) fn pg_now() -> OffsetDateTime {
        // PostgreSQL timestamps persist microseconds; Linux clocks can return
        // nanoseconds. Exact round-trip fixtures must use representable values.
        let now = OffsetDateTime::now_utc();
        now.replace_nanosecond(now.nanosecond() / 1_000 * 1_000)
            .unwrap()
    }

    pub(crate) async fn account(pool: &PgPool, key: &MasterKey) -> Account {
        let a = Account::register(
            &format!("acct-{}", tag()),
            DriverKind::Open115,
            creds(&tag()),
        )
        .unwrap();
        accounts::insert(pool, &a, key).await.unwrap();
        a
    }

    /// Seed the original accounts schema when a test deliberately stops
    /// before migration 0033. Current repositories require the current schema.
    pub(crate) async fn legacy_account(pool: &PgPool, key: &MasterKey) -> Account {
        let a = Account::register(
            &format!("legacy-acct-{}", tag()),
            DriverKind::Open115,
            creds(&tag()),
        )
        .unwrap();
        let encrypted = seal_credentials(key, a.id(), a.credentials()).unwrap();
        sqlx::query("INSERT INTO accounts(id,name,driver_kind,status,credentials_enc,token_version,refresh_token_expires_at,ip_scope,quota_config) VALUES($1,$2,$3,$4,$5,1,$6,$7,$8)")
            .bind(a.id().as_uuid()).bind(a.name()).bind(a.driver_kind().as_str()).bind(a.status().as_str())
            .bind(encrypted).bind(a.credentials().refresh_token_expires_at()).bind(a.ip_scope().as_str())
            .bind(vane_db::json::QuotaConfigJson::from_limits(a.limits()).to_value()).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO account_quota_states(account_id) VALUES($1)")
            .bind(a.id().as_uuid())
            .execute(pool)
            .await
            .unwrap();
        a
    }

    pub(crate) fn task_for(a: &Account, root: &str) -> SyncTask {
        SyncTask::create(
            &format!("task-{}", tag()),
            a.id(),
            FileId::new("0").unwrap(),
            "/",
            root,
            &[],
            240,
        )
        .unwrap()
    }

    pub(crate) async fn server(pool: &PgPool, key: &MasterKey) -> MediaServer {
        let s = MediaServer::register(
            &format!("srv-{}", tag()),
            ServerKind::Emby,
            UpstreamUrl::new("http://emby:8096").unwrap(),
            SecretString::new("api-key"),
            Some(&format!("h-{}.lan", tag())),
            None,
            vec![],
        )
        .unwrap();
        media_servers::insert(pool, &s, key).await.unwrap();
        s
    }

    pub(crate) fn writing_file(
        task: &SyncTask,
        a: &Account,
        file_id: &str,
        play_key: Option<&str>,
        path: &str,
    ) -> MediaFile {
        MediaFile::begin_write(
            task.id(),
            a.id(),
            DriverKind::Open115,
            FileId::new(file_id).unwrap(),
            play_key.map(|k| PlayKey::new(k).unwrap()),
            FileCategory::Video,
            &format!("Movies/{file_id}.mkv"),
            path,
            10,
            None,
            None,
            pg_now(),
        )
        .unwrap()
    }
}

use support::*;

#[tokio::test]
#[ignore]
async fn account_quota_revision_orders_concurrent_commits_and_rolls_back_atomically() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let account = account(&pool, &key).await;
    let id = account.id();
    let initial = accounts::get(&pool, id).await.unwrap().unwrap();
    assert_eq!(initial.quota_revision().unwrap().get(), 1);
    accounts::set_limits(&pool, id, account.limits())
        .await
        .unwrap();
    accounts::set_name(&pool, id, &format!("quota-version-{}", tag()))
        .await
        .unwrap();
    accounts::set_sync_cooldown(&pool, id, Some(pg_now() + time::Duration::minutes(1)))
        .await
        .unwrap();
    assert_eq!(
        accounts::get(&pool, id)
            .await
            .unwrap()
            .unwrap()
            .quota_revision,
        1
    );

    let first_limits = RateLimits::new(0.5, 2.0).unwrap();
    let last_limits = RateLimits::new(0.25, 1.0).unwrap();
    let mut rollback = pool.begin().await.unwrap();
    accounts::get_for_update(&mut rollback, id)
        .await
        .unwrap()
        .unwrap();
    let provisional =
        accounts::patch_locked(&mut rollback, id, None, None, None, Some(first_limits))
            .await
            .unwrap();
    assert_eq!(provisional.quota_revision, 2);
    rollback.rollback().await.unwrap();
    assert_eq!(
        accounts::get(&pool, id)
            .await
            .unwrap()
            .unwrap()
            .quota_revision,
        1
    );

    let mut first = pool.begin().await.unwrap();
    accounts::get_for_update(&mut first, id)
        .await
        .unwrap()
        .unwrap();
    let first_row = accounts::patch_locked(&mut first, id, None, None, None, Some(first_limits))
        .await
        .unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let mut second = tokio::spawn({
        let pool = pool.clone();
        let entered = entered.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            entered.notify_one();
            accounts::get_for_update(&mut tx, id)
                .await
                .unwrap()
                .unwrap();
            let row = accounts::patch_locked(&mut tx, id, None, None, None, Some(last_limits))
                .await
                .unwrap();
            tx.commit().await.unwrap();
            row
        }
    });
    entered.notified().await;
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut second)
            .await
            .is_err(),
        "the second writer bypassed the account row lock"
    );
    first.commit().await.unwrap();
    let last_row = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((first_row.quota_revision, last_row.quota_revision), (2, 3));
    let governor = vane_cloud::quota::QuotaGovernor::new(vane_cloud::quota::ManualClock::shared());
    governor.configure_versioned(id, last_row.quota_revision().unwrap(), last_limits);
    governor.configure_versioned(id, first_row.quota_revision().unwrap(), first_limits);
    assert_eq!(
        governor.limits(id),
        Some(last_limits),
        "reordered publications restored an older quota"
    );
    accounts::set_status(&pool, id, vane_core::enums::AccountStatus::Disabled)
        .await
        .unwrap();
    let final_row = accounts::get(&pool, id).await.unwrap().unwrap();
    assert_eq!(final_row.quota_revision, 3);
    assert_eq!(final_row.credentials_enc, initial.credentials_enc);
    assert_eq!(final_row.token_version, initial.token_version);
    let restored = final_row.into_domain(&key).unwrap();
    assert_eq!(restored.limits(), last_limits);
    assert_eq!(restored.quota_revision().get(), 3);
    // A checked imported entity must preserve its accepted policy version
    // when it is first inserted under a new account identity.
    let imported = Account::rehydrate(vane_cloud::account::AccountParams {
        id: AccountId::generate(),
        name: format!("imported-{}", tag()),
        driver_kind: restored.driver_kind(),
        status: restored.status(),
        ip_scope: restored.ip_scope(),
        limits: restored.limits(),
        quota_revision: restored.quota_revision(),
        credentials: restored.credentials().clone(),
    })
    .unwrap();
    let inserted = accounts::insert(&pool, &imported, &key).await.unwrap();
    assert_eq!(inserted.quota_revision().unwrap().get(), 3);
    assert_eq!(inserted.into_domain(&key).unwrap().limits(), last_limits);
}

#[path = "pg_integration/retention.rs"]
mod retention;

#[path = "pg_integration/event_observability.rs"]
mod event_observability;

#[tokio::test]
#[ignore]
async fn migration_is_idempotent_and_server_is_pg18() {
    let Some(pool) = pool().await else { return };
    migrate(&pool).await.unwrap(); // second apply is a no-op
    let (major, _) = assert_server_capabilities(&pool).await.unwrap();
    assert!(major >= 18);
}

#[tokio::test]
#[ignore]
async fn credential_store_roundtrip_cas_and_aad_binding() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let store = PgCredentialStore::new(pool.clone(), key.clone());

    let loaded = store.load(a.id()).await.unwrap();
    assert_eq!(loaded.token_version(), 1);
    assert_eq!(loaded.credentials(), a.credentials());

    // CAS: wrong version is rejected without touching the row.
    let fresh = creds("fresh");
    assert!(matches!(
        store.store_refreshed(a.id(), 7, &fresh).await.unwrap_err(),
        CredentialStoreError::VersionConflict {
            expected_version: 7,
            ..
        }
    ));
    assert_eq!(store.load(a.id()).await.unwrap().token_version(), 1);

    // CAS: correct version applies and bumps.
    store.store_refreshed(a.id(), 1, &fresh).await.unwrap();
    let loaded = store.load(a.id()).await.unwrap();
    assert_eq!(loaded.token_version(), 2);
    assert_eq!(loaded.credentials(), &fresh);

    // Unknown account.
    assert!(matches!(
        store.load(AccountId::generate()).await.unwrap_err(),
        CredentialStoreError::NotFound(_)
    ));

    // AAD binding: copying account A's ciphertext onto account B fails to decrypt.
    let b = account(&pool, &key).await;
    let (enc_a, _) = accounts::load_encrypted_credentials(&pool, a.id())
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE accounts SET credentials_enc = $2 WHERE id = $1")
        .bind(b.id().as_uuid())
        .bind(&enc_a)
        .execute(&pool)
        .await
        .unwrap();
    let err = store.load(b.id()).await.unwrap_err();
    let rendered = err.to_string();
    let CredentialStoreError::Backend(source) = &err else {
        panic!("unexpected credential error: {rendered}");
    };
    assert!(matches!(
        source.downcast_ref::<DbError>(),
        Some(DbError::Core(vane_core::CoreError::Crypto(
            vane_core::crypto::CryptoError::AuthenticationFailed
        )))
    ));
    assert_eq!(rendered, "credential store backend unavailable");
    assert!(
        !rendered.contains("access-"),
        "no token material in errors: {rendered}"
    );

    // Domain round trip through the row mapper.
    let row = accounts::get(&pool, a.id()).await.unwrap().unwrap();
    let dom = row.into_domain(&key).unwrap();
    assert_eq!(dom.id(), a.id());
    assert_eq!(dom.name(), a.name());
    assert_eq!(dom.credentials(), &fresh);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn concurrent_refresh_exactly_one_compare_and_set_wins() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let store = Arc::new(PgCredentialStore::new(pool.clone(), key.clone()));
    let one = creds("one");
    let two = creds("two");
    let (first, second) = tokio::join!(
        store.store_refreshed(a.id(), 1, &one),
        store.store_refreshed(a.id(), 1, &two)
    );
    let wins = [first.is_ok(), second.is_ok()]
        .iter()
        .filter(|w| **w)
        .count();
    let conflicts = [
        matches!(first, Err(CredentialStoreError::VersionConflict { .. })),
        matches!(second, Err(CredentialStoreError::VersionConflict { .. })),
    ]
    .iter()
    .filter(|c| **c)
    .count();
    assert_eq!(
        (wins, conflicts),
        (1, 1),
        "exactly one writer may win the CAS"
    );
    assert_eq!(store.load(a.id()).await.unwrap().token_version(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn lock_guard_confirmed_unlock_busy_and_drop_release() {
    let Some(pool) = pool().await else { return };
    let task = TaskId::generate();

    // Exclusive hold: second attempt reports busy, unlock confirms true, key reusable.
    let guard = PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, task.as_uuid())
        .await
        .unwrap()
        .unwrap();
    assert!(
        PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, task.as_uuid())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        guard.unlock().await.unwrap(),
        "server must confirm the unlock"
    );

    let guard = PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, task.as_uuid())
        .await
        .unwrap()
        .unwrap();
    // Different domain → different key → not blocked.
    let other =
        PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::AccountTokenRefresh, task.as_uuid())
            .await
            .unwrap()
            .unwrap();
    assert!(other.unlock().await.unwrap());

    // Drop WITHOUT unlock: the guard detaches the connection, the server tears
    // the session down and releases the lock — observable within a short wait.
    let key = guard.key();
    drop(guard);
    let mut released = false;
    for _ in 0..50 {
        if let Some(g) =
            PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, task.as_uuid())
                .await
                .unwrap()
        {
            released = true;
            assert!(g.unlock().await.unwrap());
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        released,
        "lock must be released after the owning guard is dropped"
    );
    assert_eq!(
        key,
        vane_db::lock::lock_key(LockDomain::SyncTask, task.as_uuid())
    );

    // Blocking acquire waits for the holder and then succeeds.
    let holder = PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, task.as_uuid())
        .await
        .unwrap()
        .unwrap();
    let waiter_pool = pool.clone();
    let waiter = tokio::spawn(async move {
        PgAdvisoryLockGuard::acquire(&waiter_pool, LockDomain::SyncTask, task.as_uuid())
            .await
            .unwrap()
            .unlock()
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !waiter.is_finished(),
        "blocking acquire must wait while the lock is held"
    );
    assert!(holder.unlock().await.unwrap());
    assert!(
        waiter.await.unwrap(),
        "waiter obtains and releases the lock after the holder unlocks"
    );
}

/// Wait for the server to actually queue the acquisition, not a timing guess.
async fn wait_for_advisory_waiter(pool: &PgPool, key: i64) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype='advisory' AND classid::bigint=$1 AND objid::bigint=$2 AND objsubid=1 AND NOT granted)",
            )
            .bind(key >> 32)
            .bind(key & 0xffff_ffff)
            .fetch_one(pool).await.unwrap();
            if waiting { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("acquisition reached PostgreSQL lock queue");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn cancelled_and_failed_acquisition_never_recycle_the_waiting_session() {
    let Some(url) = database_url() else { return };
    let observer = connect(&url).await.unwrap();
    let waiter_pool = connect(&url).await.unwrap();
    let id = Uuid::now_v7();
    let holder = PgAdvisoryLockGuard::acquire(&observer, LockDomain::SyncTask, id)
        .await
        .unwrap();
    let pool = waiter_pool.clone();
    let waiter =
        tokio::spawn(
            async move { PgAdvisoryLockGuard::acquire(&pool, LockDomain::SyncTask, id).await },
        );
    wait_for_advisory_waiter(&observer, holder.key()).await;
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    assert_eq!(
        waiter_pool.size(),
        0,
        "cancelled SQL must detach before returning to the pool"
    );

    // A server-side timeout is also an uncertain acquisition outcome.
    let failure_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query("SET statement_timeout='100ms'")
        .execute(&failure_pool)
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(
            Duration::from_secs(2),
            PgAdvisoryLockGuard::acquire(&failure_pool, LockDomain::SyncTask, id)
        )
        .await
        .expect("server-side timeout must terminate lock acquisition")
        .is_err()
    );
    assert_eq!(failure_pool.size(), 0, "failed SQL must detach too");
    failure_pool.close().await;
    assert!(holder.unlock().await.unwrap());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            // Independent observer cannot accidentally re-enter a leaked lock.
            if let Some(guard) =
                PgAdvisoryLockGuard::try_acquire(&observer, LockDomain::SyncTask, id)
                    .await
                    .unwrap()
            {
                assert!(guard.unlock().await.unwrap());
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    waiter_pool.close().await;
    observer.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn saturated_background_locks_leave_queries_and_refresh_capacity_available() {
    let Some(pool) = pool().await else { return };
    let locks = vane_db::PgLockManager::new(&pool);
    let mut held = Vec::new();
    for domain in [
        LockDomain::SyncTask,
        LockDomain::SyncTask,
        LockDomain::Prewarm,
        LockDomain::AccountEvents,
    ] {
        held.push(locks.acquire(domain, Uuid::now_v7()).await.unwrap());
    }
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            locks.try_acquire(LockDomain::SyncTask, Uuid::now_v7())
        )
        .await
        .unwrap()
        .unwrap()
        .is_none()
    );
    let answer: i32 = tokio::time::timeout(
        Duration::from_secs(1),
        sqlx::query_scalar("SELECT 42").fetch_one(&pool),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(answer, 42, "normal queries retain their own sessions");
    for _ in 0..2 {
        held.push(
            locks
                .acquire(LockDomain::AccountTokenRefresh, Uuid::now_v7())
                .await
                .unwrap(),
        );
    }
    assert!(
        locks
            .try_acquire(LockDomain::AccountTokenRefresh, Uuid::now_v7())
            .await
            .unwrap()
            .is_none()
    );
    let waiter_locks = locks.clone();
    let waiter = tokio::spawn(async move {
        waiter_locks
            .acquire(LockDomain::SyncTask, Uuid::now_v7())
            .await
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        while locks.snapshots()[0].waiting != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        locks.snapshots()[0].connections,
        4,
        "queued work opens no extra session"
    );
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    assert_eq!(
        locks.snapshots()[0].waiting,
        0,
        "cancelled queue accounting converges"
    );
    for guard in held {
        assert!(guard.unlock().await.unwrap());
    }
    assert_eq!(locks.snapshots()[0].admitted, 0);
    assert_eq!(locks.snapshots()[1].admitted, 0);
    let guard = locks
        .try_acquire(LockDomain::SyncTask, Uuid::now_v7())
        .await
        .unwrap()
        .unwrap();
    drop(guard);
    assert_eq!(
        locks.snapshots()[0].admitted,
        0,
        "abandoned holders return admission"
    );
    locks.close().await;
    assert!(
        locks
            .acquire(LockDomain::SyncTask, Uuid::now_v7())
            .await
            .is_err()
    );
    pool.close().await;
}

#[tokio::test]
#[ignore]
async fn unlock_without_confirmation_detaches_the_connection() {
    // A dedicated pool so connection accounting is observable.
    let Some(url) = database_url() else { return };
    let pool = connect(&url).await.unwrap();
    let task = TaskId::generate();
    let key = task.as_uuid();

    let guard = PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, key)
        .await
        .unwrap()
        .unwrap();
    assert!(guard.unlock().await.unwrap(), "confirmed unlock");

    let mut guard = PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, key)
        .await
        .unwrap()
        .unwrap();
    let before = pool.size();
    // Release every session lock behind the guard's back: the server now
    // answers `false` to the guard's own unlock.
    sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(guard.connection())
        .await
        .unwrap();
    assert!(
        !guard.unlock().await.unwrap(),
        "the server must report that it did not hold the lock"
    );
    assert_eq!(
        pool.size(),
        before - 1,
        "an unconfirmed unlock closes the session instead of recycling it"
    );
    // The lock is free again and a fresh guard can take it.
    assert!(
        PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::SyncTask, key)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
#[ignore]
async fn incident_cooldowns_merge_concurrent_and_late_writes_without_erasing_other_facts() {
    use vane_cloud::quota::Domain;
    let Some(pool) = pool().await else { return };
    let a = account(&pool, &key()).await;
    let now = pg_now();
    let short = now + time::Duration::minutes(1);
    let long = now + time::Duration::minutes(10);
    let refresh = now + time::Duration::minutes(20);
    let snapshot = serde_json::json!({"fixture":"preserved"});
    accounts::set_refresh_cooldown(&pool, a.id(), Some(refresh))
        .await
        .unwrap();
    accounts::update_window_snapshot(&pool, a.id(), &snapshot)
        .await
        .unwrap();
    for domain in [Domain::Sync, Domain::Playback] {
        let (first, second) = tokio::join!(
            accounts::extend_cooldown(&pool, a.id(), domain, long),
            accounts::extend_cooldown(&pool, a.id(), domain, short),
        );
        first.unwrap();
        second.unwrap();
        accounts::extend_cooldown(&pool, a.id(), domain, short)
            .await
            .unwrap();
    }
    let q = accounts::quota_state(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(q.sync_cooldown_until, Some(long));
    assert_eq!(q.playback_cooldown_until, Some(long));
    assert_eq!(q.refresh_cooldown_until, Some(refresh));
    assert_eq!(q.window_snapshot, snapshot);
    accounts::set_sync_cooldown(&pool, a.id(), None)
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(
        q.sync_cooldown_until, None,
        "explicit clear remains separate from incident extension"
    );
    assert_eq!(q.playback_cooldown_until, Some(long));
    assert_eq!(q.refresh_cooldown_until, Some(refresh));
    accounts::extend_cooldown(&pool, a.id(), Domain::Sync, short)
        .await
        .unwrap();
    assert_eq!(
        accounts::quota_state(&pool, a.id())
            .await
            .unwrap()
            .unwrap()
            .sync_cooldown_until,
        Some(short)
    );
}

#[tokio::test]
#[ignore]
async fn cooldowns_are_written_per_channel() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let sync_until = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    let refresh_until = OffsetDateTime::from_unix_timestamp(1_800_003_600).unwrap();
    let playback_until = OffsetDateTime::from_unix_timestamp(1_800_007_200).unwrap();

    // Three channels, three independent single-column UPSERTs (database.md
    // §2.2): writing any one of them must leave the other two untouched.
    accounts::set_sync_cooldown(&pool, a.id(), Some(sync_until))
        .await
        .unwrap();
    accounts::set_refresh_cooldown(&pool, a.id(), Some(refresh_until))
        .await
        .unwrap();
    accounts::set_playback_cooldown(&pool, a.id(), Some(playback_until))
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(
        (
            q.sync_cooldown_until,
            q.refresh_cooldown_until,
            q.playback_cooldown_until,
        ),
        (Some(sync_until), Some(refresh_until), Some(playback_until)),
        "writing one channel must not wipe the others"
    );
    assert_eq!(
        q.window_snapshot,
        serde_json::json!({}),
        "new column defaults to {{}}"
    );
    accounts::set_sync_cooldown(&pool, a.id(), None)
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(
        (
            q.sync_cooldown_until,
            q.refresh_cooldown_until,
            q.playback_cooldown_until,
        ),
        (None, Some(refresh_until), Some(playback_until)),
        "clearing one channel leaves the others in place"
    );
    // Clearing playback leaves the refresh cooldown (Phase 1 behaviour) intact.
    accounts::set_playback_cooldown(&pool, a.id(), None)
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(
        (
            q.sync_cooldown_until,
            q.refresh_cooldown_until,
            q.playback_cooldown_until
        ),
        (None, Some(refresh_until), None)
    );
    // The quota-state row exists exactly once per account.
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM account_quota_states WHERE account_id = $1")
            .bind(a.id().as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rows, 1, "UPSERTs must not duplicate the 1:1 row");
}

#[tokio::test]
#[ignore]
async fn window_snapshot_is_replaced_wholesale_and_leaves_cooldowns_alone() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let sync_until = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    accounts::set_sync_cooldown(&pool, a.id(), Some(sync_until))
        .await
        .unwrap();

    let snapshot = serde_json::json!({
        "qpm_window": {"minute": 12, "hour": 340},
        "day_bytes": 1234567890,
        "reset_at": "2026-12-01T00:00:00Z"
    });
    accounts::update_window_snapshot(&pool, a.id(), &snapshot)
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(q.window_snapshot, snapshot);
    assert_eq!(
        q.sync_cooldown_until,
        Some(sync_until),
        "snapshot write never touches cooldowns"
    );

    // Replacing is whole-value: a later `{}` clears every key, not just some.
    accounts::update_window_snapshot(&pool, a.id(), &serde_json::json!({}))
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(q.window_snapshot, serde_json::json!({}));
    assert_eq!(q.sync_cooldown_until, Some(sync_until));

    // The INSERT branch: an account whose quota-state row does not exist yet
    // (raw Phase 1 insert without the side row) gets one with the snapshot.
    let orphan = Account::register(
        &format!("acct-{}", tag()),
        DriverKind::Open115,
        creds(&tag()),
    )
    .unwrap();
    let id = orphan.id();
    sqlx::query(
        "INSERT INTO accounts (id, name, driver_kind, status, credentials_enc, refresh_token_expires_at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id.as_uuid())
    .bind(orphan.name())
    .bind(DriverKind::Open115.as_str())
    .bind(vane_core::enums::AccountStatus::Active.as_str())
    .bind(seal_credentials(&key, id, orphan.credentials()).unwrap())
    .bind(orphan.credentials().refresh_token_expires_at())
    .execute(&pool)
    .await
    .unwrap();
    assert!(accounts::quota_state(&pool, id).await.unwrap().is_none());
    accounts::update_window_snapshot(&pool, id, &snapshot)
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, id).await.unwrap().unwrap();
    assert_eq!(q.window_snapshot, snapshot);
    assert_eq!(
        (q.sync_cooldown_until, q.playback_cooldown_until),
        (None, None)
    );
}

/// `VANE_TEST_DATABASE_URL` pointed at another database on the same server
/// (`postgres://u:p@h:port/db?params` → `postgres://u:p@h:port/<db>?params`).
fn with_database(url: &str, db: &str) -> String {
    let (head, tail) = match url.split_once('?') {
        Some((h, t)) => (h, format!("?{t}")),
        None => (url, String::new()),
    };
    let scheme_end = head.find("://").map_or(0, |i| i + 3);
    match head[scheme_end..].find('/') {
        Some(i) => format!("{}/{db}{tail}", &head[..scheme_end + i]),
        None => format!("{head}/{db}{tail}"),
    }
}

/// The migrator as the Phase 1 release shipped it: `0001_init.sql` only.
fn phase1_migrator() -> sqlx::migrate::Migrator {
    sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            vane_db::pool::MIGRATOR.iter().take(1).cloned().collect(),
        ),
        ignore_missing: false,
        locking: true,
        no_tx: false,
    }
}

#[tokio::test]
#[ignore]
async fn account_restore_reads_legacy_revisions_without_masking_current_schema_damage() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        phase1_migrator().run(&pool).await.unwrap();
        let key = key();
        let account = legacy_account(&pool, &key).await;
        let snapshot = || async {
            sqlx::query_scalar::<_, serde_json::Value>(
                "SELECT jsonb_build_object(
                    'accounts',(SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM accounts a),
                    'quotas',(SELECT jsonb_agg(to_jsonb(q) ORDER BY account_id) FROM account_quota_states q),
                    'migrations',(SELECT jsonb_agg(to_jsonb(m) ORDER BY version) FROM _sqlx_migrations m))",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        let before = snapshot().await;
        assert!(accounts::list(&pool).await.is_err());
        let rows = accounts::list_for_restore(&pool).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].quota_revision, 1);
        let restored = rows[0].clone().into_domain(&key).unwrap();
        assert_eq!(restored.id(), account.id());
        assert_eq!(restored.limits(), account.limits());
        assert_eq!(snapshot().await, before, "legacy recovery is read-only");

        migrate(&pool).await.unwrap();
        let limits = RateLimits::from_params(QuotaParams {
            list_qps: 1.5,
            ..QuotaParams::default()
        })
        .unwrap();
        accounts::set_limits(&pool, account.id(), limits).await.unwrap();
        let rows = accounts::list_for_restore(&pool).await.unwrap();
        assert_eq!(rows, accounts::list(&pool).await.unwrap());
        assert_eq!(rows[0].quota_revision, 2);
        assert_eq!(rows[0].clone().into_domain(&key).unwrap().limits(), limits);

        sqlx::query("UPDATE _sqlx_migrations SET success=FALSE WHERE version=33")
            .execute(&pool).await.unwrap();
        assert!(accounts::list_for_restore(&pool).await.is_err());
        sqlx::query("UPDATE _sqlx_migrations SET success=TRUE WHERE version=33")
            .execute(&pool).await.unwrap();
        sqlx::raw_sql("ALTER TABLE accounts DROP CONSTRAINT accounts_quota_revision_check;
            ALTER TABLE accounts DISABLE TRIGGER account_quota_revision;
            UPDATE accounts SET quota_revision=0")
            .execute(&pool).await.unwrap();
        let rows = accounts::list_for_restore(&pool).await.unwrap();
        assert_eq!(rows[0].quota_revision, 0);
        assert!(rows[0].clone().into_domain(&key).is_err());
        sqlx::query("ALTER TABLE accounts DROP COLUMN quota_revision CASCADE")
            .execute(&pool).await.unwrap();
        assert!(accounts::list_for_restore(&pool).await.is_err());
    }).await;
}

/// Run `body` against a freshly created database on the test server and drop
/// it afterwards — **even when `body` panics**, so a failed run never leaves
/// `vane_mig_*` garbage behind on a shared CI server. The original panic is
/// re-raised after the teardown.
async fn with_scratch_database<F, Fut>(body: F)
where
    F: FnOnce(PgPool) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let base_url = database_url().expect("caller checked VANE_TEST_DATABASE_URL");
    let db = format!("vane_mig_{}", tag());
    let admin = connect(&base_url).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE {db}"))
        .execute(&admin)
        .await
        .unwrap();
    let pool = connect(&with_database(&base_url, &db)).await.unwrap();
    // A panicking body surfaces here as a `JoinError` instead of unwinding
    // past the teardown below.
    let outcome = tokio::spawn(body(pool)).await;
    // `FORCE` terminates whatever connection the body still had open.
    sqlx::query(&format!("DROP DATABASE {db} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

/// Upgrade a real Phase 1 database in place: create a fresh database, apply
/// **only** `0001`, write rows exactly as the Phase 1 application did (raw
/// SQL, Phase 1 JSONB shapes, a real sealed credential envelope), then run the
/// embedded migrator — which must apply the subsequent migrations — and read everything
/// back through the Phase 2 row types and repositories.
#[tokio::test]
#[ignore]
async fn phase1_rows_survive_the_phase2_migration_in_place() {
    if database_url().is_none() {
        eprintln!("VANE_TEST_DATABASE_URL not set — skipping PostgreSQL integration test");
        return;
    }
    let key = key();
    with_scratch_database(move |pool| async move { phase1_upgrade_body(pool, key).await }).await;
}

async fn phase1_upgrade_body(pool: PgPool, key: Arc<MasterKey>) {
    // --- Phase 1 schema, Phase 1 data ------------------------------------
    phase1_migrator().run(&pool).await.unwrap();
    let applied: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(applied, [1]);
    let has_phase2: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns
                        WHERE table_name = 'account_quota_states' AND column_name = 'window_snapshot')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!has_phase2, "0001 alone must not know the Phase 2 columns");

    let now = pg_now();
    let mut account_ids = Vec::new();
    // Three Phase 1 `quota_config` shapes: the column default, the exact pair
    // Phase 1 wrote, and a partial override.
    for (i, quota) in [
        serde_json::json!({}),
        serde_json::json!({"list_qps": 1.0, "downurl_qps": 2.0}),
        serde_json::json!({"list_qps": 0.5}),
    ]
    .into_iter()
    .enumerate()
    {
        let acct = Account::register(
            &format!("p1-acct-{i}-{}", tag()),
            DriverKind::Open115,
            creds(&tag()),
        )
        .unwrap();
        let id = acct.id();
        sqlx::query(
            "INSERT INTO accounts (id, name, driver_kind, status, credentials_enc, token_version,
                                   refresh_token_expires_at, ip_scope, quota_config)
             VALUES ($1, $2, $3, $4, $5, 7, $6, 'GLOBAL', $7)",
        )
        .bind(id.as_uuid())
        .bind(acct.name())
        .bind(DriverKind::Open115.as_str())
        .bind(vane_core::enums::AccountStatus::Active.as_str())
        .bind(seal_credentials(&key, id, acct.credentials()).unwrap())
        .bind(acct.credentials().refresh_token_expires_at())
        .bind(quota)
        .execute(&pool)
        .await
        .unwrap();
        account_ids.push((id, i));
    }
    // Phase 1 quota-state rows, one shape per account: sync-only, refresh-only,
    // and a bare row with both cooldown columns NULL.
    let sync_until = now + time::Duration::minutes(20);
    let refresh_until = now + time::Duration::minutes(10);
    let phase1_cooldowns = |i: usize| {
        (
            (i == 0).then_some(sync_until),
            (i == 1).then_some(refresh_until),
        )
    };
    for (id, i) in &account_ids {
        let (sync, refresh) = phase1_cooldowns(*i);
        sqlx::query(
            "INSERT INTO account_quota_states (account_id, sync_cooldown_until, refresh_cooldown_until)
             VALUES ($1, $2, $3)",
        )
        .bind(id.as_uuid())
        .bind(sync)
        .bind(refresh)
        .execute(&pool)
        .await
        .unwrap();
    }
    // A Phase 1 sync task with a 6-field cron, plus its media_files / sync_runs.
    let (owner, _) = account_ids[0];
    let task = SyncTask::create(
        &format!("p1-task-{}", tag()),
        owner,
        FileId::new("314159265358979323").unwrap(),
        "/",
        &format!("/mnt/p1-{}", tag()),
        &[],
        240,
    )
    .unwrap();
    sqlx::query(
        "INSERT INTO sync_tasks (id, name, account_id, remote_root_id, remote_root_path, local_root,
                                 last_run_seq, delete_budget_config, soft_delete_scans, max_component_bytes,
                                 fsync_files, cron_expr, enabled)
         VALUES ($1, $2, $3, $4, $5, $6, 41, '{\"video\":{\"max_count\":5,\"min_count\":1,\"percent\":50}}', 3, 200, TRUE, '0 5 * * * *', TRUE)",
    )
    .bind(task.id().as_uuid())
    .bind(task.name())
    .bind(owner.as_uuid())
    .bind(task.remote_root_id().as_str())
    .bind(task.remote_root_path().as_str())
    .bind(task.local_root().as_str())
    .execute(&pool)
    .await
    .unwrap();
    let file = MediaFile::begin_write(
        task.id(),
        owner,
        DriverKind::Open115,
        FileId::new("314159265358979324").unwrap(),
        Some(PlayKey::new("pk1").unwrap()),
        FileCategory::Video,
        "Movies/a.mkv",
        "Movies/a.strm",
        10,
        None,
        None,
        now,
    )
    .unwrap();
    sqlx::query(
        "INSERT INTO media_files (id, task_id, account_id, driver_kind, file_id, play_key, file_category,
                                  remote_rel_path, local_rel_path, size_bytes, status, last_seen_run_seq)
         VALUES ($1, $2, $3, '115', $4, $5, 'VIDEO', $6, $7, 10, 'ACTIVE', 41)",
    )
    .bind(file.id().as_uuid())
    .bind(task.id().as_uuid())
    .bind(owner.as_uuid())
    .bind(file.file_id().as_str())
    .bind(file.play_key().unwrap().as_str())
    .bind(file.remote_rel_path())
    .bind(file.local_rel_path().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let run = vane_db::repos::sync_runs::NewRun {
        id: vane_core::ids::SyncRunId::generate(),
        run_seq: 42,
    };
    sqlx::query("WITH seq AS (UPDATE sync_tasks SET last_run_seq=last_run_seq+1 WHERE id=$2 RETURNING last_run_seq) INSERT INTO sync_runs(id,task_id,run_seq,mode,status) SELECT $1,$2,last_run_seq,'FULL','RUNNING' FROM seq")
        .bind(run.id.as_uuid()).bind(task.id().as_uuid()).execute(&pool).await.unwrap();

    // --- The upgrade -----------------------------------------------------
    migrate(&pool).await.unwrap();
    let applied: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    let expected: Vec<_> = vane_db::pool::MIGRATOR
        .iter()
        .map(|migration| migration.version)
        .collect();
    assert_eq!(applied, expected);
    let prewarm_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_prewarm")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        prewarm_count, 0,
        "upgrade does not enable probing for existing tasks"
    );
    migrate(&pool).await.unwrap(); // idempotent afterwards

    // --- Phase 2 reads of Phase 1 data ------------------------------------
    for (id, i) in &account_ids {
        let row = accounts::get(&pool, *id).await.unwrap().unwrap();
        assert_eq!(row.token_version, 7, "untouched Phase 1 column");
        let acct = row
            .clone()
            .into_domain(&key)
            .expect("sealed envelope still decrypts");
        assert_eq!(acct.id(), *id);
        let l = acct.limits();
        match i {
            0 | 1 => assert_eq!((l.list_qps(), l.downurl_qps()), (1.0, 2.0), "case {i}"),
            _ => assert_eq!((l.list_qps(), l.downurl_qps()), (0.5, 2.0), "case {i}"),
        }
        // Phase 2 knobs fall back to the documented defaults for every shape.
        let d = RateLimits::default();
        assert_eq!(
            (
                l.qpm(),
                l.qph(),
                l.p0_reserve_ratio(),
                l.p2_max_hour_utilization(),
                l.sync_cooldown_secs(),
                l.playback_cooldown_secs(),
            ),
            (
                d.qpm(),
                d.qph(),
                d.p0_reserve_ratio(),
                d.p2_max_hour_utilization(),
                d.sync_cooldown_secs(),
                d.playback_cooldown_secs(),
            ),
            "case {i}: absent Phase 2 keys decode to defaults"
        );
        let q = accounts::quota_state(&pool, *id).await.unwrap().unwrap();
        assert_eq!(q.playback_cooldown_until, None, "new column starts NULL");
        assert_eq!(
            q.window_snapshot,
            serde_json::json!({}),
            "new column starts {{}}"
        );
        assert_eq!(
            (q.sync_cooldown_until, q.refresh_cooldown_until),
            phase1_cooldowns(*i),
            "Phase 1 cooldowns survive the upgrade (case {i})"
        );
    }
    // The sync task keeps every Phase 1 value and gains NULL incremental fields.
    // (`start` above bumped `last_run_seq` 41 → 42 exactly as in Phase 1.)
    let row = sync_tasks::get_row(&pool, task.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.last_run_seq, 42,
        "last_run_seq is not an entity field; the row keeps it"
    );
    assert_eq!(row.cron_expr.as_deref(), Some("0 5 * * * *"));
    assert_eq!(row.soft_delete_scans, 3);
    assert_eq!(row.max_component_bytes, 200);
    assert!(row.fsync_files && row.enabled);
    assert_eq!(row.delete_budget_config["video"]["max_count"], 5);
    assert_eq!(row.incremental_watermark, None);
    assert_eq!(row.incremental_cron_expr, None);
    let t = SyncTask::try_from(row.clone()).unwrap();
    assert_eq!(t.incremental_cron_expr(), None);
    assert_eq!(t.delete_budget().video.max_count(), 5);
    // media_files / sync_runs untouched and still parsable.
    let mf = media_files::get(&pool, file.id()).await.unwrap().unwrap();
    assert_eq!(mf.status(), FileStatus::Active);
    assert_eq!(mf.play_key().map(|p| p.as_str()), Some("pk1"));
    let sr = sync_runs::get(&pool, run.id).await.unwrap().unwrap();
    assert_eq!(sr.status().unwrap(), SyncRunStatus::Running);
    assert!(!sr.cancel_requested);
    assert_eq!(sr.progress, serde_json::json!({}));
    assert_eq!(sr.mode().unwrap(), SyncRunMode::Full);
    assert_eq!(sr.seq(), 42);
    assert_eq!(sr.run_seq, 42);

    // --- Phase 2 writes on the upgraded rows -----------------------------
    assert!(
        sync_tasks::update_incremental_watermark(&pool, task.id(), now)
            .await
            .unwrap(),
        "first advance from NULL"
    );
    accounts::set_playback_cooldown(&pool, owner, Some(now + time::Duration::minutes(5)))
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, owner).await.unwrap().unwrap();
    assert_eq!(
        q.sync_cooldown_until,
        Some(sync_until),
        "Phase 1 cooldown still there"
    );
    assert!(q.playback_cooldown_until.is_some());
    // A Phase 2 write of the whole quota column round-trips every knob.
    let tuned = RateLimits::from_params(QuotaParams {
        qpm: 30,
        p0_reserve_ratio: 0.5,
        ..QuotaParams::phase1(0.5, 2.0)
    })
    .unwrap();
    accounts::set_limits(&pool, owner, tuned).await.unwrap();
    let row = accounts::get(&pool, owner).await.unwrap().unwrap();
    assert_eq!(row.quota_config["qpm"], 30);
    assert_eq!(row.quota_config["list_qps"], 0.5);
    assert_eq!(row.into_domain(&key).unwrap().limits(), tuned);
}

#[tokio::test]
#[ignore]
async fn incremental_watermark_only_moves_forward() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let t = task_for(&a, &format!("/mnt/wm-{}", tag()));
    sync_tasks::insert(&pool, &t).await.unwrap();
    let row = sync_tasks::get_row(&pool, t.id()).await.unwrap().unwrap();
    assert_eq!(
        row.incremental_watermark, None,
        "NULL until the first advance"
    );

    let t0 = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    let t1 = t0 + time::Duration::seconds(30);
    let t2 = t1 + time::Duration::seconds(30);
    assert!(
        sync_tasks::update_incremental_watermark(&pool, t.id(), t1)
            .await
            .unwrap()
    );
    assert_eq!(
        sync_tasks::get_row(&pool, t.id())
            .await
            .unwrap()
            .unwrap()
            .incremental_watermark,
        Some(t1)
    );
    // Equal does not move; older never drags the cursor back.
    assert!(
        !sync_tasks::update_incremental_watermark(&pool, t.id(), t1)
            .await
            .unwrap(),
        "equal is a no-op"
    );
    assert!(
        !sync_tasks::update_incremental_watermark(&pool, t.id(), t0)
            .await
            .unwrap(),
        "older must be refused"
    );
    assert_eq!(
        sync_tasks::get_row(&pool, t.id())
            .await
            .unwrap()
            .unwrap()
            .incremental_watermark,
        Some(t1)
    );
    // Newer advances, and the runtime counters of other statements do not leak.
    assert!(
        sync_tasks::update_incremental_watermark(&pool, t.id(), t2)
            .await
            .unwrap()
    );
    let row = sync_tasks::get_row(&pool, t.id()).await.unwrap().unwrap();
    assert_eq!(row.incremental_watermark, Some(t2));
    assert_eq!(
        row.last_run_seq, 0,
        "watermark advance never touches last_run_seq"
    );
    assert_eq!(row.cron_expr, None);
    // A config `update` (PATCH path) leaves the watermark alone.
    let renamed = SyncTask::rehydrate(SyncTaskParams {
        name: format!("renamed-{}", tag()),
        ..task_params_of(&t)
    })
    .unwrap();
    assert!(sync_tasks::update(&pool, &renamed).await.unwrap());
    let row = sync_tasks::get_row(&pool, t.id()).await.unwrap().unwrap();
    assert_eq!(
        row.incremental_watermark,
        Some(t2),
        "PATCH must not reset the watermark"
    );
    assert_eq!(row.name, renamed.name());
    // Unknown task: nothing matches.
    assert!(
        !sync_tasks::update_incremental_watermark(&pool, TaskId::generate(), t2)
            .await
            .unwrap()
    );
}

/// `SyncTaskParams` of an existing task (for rebuilding with one change).
fn task_params_of(t: &SyncTask) -> SyncTaskParams {
    SyncTaskParams {
        id: t.id(),
        name: t.name().to_owned(),
        account_id: t.account_id(),
        remote_root_id: t.remote_root_id().clone(),
        remote_root_path: t.remote_root_path().clone(),
        local_root: t.local_root().clone(),
        delete_budget: t.delete_budget(),
        soft_delete_scans: t.soft_delete_scans(),
        path_policy: t.path_policy(),
        fsync_files: t.fsync_files(),
        sync_options: t.sync_options().clone(),
        cron_expr: t.cron_expr().map(str::to_owned),
        incremental_cron_expr: t.incremental_cron_expr().map(str::to_owned),
        enabled: t.enabled(),
    }
}

#[tokio::test]
#[ignore]
async fn incremental_cron_expr_round_trips_through_task_crud() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let base = task_for(&a, &format!("/mnt/ic-{}", tag()));
    let scheduled = SyncTask::rehydrate(SyncTaskParams {
        cron_expr: Some("0 0 3 * * *".into()),
        incremental_cron_expr: Some("*/10 * * * * *".into()),
        ..task_params_of(&base)
    })
    .unwrap();
    let row = sync_tasks::insert(&pool, &scheduled).await.unwrap();
    assert_eq!(row.incremental_cron_expr.as_deref(), Some("*/10 * * * * *"));
    assert_eq!(row.cron_expr.as_deref(), Some("0 0 3 * * *"));
    let got = sync_tasks::get(&pool, scheduled.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.incremental_cron_expr(), Some("*/10 * * * * *"));
    assert_eq!(got.cron_expr(), Some("0 0 3 * * *"));

    // `update` (PATCH without ownership change) changes the incremental
    // schedule alone and keeps the full-scan schedule.
    let rescheduled = SyncTask::rehydrate(SyncTaskParams {
        incremental_cron_expr: Some("0 */5 * * * *".into()),
        ..task_params_of(&got)
    })
    .unwrap();
    assert!(sync_tasks::update(&pool, &rescheduled).await.unwrap());
    let got = sync_tasks::get(&pool, scheduled.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.incremental_cron_expr(), Some("0 */5 * * * *"));
    assert_eq!(got.cron_expr(), Some("0 0 3 * * *"), "untouched");

    // `update_all` (ownership change path) persists a clear.
    let cleared = SyncTask::rehydrate(SyncTaskParams {
        incremental_cron_expr: None,
        ..task_params_of(&got)
    })
    .unwrap();
    assert!(sync_tasks::update_all(&pool, &cleared).await.unwrap());
    let got = sync_tasks::get(&pool, scheduled.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.incremental_cron_expr(), None);
    assert_eq!(got.cron_expr(), Some("0 0 3 * * *"));

    // Both schedules show up in the account listing.
    let listed = sync_tasks::list_for_account(&pool, a.id()).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id(), scheduled.id());

    // Leave no scheduled task behind: sibling suites assert the database-wide
    // cron-cache count.
    let unscheduled = SyncTask::rehydrate(SyncTaskParams {
        cron_expr: None,
        ..task_params_of(&got)
    })
    .unwrap();
    assert!(sync_tasks::update(&pool, &unscheduled).await.unwrap());
    assert_eq!(
        sync_tasks::get_row(&pool, scheduled.id())
            .await
            .unwrap()
            .unwrap()
            .cron_expr,
        None
    );
}

#[tokio::test]
#[ignore]
async fn phase2_run_modes_round_trip_through_sync_runs() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let t = task_for(&a, &format!("/mnt/modes-{}", tag()));
    sync_tasks::insert(&pool, &t).await.unwrap();
    // The two Phase 2 modes are ordinary `sync_runs.mode` literals now; the
    // engines that produce them land with P2-1.3 / the path-trigger webhook.
    for (i, mode) in [SyncRunMode::Incremental, SyncRunMode::PathTrigger]
        .into_iter()
        .enumerate()
    {
        let run = sync_runs::start(&pool, t.id(), mode, i as u32, 0)
            .await
            .unwrap();
        let row = sync_runs::get(&pool, run.id).await.unwrap().unwrap();
        assert_eq!(row.mode.as_str(), mode.as_str());
        assert_eq!(row.mode().unwrap(), mode);
        assert_eq!(row.run_seq as u64, run.run_seq);
    }
    let listed = sync_runs::list_for_task(&pool, t.id(), 10).await.unwrap();
    let modes: Vec<&str> = listed.iter().map(|r| r.mode.as_str()).collect();
    assert_eq!(modes, ["PATH_TRIGGER", "INCREMENTAL"], "newest first");
}

#[tokio::test]
#[ignore]
async fn task_delete_cascades_pending_deletes_still_referencing_runs() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let t = task_for(&a, &format!("/mnt/{}", tag()));
    sync_tasks::insert(&pool, &t).await.unwrap();
    let run = sync_runs::start(&pool, t.id(), SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    let f = writing_file(
        &t,
        &a,
        "6666666666666666666",
        Some("key666666666666666"),
        "Movies/q.strm",
    );
    media_files::insert(&pool, &f).await.unwrap();
    media_files::transition(
        &pool,
        f.id(),
        1,
        &media_files::Transition {
            status: FileStatus::Active,
            local_rel_path: Some("Movies/q.strm".into()),
            pending_target_path: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let stored = media_files::get(&pool, f.id()).await.unwrap().unwrap();
    assert_eq!(
        pending_deletes::freeze_many(
            &pool,
            t.id(),
            &[pending_deletes::FreezeRequest {
                sync_run_id: run.id.as_uuid(),
                sync_run_seq: run.run_seq,
                media_file_id: f.id().as_uuid(),
                expected_row_version: stored.row_version(),
                file_id: "6666666666666666666".into(),
                file_category: FileCategory::Video,
                local_root_snapshot: t.local_root().as_str().to_owned(),
                local_rel_path: "Movies/q.strm".into(),
            }],
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        pending_deletes::list_pending(&pool, t.id())
            .await
            .unwrap()
            .len(),
        1
    );

    // `pending_deletes.sync_run_id` is ON DELETE RESTRICT, but the task-level
    // cascade removes the proposals in the same statement, so deletion succeeds.
    assert!(sync_tasks::delete(&pool, t.id()).await.unwrap());
    assert!(
        pending_deletes::list_pending(&pool, t.id())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(sync_runs::get(&pool, run.id).await.unwrap().is_none());
    assert!(media_files::get(&pool, f.id()).await.unwrap().is_none());
}

#[tokio::test]
#[ignore]
async fn resolve_candidates_fail_closed_across_accounts() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a1 = account(&pool, &key).await;
    let a2 = account(&pool, &key).await;
    let root_a = format!("/mnt/{}", tag());
    let root_b = format!("/mnt/{}", tag());
    let t1 = task_for(&a1, &root_a);
    let t2 = task_for(&a2, &root_b);
    sync_tasks::insert(&pool, &t1).await.unwrap();
    sync_tasks::insert(&pool, &t2).await.unwrap();

    // Same play_key under two different accounts, two tasks (the structural
    // collision the pick_code analysis says cannot happen — tested anyway).
    // Unique per run so repeated runs against one database stay isolated.
    let shared_key = format!("shared{}", &tag()[..16]);
    let f1 = writing_file(
        &t1,
        &a1,
        "1111111111111111111",
        Some(&shared_key),
        "Movies/a.strm",
    );
    let f2 = writing_file(
        &t2,
        &a2,
        "2222222222222222222",
        Some(&shared_key),
        "Movies/b.strm",
    );
    media_files::insert(&pool, &f1).await.unwrap();
    media_files::insert(&pool, &f2).await.unwrap();
    for f in [&f1, &f2] {
        media_files::transition(
            &pool,
            f.id(),
            1,
            &media_files::Transition {
                status: FileStatus::Active,
                local_rel_path: f.local_rel_path().map(str::to_owned),
                pending_target_path: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
    }

    let pk = PlayKey::new(&shared_key).unwrap();
    // Shared :19798 mode → both accounts → ambiguous, never guessed.
    let hits = media_files::resolve_candidates(&pool, DriverKind::Open115, &pk, None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    match fail_closed_select(hits) {
        ResolveOutcome::Ambiguous { accounts } => {
            assert_eq!(accounts.len(), 2);
            assert!(accounts.contains(&a1.id().as_uuid()) && accounts.contains(&a2.id().as_uuid()));
        }
        other => panic!("expected ambiguity, got {other:?}"),
    }
    // Scoped to task 1 (:8097 with an inferred task) → single, correct file.
    let hits = media_files::resolve_candidates(&pool, DriverKind::Open115, &pk, Some(&[t1.id()]))
        .await
        .unwrap();
    match fail_closed_select(hits) {
        ResolveOutcome::Single(h) => assert_eq!(h.id, f1.id().as_uuid()),
        other => panic!("expected single hit, got {other:?}"),
    }
    // Scoped to an unrelated task → not found.
    let hits = media_files::resolve_candidates(
        &pool,
        DriverKind::Open115,
        &pk,
        Some(&[TaskId::generate()]),
    )
    .await
    .unwrap();
    assert_eq!(fail_closed_select(hits), ResolveOutcome::NotFound);

    // Hot-path plans never degrade to sequential scans, and the shared
    // (:19798) query — which has no task filter — is served by the partial
    // covering index whose predicate literal is the bound `status = 'ACTIVE'`.
    // Sequential scans are disabled inside this transaction only so tiny test
    // tables do not flip the plan.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let scoped: (serde_json::Value,) = sqlx::query_as(&format!(
        "EXPLAIN (FORMAT JSON) {}",
        media_files::RESOLVE_SCOPED_SQL
    ))
    .bind(DriverKind::Open115.as_str())
    .bind(pk.as_str())
    .bind(vec![t1.id().as_uuid()])
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let scoped = scoped.0.to_string();
    assert!(
        (scoped.contains("Index Scan") || scoped.contains("Index Only Scan"))
            && !scoped.contains("Seq Scan"),
        "{scoped}"
    );
    let shared: (serde_json::Value,) = sqlx::query_as(&format!(
        "EXPLAIN (FORMAT JSON) {}",
        media_files::RESOLVE_SHARED_SQL
    ))
    .bind(DriverKind::Open115.as_str())
    .bind(pk.as_str())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let shared = shared.0.to_string();
    assert!(
        shared.contains("idx_media_resolve_active") && shared.contains("Index Only Scan"),
        "shared hot path must use the partial covering index: {shared}"
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn media_file_transitions_missing_idempotence_and_path_uniqueness() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let t = task_for(&a, &format!("/mnt/{}", tag()));
    sync_tasks::insert(&pool, &t).await.unwrap();

    let f = writing_file(
        &t,
        &a,
        "3333333333333333333",
        Some("key333333333333333"),
        "Movies/x.strm",
    );
    assert_eq!(f.status(), FileStatus::Writing);
    media_files::insert(&pool, &f).await.unwrap();
    let stored = media_files::get_by_file_id(&pool, t.id(), "3333333333333333333")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored, f);

    // WRITING → ACTIVE bumps row_version; a stale expected version is rejected.
    let v2 = media_files::transition(
        &pool,
        f.id(),
        1,
        &media_files::Transition {
            status: FileStatus::Active,
            local_rel_path: Some("Movies/x.strm".into()),
            pending_target_path: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(v2, 2);
    assert!(
        media_files::transition(
            &pool,
            f.id(),
            1,
            &media_files::Transition {
                status: FileStatus::Deleted,
                local_rel_path: None,
                pending_target_path: None
            }
        )
        .await
        .unwrap()
        .is_none()
    );
    assert_eq!(
        media_files::get(&pool, f.id())
            .await
            .unwrap()
            .unwrap()
            .status(),
        FileStatus::Active
    );

    // ACTIVE → MOVING (intent) → CONFLICT_MOVE keeps the old path and the target.
    let v3 = media_files::transition(
        &pool,
        f.id(),
        2,
        &media_files::Transition {
            status: FileStatus::Moving,
            local_rel_path: Some("Movies/x.strm".into()),
            pending_target_path: Some("Movies/y.strm".into()),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let moving = media_files::get(&pool, f.id()).await.unwrap().unwrap();
    assert_eq!(
        (moving.status(), moving.pending_target_path()),
        (FileStatus::Moving, Some("Movies/y.strm"))
    );
    let v4 = media_files::transition(
        &pool,
        f.id(),
        v3,
        &media_files::Transition {
            status: FileStatus::ConflictMove,
            local_rel_path: Some("Movies/x.strm".into()),
            pending_target_path: Some("Movies/y.strm".into()),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(v4, 4);

    // Missing counter advances once per run_seq only.
    let r1 = media_files::advance_missing(&pool, f.id(), 10, v4)
        .await
        .unwrap()
        .unwrap();
    assert!(
        media_files::advance_missing(&pool, f.id(), 10, r1)
            .await
            .unwrap()
            .is_none(),
        "same run_seq must not double count"
    );
    let r2 = media_files::advance_missing(&pool, f.id(), 11, r1)
        .await
        .unwrap()
        .unwrap();
    assert!(r2 > r1);
    assert_eq!(
        media_files::get(&pool, f.id())
            .await
            .unwrap()
            .unwrap()
            .missing_scans(),
        2
    );
    // touch_seen resets the counter.
    media_files::touch_seen(
        &pool,
        t.id(),
        12,
        &["3333333333333333333".to_owned()],
        OffsetDateTime::now_utc(),
    )
    .await
    .unwrap();
    let seen = media_files::get(&pool, f.id()).await.unwrap().unwrap();
    assert_eq!((seen.missing_scans(), seen.last_seen_run_seq()), (0, 12));
    assert_eq!(
        seen.row_version(),
        r2 + 1,
        "touch_seen bumps row_version so pre-reappearance approval snapshots go stale"
    );

    // Owned-path uniqueness: a second ACTIVE row cannot claim the same path.
    let g = writing_file(
        &t,
        &a,
        "4444444444444444444",
        Some("key444444444444444"),
        "Movies/z.strm",
    );
    media_files::insert(&pool, &g).await.unwrap();
    media_files::transition(
        &pool,
        g.id(),
        1,
        &media_files::Transition {
            status: FileStatus::Active,
            local_rel_path: Some("Movies/z.strm".into()),
            pending_target_path: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let err = media_files::transition(
        &pool,
        g.id(),
        2,
        &media_files::Transition {
            status: FileStatus::Active,
            local_rel_path: Some("Movies/x.strm".into()),
            pending_target_path: None,
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, DbError::UniqueViolation(ref c) if c == "uq_media_files_owned_local_path"),
        "{err:?}"
    );
    // Two CONFLICT_CREATE rows with NULL paths are fine (NULLs are not indexed).
    let c1 = media_files::transition(
        &pool,
        g.id(),
        2,
        &media_files::Transition {
            status: FileStatus::ConflictCreate,
            local_rel_path: None,
            pending_target_path: None,
        },
    )
    .await
    .unwrap();
    assert!(c1.is_some());

    // Baseline counts (ACTIVE + CONFLICT_MOVE holding a path) → video=1, meta=0.
    let (video, meta) = media_files::baseline_counts(&pool, t.id()).await.unwrap();
    assert_eq!((video, meta), (1, 0));

    // Move matching lookups exclude DELETED.
    let hits =
        media_files::find_by_play_key(&pool, t.id(), &PlayKey::new("key333333333333333").unwrap())
            .await
            .unwrap();
    assert_eq!(hits.len(), 1);
}

#[tokio::test]
#[ignore]
async fn sync_runs_sequence_page_checkpoint_and_reconciliation() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let t = task_for(&a, &format!("/mnt/{}", tag()));
    sync_tasks::insert(&pool, &t).await.unwrap();

    // run_seq is allocated atomically and strictly monotonic.
    let r1 = sync_runs::start(&pool, t.id(), SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    let r2 = sync_runs::start(&pool, t.id(), SyncRunMode::Full, 3, 4)
        .await
        .unwrap();
    assert_eq!((r1.run_seq, r2.run_seq), (1, 2));
    let (_, seq) =
        sync_tasks::to_domain(sync_tasks::get_row(&pool, t.id()).await.unwrap().unwrap()).unwrap();
    assert_eq!(seq, 2);

    // Page-level atomic checkpoint: items + cursor land together.
    let items = (0..50)
        .map(|i| StagedItem {
            file_id: format!("{:019}", 1000 + i),
            play_key: Some(format!("k{i}")),
            file_category: FileCategory::Video,
            remote_rel_path: format!("Movies/{i}.mkv"),
            size_bytes: i as u64,
            sha1: None,
            remote_mtime: None,
        })
        .collect::<Vec<_>>();
    let cp = serde_json::json!({ "queue": ["dir-b"], "cursor": { "cid": "dir-a", "offset": 50 } });
    sync_runs::commit_page(&pool, r1.id, &items, &cp)
        .await
        .unwrap();
    let mut replay = items[0..10].to_vec();
    replay[3].remote_rel_path = "Movies/3-renamed.mkv".into(); // ON CONFLICT DO UPDATE refreshes
    sync_runs::commit_page(&pool, r1.id, &replay, &serde_json::json!({ "queue": [] }))
        .await
        .unwrap();
    let staged = sync_runs::staged_items(&pool, r1.id).await.unwrap();
    assert_eq!(staged.len(), 50, "replaying a page must not duplicate rows");
    assert!(
        staged
            .iter()
            .any(|s| s.remote_rel_path == "Movies/3-renamed.mkv")
    );
    let run = sync_runs::get(&pool, r1.id).await.unwrap().unwrap();
    assert_eq!(run.bfs_checkpoint, Some(serde_json::json!({ "queue": [] })));
    assert_eq!((run.baseline_video_count, run.baseline_meta_count), (0, 0));
    assert_eq!(run.status().unwrap(), SyncRunStatus::Running);

    sync_runs::set_status(&pool, r2.id, SyncRunStatus::Completed, None)
        .await
        .unwrap();
    let r2row = sync_runs::get(&pool, r2.id).await.unwrap().unwrap();
    assert_eq!(
        (r2row.status().unwrap(), r2row.finished_at.is_some()),
        (SyncRunStatus::Completed, true)
    );

    // Startup reconciliation: checkpointed RUNNING → PAUSED_COOLDOWN (staging kept);
    // un-checkpointed RUNNING → ABORTED_ERROR with staging cleared.
    sync_runs::clear_checkpoint(&pool, r1.id).await.unwrap(); // r1 becomes the "no checkpoint" case
    let r3 = sync_runs::start(&pool, t.id(), SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    sync_runs::commit_page(
        &pool,
        r3.id,
        &items[..5],
        &serde_json::json!({ "queue": ["x"] }),
    )
    .await
    .unwrap();
    let (paused, aborted) = sync_runs::reconcile_stale_running(
        &pool,
        &vane_db::PgLockManager::new(&pool),
        "restart during test",
    )
    .await
    .unwrap();
    assert!(paused >= 1 && aborted >= 1, "one of each in this test");
    assert_eq!(
        sync_runs::get(&pool, r1.id)
            .await
            .unwrap()
            .unwrap()
            .status()
            .unwrap(),
        SyncRunStatus::AbortedError
    );
    assert!(
        sync_runs::staged_items(&pool, r1.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        sync_runs::get(&pool, r3.id)
            .await
            .unwrap()
            .unwrap()
            .status()
            .unwrap(),
        SyncRunStatus::PausedCooldown
    );
    assert_eq!(
        sync_runs::staged_items(&pool, r3.id).await.unwrap().len(),
        5
    );
    assert!(
        sync_runs::paused_run(&pool, t.id())
            .await
            .unwrap()
            .is_some()
    );

    // cloud_dirs UNNEST upsert + prune.
    let dirs = (0..20)
        .map(|i| CloudDirRecord {
            dir_id: format!("{:019}", 5000 + i),
            parent_dir_id: Some("0".into()),
            remote_rel_path: format!("Shows/{i}"),
            remote_mtime: None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        cloud_dirs::upsert_many(&pool, t.id(), 7, &dirs)
            .await
            .unwrap(),
        20
    );
    assert_eq!(
        cloud_dirs::upsert_many(&pool, t.id(), 8, &dirs[..5])
            .await
            .unwrap(),
        5,
        "upsert updates in place"
    );
    assert_eq!(
        cloud_dirs::prune_before(&pool, t.id(), 8).await.unwrap(),
        15
    );

    // Pending deletes: freeze batch, partial-unique skip, resolve.
    let f = writing_file(
        &t,
        &a,
        "5555555555555555555",
        Some("key555555555555555"),
        "Movies/p.strm",
    );
    media_files::insert(&pool, &f).await.unwrap();
    media_files::transition(
        &pool,
        f.id(),
        1,
        &media_files::Transition {
            status: FileStatus::Active,
            local_rel_path: Some("Movies/p.strm".into()),
            pending_target_path: None,
        },
    )
    .await
    .unwrap();
    let req = |file: &MediaFile| pending_deletes::FreezeRequest {
        sync_run_id: r3.id.as_uuid(),
        sync_run_seq: r3.run_seq,
        media_file_id: file.id().as_uuid(),
        expected_row_version: file.row_version(),
        file_id: file.file_id().as_str().to_owned(),
        file_category: FileCategory::Video,
        local_root_snapshot: t.local_root().as_str().to_owned(),
        local_rel_path: "Movies/p.strm".into(),
    };
    assert_eq!(
        pending_deletes::freeze_many(
            &pool,
            t.id(),
            &[req(&media_files::get(&pool, f.id())
                .await
                .unwrap()
                .unwrap())]
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        pending_deletes::freeze_many(
            &pool,
            t.id(),
            &[req(&media_files::get(&pool, f.id())
                .await
                .unwrap()
                .unwrap())]
        )
        .await
        .unwrap(),
        0,
        "a file already pending is skipped"
    );
    let pending = pending_deletes::list_pending(&pool, t.id()).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert!(matches!(
        pending[0].resolution().unwrap(),
        PendingDeleteResolution::Pending
    ));
    let id = vane_core::ids::PendingDeleteId::from_uuid(pending[0].id);
    assert!(
        pending_deletes::resolve(
            &pool,
            id,
            PendingDeleteResolution::RejectedDiscarded,
            OffsetDateTime::now_utc()
        )
        .await
        .unwrap()
    );
    assert!(
        !pending_deletes::resolve(
            &pool,
            id,
            PendingDeleteResolution::ApprovedExecuted,
            OffsetDateTime::now_utc()
        )
        .await
        .unwrap(),
        "already resolved"
    );

    // Task records gate + bindings + cascade.
    assert!(sync_tasks::has_records(&pool, t.id()).await.unwrap());
    let s = server(&pool, &key).await;
    media_servers::set_task_bindings(&pool, t.id(), &[(s.id(), Some("lib1"))])
        .await
        .unwrap();
    let s2 = server(&pool, &key).await;
    media_servers::set_task_bindings(&pool, t.id(), &[(s.id(), None), (s2.id(), Some("lib2"))])
        .await
        .unwrap();
    let bindings = media_servers::bindings_for_task(&pool, t.id())
        .await
        .unwrap();
    assert_eq!(bindings.len(), 2);
    assert!(
        bindings
            .iter()
            .any(|b| b.media_server_id == s2.id().as_uuid()
                && b.library_id.as_deref() == Some("lib2"))
    );
    assert!(
        media_servers::delete(&pool, s.id()).await.unwrap(),
        "bindings must not block server deletion (CASCADE)"
    );
    assert_eq!(
        media_files::count_by_status(&pool, t.id()).await.unwrap(),
        vec![(FileStatus::Active.as_str().to_owned(), 1)]
    );
    assert!(sync_tasks::delete(&pool, t.id()).await.unwrap());
    assert!(
        media_files::get(&pool, f.id()).await.unwrap().is_none(),
        "media_files cascade with the task"
    );
}

#[tokio::test]
#[ignore]
async fn pending_delete_state_changes_land_in_single_transactions() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let t = task_for(&a, &format!("/tmp/vane-{}", tag()));
    sync_tasks::insert(&pool, &t).await.unwrap();
    let run = sync_runs::start(&pool, t.id(), SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    let now = OffsetDateTime::now_utc();
    let ids: Vec<MediaFile> = ["9001", "9002", "9003"]
        .iter()
        .map(|n| {
            writing_file(
                &t,
                &a,
                n,
                Some(&format!("pk{n}")),
                &format!("Movies/{n}.strm"),
            )
        })
        .collect();
    let mut active = Vec::new();
    for f in &ids {
        media_files::insert(&pool, f).await.unwrap();
        media_files::transition(
            &pool,
            f.id(),
            f.row_version(),
            &media_files::Transition {
                status: FileStatus::Active,
                local_rel_path: f.local_rel_path().map(str::to_owned),
                pending_target_path: None,
            },
        )
        .await
        .unwrap();
        active.push(media_files::get(&pool, f.id()).await.unwrap().unwrap());
    }
    let [a, b, c] = [active[0].clone(), active[1].clone(), active[2].clone()];

    // freeze_together: the row flips and the entry is written with the frozen
    // version; a candidate whose version is stale is skipped entirely.
    let n = pending_deletes::freeze_together(
        &pool,
        t.id(),
        run.id.as_uuid(),
        run.run_seq,
        t.local_root().as_str(),
        &[
            (a.clone(), a.row_version()),
            (b.clone(), b.row_version()),
            (c.clone(), 1),
        ],
    )
    .await
    .unwrap();
    assert_eq!(n, 2, "two frozen, the stale candidate skipped");
    let fa = media_files::get(&pool, a.id()).await.unwrap().unwrap();
    let fb = media_files::get(&pool, b.id()).await.unwrap().unwrap();
    let fc = media_files::get(&pool, c.id()).await.unwrap().unwrap();
    assert_eq!(fa.status(), FileStatus::DeleteFrozen);
    assert_eq!(fa.row_version(), a.row_version() + 1);
    assert_eq!(fb.status(), FileStatus::DeleteFrozen);
    assert_eq!(
        (fc.status(), fc.row_version()),
        (FileStatus::Active, c.row_version())
    );
    let pending = pending_deletes::list_pending(&pool, t.id()).await.unwrap();
    assert_eq!(pending.len(), 2);
    let entry = |media_file_id: MediaFileId| {
        pending
            .iter()
            .find(|p| p.media_file_id == media_file_id.as_uuid())
            .unwrap()
            .clone()
    };
    assert_eq!(entry(a.id()).expected_row_version as u64, fa.row_version());
    assert_eq!(entry(b.id()).expected_row_version as u64, fb.row_version());

    // approve_together is guarded by the frozen version: a miss writes nothing.
    assert!(
        pending_deletes::approve_together(
            &pool,
            vane_core::ids::PendingDeleteId::from_uuid(entry(a.id()).id),
            a.id(),
            a.row_version(),
            a.local_rel_path(),
            now
        )
        .await
        .unwrap()
        .is_none()
    );
    assert_eq!(
        media_files::get(&pool, a.id())
            .await
            .unwrap()
            .unwrap()
            .status(),
        FileStatus::DeleteFrozen
    );
    assert_eq!(
        pending_deletes::list_pending(&pool, t.id())
            .await
            .unwrap()
            .len(),
        2
    );
    let approved = pending_deletes::approve_together(
        &pool,
        vane_core::ids::PendingDeleteId::from_uuid(entry(a.id()).id),
        a.id(),
        fa.row_version(),
        fa.local_rel_path(),
        now,
    )
    .await
    .unwrap();
    assert_eq!(approved, Some(fa.row_version() + 1));
    let fa2 = media_files::get(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(
        (fa2.status(), fa2.local_rel_path()),
        (FileStatus::Deleted, fa.local_rel_path()),
        "path kept for the audit"
    );
    let audit = pending_deletes::list_for_file(&pool, a.id().as_uuid())
        .await
        .unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(
        audit[0].resolution().unwrap(),
        PendingDeleteResolution::ApprovedExecuted
    );

    // reject_together: back to ACTIVE protected + REJECTED_DISCARDED.
    let rejected = pending_deletes::reject_together(
        &pool,
        vane_core::ids::PendingDeleteId::from_uuid(entry(b.id()).id),
        b.id(),
        fb.row_version(),
        now,
    )
    .await
    .unwrap();
    assert_eq!(rejected, Some(fb.row_version() + 1));
    let fb2 = media_files::get(&pool, b.id()).await.unwrap().unwrap();
    assert_eq!(fb2.status(), FileStatus::Active);
    assert!(fb2.delete_protected() && fb2.missing_scans() == 0);
    assert_eq!(
        pending_deletes::list_for_file(&pool, b.id().as_uuid())
            .await
            .unwrap()[0]
            .resolution()
            .unwrap(),
        PendingDeleteResolution::RejectedDiscarded
    );
    assert!(
        pending_deletes::list_pending(&pool, t.id())
            .await
            .unwrap()
            .is_empty()
    );

    // A frozen file that comes back: row and entry settle together.
    let fc = media_files::get(&pool, c.id()).await.unwrap().unwrap();
    assert_eq!(
        pending_deletes::freeze_together(
            &pool,
            t.id(),
            run.id.as_uuid(),
            run.run_seq,
            t.local_root().as_str(),
            &[(fc.clone(), fc.row_version())]
        )
        .await
        .unwrap(),
        1
    );
    let fc2 = media_files::get(&pool, c.id()).await.unwrap().unwrap();
    assert!(
        pending_deletes::cancel_reappeared_together(
            &pool,
            c.id(),
            fc.row_version(),
            FileStatus::Active,
            fc.local_rel_path(),
            now
        )
        .await
        .unwrap()
        .is_none(),
        "stale version: nothing written"
    );
    assert_eq!(fc2.status(), FileStatus::DeleteFrozen);
    let cancelled = pending_deletes::cancel_reappeared_together(
        &pool,
        c.id(),
        fc2.row_version(),
        FileStatus::Active,
        fc2.local_rel_path(),
        now,
    )
    .await
    .unwrap();
    assert_eq!(cancelled, Some(fc2.row_version() + 1));
    assert_eq!(
        media_files::get(&pool, c.id())
            .await
            .unwrap()
            .unwrap()
            .status(),
        FileStatus::Active
    );
    assert_eq!(
        pending_deletes::list_for_file(&pool, c.id().as_uuid())
            .await
            .unwrap()[0]
            .resolution()
            .unwrap(),
        PendingDeleteResolution::AutoCancelledReappeared
    );
}

#[tokio::test]
#[ignore]
async fn domain_mapping_rejects_violating_rows() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let t = task_for(&a, &format!("/mnt/{}", tag()));
    sync_tasks::insert(&pool, &t).await.unwrap();
    // VIDEO without play_key cannot exist in the domain; the database happily stores it.
    sqlx::query("INSERT INTO media_files (task_id, account_id, driver_kind, file_id, file_category, remote_rel_path, size_bytes, status) VALUES ($1, $2, $3, $4, 'VIDEO', 'Movies/a.mkv', 1, 'ACTIVE')")
        .bind(t.id().as_uuid()).bind(a.id().as_uuid()).bind(DriverKind::Open115.as_str()).bind("9999999999999999999")
        .execute(&pool).await.unwrap();
    let row_id: Uuid = sqlx::query_scalar("SELECT id FROM media_files WHERE task_id = $1")
        .bind(t.id().as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        media_files::get(&pool, MediaFileId::from_uuid(row_id))
            .await
            .is_err(),
        "rehydrate must reject a VIDEO row without play_key"
    );
    assert_eq!(
        media_files::count_by_status(&pool, t.id()).await.unwrap(),
        vec![("ACTIVE".to_owned(), 1)]
    );
}

#[tokio::test]
#[ignore]
async fn operator_alerts_lease_cool_down_and_recheck_current_conditions() {
    use vane_core::enums::AccountStatus;
    use vane_db::repos::alerts::{self, AlertKind::*};
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        migrate(&pool).await.unwrap();
        let k = key();
        let a = account(&pool, &k).await;
        let id = a.id();
        sqlx::query(
            "UPDATE accounts SET refresh_token_expires_at=now()+interval '2 days' WHERE id=$1",
        )
        .bind(id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let (left, right) = tokio::join!(
            alerts::claim(&pool, RefreshExpiring),
            alerts::claim(&pool, RefreshExpiring)
        );
        let mut held = [left.unwrap(), right.unwrap()].into_iter().flatten();
        let first = held.next().unwrap();
        assert!(held.next().is_none(), "only one delivery lease");
        assert_eq!(first.id, id.as_uuid());
        assert!(first.expires_at.is_some());
        // A worker that never acknowledges becomes eligible again after its short lease.
        sqlx::query("UPDATE accounts SET expiry_alert_after=now()-interval '1 second' WHERE id=$1")
            .bind(first.id)
            .execute(&pool)
            .await
            .unwrap();
        let retry = alerts::claim(&pool, RefreshExpiring)
            .await
            .unwrap()
            .unwrap();
        alerts::acknowledge(&pool, RefreshExpiring, &first)
            .await
            .unwrap();
        let due: OffsetDateTime =
            sqlx::query_scalar("SELECT expiry_alert_after FROM accounts WHERE id=$1")
                .bind(first.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            due, retry.claimed_until,
            "an old worker cannot consume a newer lease"
        );
        alerts::acknowledge(&pool, RefreshExpiring, &retry)
            .await
            .unwrap();
        let due: OffsetDateTime =
            sqlx::query_scalar("SELECT expiry_alert_after FROM accounts WHERE id=$1")
                .bind(first.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(due > OffsetDateTime::now_utc() + time::Duration::hours(23));
        assert!(
            alerts::claim(&pool, RefreshExpiring)
                .await
                .unwrap()
                .is_none()
        );
        accounts::set_status(&pool, id, AccountStatus::ReauthRequired)
            .await
            .unwrap();
        let alert = alerts::claim(&pool, ReauthRequired).await.unwrap().unwrap();
        assert_eq!(alert.name, a.name());
        alerts::acknowledge(&pool, ReauthRequired, &alert)
            .await
            .unwrap();
        accounts::set_status(&pool, id, AccountStatus::ReauthRequired)
            .await
            .unwrap();
        assert!(
            alerts::claim(&pool, ReauthRequired)
                .await
                .unwrap()
                .is_none()
        );
        accounts::reauthorize(&pool, id, &creds("new"), &k)
            .await
            .unwrap();
        assert!(
            alerts::claim(&pool, ReauthRequired)
                .await
                .unwrap()
                .is_none()
        );
        accounts::set_status(&pool, id, AccountStatus::ReauthRequired)
            .await
            .unwrap();
        assert!(
            alerts::claim(&pool, ReauthRequired)
                .await
                .unwrap()
                .is_some()
        );
        let task = task_for(&a, "/media/alerts");
        sync_tasks::insert(&pool, &task).await.unwrap();
        let run = sync_runs::start(&pool, task.id(), SyncRunMode::Full, 2, 0)
            .await
            .unwrap();
        let mut entries = Vec::new();
        for raw in ["12", "13"] {
            let file = writing_file(&task, &a, raw, Some(raw), &format!("{raw}.strm"));
            media_files::insert(&pool, &file).await.unwrap();
            entries.push(pending_deletes::FreezeRequest {
                sync_run_id: run.id.as_uuid(),
                sync_run_seq: run.run_seq,
                media_file_id: file.id().as_uuid(),
                expected_row_version: 1,
                file_id: raw.into(),
                file_category: FileCategory::Video,
                local_root_snapshot: "/media/alerts".into(),
                local_rel_path: format!("{raw}.strm"),
            });
        }
        pending_deletes::freeze_many(&pool, task.id(), &entries)
            .await
            .unwrap();
        let frozen = alerts::claim(&pool, PendingDeletes).await.unwrap().unwrap();
        assert_eq!(frozen.id, task.id().as_uuid());
        assert_eq!(frozen.pending_count, Some(2));
        assert!(
            alerts::claim(&pool, PendingDeletes)
                .await
                .unwrap()
                .is_none()
        );
        sqlx::query("UPDATE pending_deletes SET resolution=$1 WHERE task_id=$2")
            .bind(PendingDeleteResolution::RejectedDiscarded.as_str())
            .bind(frozen.id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE sync_tasks SET pending_alert_after=NULL WHERE id=$1")
            .bind(frozen.id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            alerts::claim(&pool, PendingDeletes)
                .await
                .unwrap()
                .is_none()
        );
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn resolver_isolation_columns_roundtrip_uniqueness_and_checked_rehydration() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let original = server(&pool, &key).await;
    let mut row = media_servers::get(&pool, original.id())
        .await
        .unwrap()
        .unwrap();
    assert!(row.resolver_host.is_none());
    assert_eq!(row.resolver_allow_cidrs, serde_json::json!([]));
    let host = format!("resolver-{}.internal", tag());
    row.resolver_host = Some(host.to_ascii_uppercase());
    row.resolver_allow_cidrs = serde_json::json!(["::ffff:10.2.0.7/120", "2001:db8::7/64"]);
    let domain = row.into_domain(&key).unwrap();
    media_servers::update(&pool, &domain, &key).await.unwrap();
    let row = media_servers::get(&pool, original.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.resolver_host.as_deref(), Some(host.as_str()));
    assert_eq!(
        row.resolver_allow_cidrs,
        serde_json::json!(["10.2.0.0/24", "2001:db8::/64"])
    );
    let other = server(&pool, &key).await;
    let mut duplicate = media_servers::get(&pool, other.id())
        .await
        .unwrap()
        .unwrap();
    duplicate.resolver_host = Some(host);
    assert!(matches!(
        media_servers::update(&pool, &duplicate.into_domain(&key).unwrap(), &key).await,
        Err(DbError::UniqueViolation(_))
    ));
    let mut invalid = row.clone();
    invalid.resolver_allow_cidrs = serde_json::json!(["10.2.0.7/33"]);
    assert!(invalid.into_domain(&key).is_err());
    media_servers::delete(&pool, original.id()).await.unwrap();
    media_servers::delete(&pool, other.id()).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn progress_skips_busy_audit_rows_and_cannot_change_cancellation_or_checkpoint() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let key = support::key();
    let account = support::account(&pool, &key).await;
    let task = support::task_for(&account, "/tmp/progress-observer");
    sync_tasks::insert(&pool, &task).await.unwrap();
    let run = sync_runs::start(&pool, task.id(), SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    let checkpoint = serde_json::json!({"queue":[]});
    sync_runs::commit_page(&pool, run.id, &[], &checkpoint)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM sync_runs WHERE id=$1 FOR UPDATE")
        .bind(run.id.as_uuid())
        .execute(&mut *tx)
        .await
        .unwrap();
    let stats = serde_json::json!({"pages":2});
    let progress = serde_json::json!({"stage":"LISTING"});
    tokio::time::timeout(
        Duration::from_secs(1),
        sync_runs::save_progress(&pool, run.id, &stats, &progress),
    )
    .await
    .unwrap()
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        sync_runs::get(&pool, run.id)
            .await
            .unwrap()
            .unwrap()
            .progress,
        serde_json::json!({})
    );
    sync_runs::request_cancel(&pool, run.id).await.unwrap();
    sync_runs::save_progress(&pool, run.id, &stats, &progress)
        .await
        .unwrap();
    let row = sync_runs::get(&pool, run.id).await.unwrap().unwrap();
    assert_eq!(row.progress, progress);
    assert_eq!(row.stats, stats);
    assert_eq!(row.bfs_checkpoint, Some(checkpoint));
    assert!(row.cancel_requested);
    assert_eq!(row.status, "RUNNING");
    assert!(row.finished_at.is_none());
    sync_tasks::delete(&pool, task.id()).await.unwrap();
    accounts::delete(&pool, account.id()).await.unwrap();
}
