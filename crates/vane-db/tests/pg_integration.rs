//! PostgreSQL 18 integration tests (docs/database.md §1). Marked `#[ignore]`;
//! CI runs them against `postgres:18-alpine` with `VANE_TEST_DATABASE_URL`.
//! Without the variable they return immediately, so `cargo test -- --ignored`
//! on a database-less machine stays green.

use std::{sync::Arc, time::Duration};

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::{
    credentials::{CredentialStore, CredentialStoreError, Credentials},
    crypto::MasterKey,
    entity::{Account, MediaFile, MediaServer, SyncTask, UpstreamUrl},
    enums::{
        DriverKind, FileCategory, FileStatus, PendingDeleteResolution, ServerKind, SyncRunMode,
        SyncRunStatus,
    },
    ids::{AccountId, FileId, MediaFileId, PlayKey, TaskId},
    secret::SecretString,
};
use vane_db::{
    DbError, LockDomain, PgAdvisoryLockGuard, PgCredentialStore, connect, migrate,
    pool::assert_server_capabilities,
    repos::{
        accounts, cloud_dirs, media_files, media_servers, pending_deletes, sync_runs, sync_tasks,
    },
    rows::{CloudDirRecord, ResolveOutcome, StagedItem, fail_closed_select},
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
            OffsetDateTime::now_utc(),
        )
        .unwrap()
    }
}

use support::*;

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
    assert_eq!(loaded.token_version, 1);
    assert_eq!(loaded.credentials, *a.credentials());

    // CAS: wrong version is rejected without touching the row.
    let fresh = creds("fresh");
    assert!(matches!(
        store.store_refreshed(a.id(), 7, &fresh).await.unwrap_err(),
        CredentialStoreError::VersionConflict {
            expected_version: 7,
            ..
        }
    ));
    assert_eq!(store.load(a.id()).await.unwrap().token_version, 1);

    // CAS: correct version applies and bumps.
    store.store_refreshed(a.id(), 1, &fresh).await.unwrap();
    let loaded = store.load(a.id()).await.unwrap();
    assert_eq!(loaded.token_version, 2);
    assert_eq!(loaded.credentials, fresh);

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
    assert!(matches!(err, CredentialStoreError::Backend(_)));
    assert!(rendered.contains("authentication failed"), "{rendered}");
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
    assert_eq!(store.load(a.id()).await.unwrap().token_version, 2);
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
async fn cooldowns_are_written_per_channel() {
    let Some(pool) = pool().await else { return };
    let key = key();
    let a = account(&pool, &key).await;
    let sync_until = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    let refresh_until = OffsetDateTime::from_unix_timestamp(1_800_003_600).unwrap();

    accounts::set_sync_cooldown(&pool, a.id(), Some(sync_until))
        .await
        .unwrap();
    accounts::set_refresh_cooldown(&pool, a.id(), Some(refresh_until))
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(
        (q.sync_cooldown_until, q.refresh_cooldown_until),
        (Some(sync_until), Some(refresh_until)),
        "writing one channel must not wipe the other"
    );
    accounts::set_sync_cooldown(&pool, a.id(), None)
        .await
        .unwrap();
    let q = accounts::quota_state(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(
        (q.sync_cooldown_until, q.refresh_cooldown_until),
        (None, Some(refresh_until)),
        "clearing one channel leaves the other in place"
    );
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
    let (paused, aborted) = sync_runs::reconcile_stale_running(&pool, "restart during test")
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
