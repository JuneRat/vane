#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Startup reconciliation of `sync_runs` against the task advisory lock
//! (database.md §2.8 "无活跃锁的残留"): `#[ignore]`, PostgreSQL 18, skipped
//! without `VANE_TEST_DATABASE_URL`. Lives in its own binary so it never
//! shares a process with the suites whose live runs it would otherwise probe.
//!
//! Test-only crate: helpers may `unwrap()`.
use vane_library::enums::{SyncRunMode, SyncRunStatus};

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_cloud::account::Account;
use vane_core::{
    enums::DriverKind,
    ids::{AccountId, FileId, TaskId},
    secret::SecretString,
};
use vane_db::{
    LockDomain, PgAdvisoryLockGuard, connect, migrate,
    repos::{sync_runs, sync_tasks},
};
use vane_library::entity::SyncTask;

async fn pool() -> Option<PgPool> {
    let Some(url) = std::env::var("VANE_TEST_DATABASE_URL").ok() else {
        eprintln!("VANE_TEST_DATABASE_URL not set — skipping PostgreSQL integration test");
        return None;
    };
    let pool = connect(&url).await.unwrap();
    migrate(&pool).await.unwrap();
    Some(pool)
}

fn tag() -> String {
    Uuid::now_v7().simple().to_string()
}

/// An account + task with one `RUNNING` run — what a crash mid-run leaves
/// behind after the caller releases the preparation lock.
async fn crashed_run(pool: &PgPool) -> (TaskId, Uuid, PgAdvisoryLockGuard) {
    let now = OffsetDateTime::now_utc();
    let account = Account::register(
        &format!("acct-{}", tag()),
        DriverKind::Open115,
        vane_cloud::credentials::Credentials::new(
            SecretString::new("access"),
            SecretString::new("refresh"),
            now + time::Duration::hours(2),
            now + time::Duration::days(365),
        )
        .unwrap(),
    )
    .unwrap();
    let account_id: AccountId = account.id();
    let enc = vane_db::rows::seal_credentials(
        &vane_core::crypto::MasterKey::from_high_entropy([7u8; 32]),
        account_id,
        account.credentials(),
    )
    .unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, name, driver_kind, status, credentials_enc, refresh_token_expires_at)
         VALUES ($1, $2, $3, 'ACTIVE', $4, $5)",
    )
    .bind(account_id.as_uuid())
    .bind(account.name())
    .bind(DriverKind::Open115.as_str())
    .bind(enc)
    .bind(account.credentials().refresh_token_expires_at())
    .execute(pool)
    .await
    .unwrap();
    let task = SyncTask::create(
        &format!("task-{}", tag()),
        account_id,
        FileId::new("0").unwrap(),
        "/",
        &format!("/mnt/{}", tag()),
        &[],
        240,
    )
    .unwrap();
    sync_tasks::insert(pool, &task).await.unwrap();
    // Sibling reconciliation is database-wide. Keep our task live until its
    // complete crash state is ready, so it cannot archive a half-built fixture.
    let guard = PgAdvisoryLockGuard::acquire(pool, LockDomain::SyncTask, task.id().as_uuid())
        .await
        .unwrap();
    let run = sync_runs::start(pool, task.id(), SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    (task.id(), run.id.as_uuid(), guard)
}

async fn status_of(pool: &PgPool, run: Uuid) -> (SyncRunStatus, Option<String>) {
    let row = sync_runs::get(pool, vane_core::ids::SyncRunId::from_uuid(run))
        .await
        .unwrap()
        .unwrap();
    (row.status().unwrap(), row.error_summary)
}

/// A completed pass can have skipped a task still owned by a sibling pass.
/// Wait for that owner to commit before reading the fixture's final status.
async fn reconciled_status_of(
    pool: &PgPool,
    task: TaskId,
    run: Uuid,
) -> (SyncRunStatus, Option<String>) {
    let guard = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        PgAdvisoryLockGuard::acquire(pool, LockDomain::SyncTask, task.as_uuid()),
    )
    .await
    .expect("sibling reconciliation must release the fixture task")
    .unwrap();
    let status = status_of(pool, run).await;
    assert!(guard.unlock().await.unwrap());
    status
}

#[tokio::test]
#[ignore]
async fn reconciliation_leaves_runs_of_locked_tasks_alone() {
    let Some(pool) = pool().await else { return };
    let (task, run, guard) = crashed_run(&pool).await;
    assert_eq!(status_of(&pool, run).await.0, SyncRunStatus::Running);

    // A live run holds the task lock: reconciliation must not touch its rows
    // — this is the "无活跃锁" rule, and the regression that used to abort
    // every RUNNING row on any process start (e.g. a second instance booting
    // against the same database). Totals are not asserted: reconciliation is
    // database-wide and sibling tests leave their own leftovers behind.
    sync_runs::reconcile_stale_running(
        &pool,
        &vane_db::PgLockManager::new(&pool),
        "process restart",
    )
    .await
    .unwrap();
    assert_eq!(
        status_of(&pool, run).await,
        (SyncRunStatus::Running, None),
        "locked task is skipped"
    );
    assert!(
        guard.unlock().await.unwrap(),
        "probe released the lock it took"
    );

    // Lock free → the row is a genuine leftover and gets archived (possibly
    // already by the sibling test's concurrent pass; wait for its lock below).
    sync_runs::reconcile_stale_running(
        &pool,
        &vane_db::PgLockManager::new(&pool),
        "process restart",
    )
    .await
    .unwrap();
    assert_eq!(
        reconciled_status_of(&pool, task, run).await,
        (
            SyncRunStatus::AbortedError,
            Some("process restart".to_owned())
        )
    );
    // A later pass never re-reconciles a terminal row.
    sync_runs::reconcile_stale_running(&pool, &vane_db::PgLockManager::new(&pool), "second pass")
        .await
        .unwrap();
    assert_eq!(
        reconciled_status_of(&pool, task, run).await,
        (
            SyncRunStatus::AbortedError,
            Some("process restart".to_owned())
        ),
        "terminal rows keep their first verdict"
    );
}

#[tokio::test]
#[ignore]
async fn reconciliation_pauses_checkpointed_runs_and_cleans_their_staging() {
    let Some(pool) = pool().await else {
        return;
    };
    // Two crashed tasks: one resumable (checkpoint + staging rows), one not.
    let (t1, r1, g1) = crashed_run(&pool).await;
    let (t2, r2, g2) = crashed_run(&pool).await;
    sync_runs::commit_page(
        &pool,
        vane_core::ids::SyncRunId::from_uuid(r1),
        &[vane_db::rows::StagedItem {
            file_id: "1".into(),
            play_key: None,
            file_category: vane_library::enums::FileCategory::Video,
            remote_rel_path: "a.mkv".into(),
            size_bytes: 1,
            sha1: None,
            remote_mtime: None,
        }],
        &serde_json::json!({"queue": [], "cursors": [null]}),
    )
    .await
    .unwrap();
    assert!(g1.unlock().await.unwrap());
    assert!(g2.unlock().await.unwrap());

    // Reconciliation is database-wide and the sibling test runs its own pass
    // concurrently, so totals are meaningless here — only our two rows matter.
    // A busy task is skipped, so wait for its owner before asserting below.
    sync_runs::reconcile_stale_running(
        &pool,
        &vane_db::PgLockManager::new(&pool),
        "process restart",
    )
    .await
    .unwrap();
    let (r1_status, r1_reason) = reconciled_status_of(&pool, t1, r1).await;
    assert_eq!(r1_status, SyncRunStatus::PausedCooldown);
    assert!(
        r1_reason
            .as_deref()
            .is_some_and(|r| r.contains("restart") || r.contains("second pass")),
        "checkpointed run paused with a restart reason: {r1_reason:?}"
    );
    assert_eq!(
        reconciled_status_of(&pool, t2, r2).await.0,
        SyncRunStatus::AbortedError
    );
    // Staging rows of the paused run survive (they are its resume state).
    let staged: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sync_run_items WHERE sync_run_id = $1")
            .bind(r1)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(staged, 1);
    assert!(
        !sync_runs::list_for_task(&pool, t1, 5)
            .await
            .unwrap()
            .is_empty(),
        "task t1 is still listed"
    );
}
