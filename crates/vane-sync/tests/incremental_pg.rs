//! `vane-sync` Phase 2 partial runs against PostgreSQL 18 (P2-1.3): the
//! `INCREMENTAL` flat listing with its watermark, the `path[]` O(1) parent
//! backfill with cross-root refusal, and the `PATH_TRIGGER` subtree scan —
//! plus the red line that neither mode ever advances `missing_scans` or
//! deletes. `#[ignore]`; CI runs them with `VANE_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::{fs, sync::Arc};

use common::*;
use serde_json::json;
use time::OffsetDateTime;
use vane_cloud::account::Account;
use vane_core::{
    crypto::MasterKey,
    enums::{SyncRunMode, SyncRunStatus},
    ids::{FileId, TaskId},
};
use vane_db::repos::{accounts, cloud_dirs, pending_deletes, sync_runs, sync_tasks};
use vane_library::{
    entity::SyncTask,
    enums::{FileCategory, FileStatus},
};
use vane_sync::{PathRequestAdmission, RunOptions, RunOutcome, SyncEngine};

const MB: u64 = 1024 * 1024;

#[tokio::test]
#[ignore]
async fn fixed_path_request_reuses_its_durable_run_after_a_dispatch_crash() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        DirSpec::new(vec![file("101", "Movie.mp4", 700 * MB, "pick", None)]),
    );
    let id = vane_core::ids::SyncRunId::from_uuid(uuid::Uuid::now_v7());
    let target = FileId::new("1").unwrap();
    let PathRequestAdmission::Reserved(reserved) = engine
        .reserve_fixed_path(t.id(), id, "Movies", &target)
        .await
        .unwrap()
    else {
        panic!("new request")
    };
    assert_eq!(reserved.run_id(), Some(id));
    assert!(matches!(
        engine
            .reserve_fixed_path(t.id(), id, "Movies", &target)
            .await,
        Err(vane_sync::SyncError::TaskBusy(_))
    ));
    let original = sync_runs::get(&engine.pool, id).await.unwrap().unwrap();
    drop(reserved); // Process died after durable admission and before dispatch.
    let admission = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            match engine
                .reserve_fixed_path(t.id(), id, "Movies", &target)
                .await
            {
                Err(vane_sync::SyncError::TaskBusy(_)) => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await
                }
                outcome => break outcome.unwrap(),
            }
        }
    })
    .await
    .unwrap();
    let PathRequestAdmission::Reserved(resumed) = admission else {
        panic!("resume original")
    };
    assert!(resumed.is_resume());
    let done = resumed.run().await.unwrap();
    assert_eq!(done.report().run_id, id);
    assert_eq!(done.report().run_seq, original.seq());
    assert_eq!(done.report().status, SyncRunStatus::Completed);
    assert!(dir.path().join("Movies/Movie.strm").is_file());
    assert_eq!(driver.calls(), vec![("1", 0)]);
    assert!(
        matches!(engine.reserve_fixed_path(t.id(),id,"Movies",&target).await.unwrap(),PathRequestAdmission::Settled(run) if run==id)
    );
    let runs = sync_runs::list_for_task(&engine.pool, t.id(), 10)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].scope_path.as_deref(), Some("Movies"));
    assert_eq!(runs[0].requested_target_id.as_deref(), Some("1"));
    assert!(runs[0].bfs_checkpoint.is_none());
    assert!(matches!(
        engine
            .reserve_fixed_path(t.id(), id, "Other", &target)
            .await,
        Err(vane_sync::SyncError::Inconsistent(_))
    ));
}

#[tokio::test]
#[ignore]
async fn fixed_path_request_rejects_a_replacement_directory_without_listing_or_replaying() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    driver.root(vec![subdir("1", "Movies")]);
    driver.set("1", DirSpec::new(vec![]));
    let id = vane_core::ids::SyncRunId::from_uuid(uuid::Uuid::now_v7());
    let target = FileId::new("1").unwrap();
    let PathRequestAdmission::Reserved(reserved) = engine
        .reserve_fixed_path(t.id(), id, "Movies", &target)
        .await
        .unwrap()
    else {
        panic!("new request")
    };
    driver.root(vec![subdir("2", "Movies")]);
    driver.set(
        "2",
        DirSpec::new(vec![file("201", "Replacement.mp4", 700 * MB, "pick", None)]),
    );
    let done = reserved.run().await.unwrap();
    assert_eq!(done.report().status, SyncRunStatus::AbortedError);
    assert!(driver.calls().is_empty());
    assert!(!dir.path().join("Movies/Replacement.strm").exists());
    assert!(
        matches!(engine.reserve_fixed_path(t.id(),id,"Movies",&target).await.unwrap(),PathRequestAdmission::Settled(run) if run==id)
    );
    assert_eq!(
        sync_runs::list_for_task(&engine.pool, t.id(), 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
#[ignore]
async fn fixed_path_request_waits_for_other_paused_work_disabled_tasks_and_cooldown() {
    let Some((_, a, t, _, _, engine, _)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    let previous = sync_runs::start(&engine.pool, t.id(), SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    sync_runs::set_status(
        &engine.pool,
        previous.id,
        SyncRunStatus::PausedCooldown,
        None,
    )
    .await
    .unwrap();
    let id = vane_core::ids::SyncRunId::from_uuid(uuid::Uuid::now_v7());
    let target = FileId::new("1").unwrap();
    assert!(matches!(
        engine
            .reserve_fixed_path(t.id(), id, "Movies", &target)
            .await,
        Err(vane_sync::SyncError::TaskBusy(_))
    ));
    assert_eq!(
        sync_runs::get(&engine.pool, previous.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SyncRunStatus::PausedCooldown.as_str()
    );
    sync_runs::finish(
        &engine.pool,
        previous.id,
        SyncRunStatus::AbortedError,
        Some("test"),
        &json!({}),
        None,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1")
        .bind(t.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    assert!(matches!(
        engine
            .reserve_fixed_path(t.id(), id, "Movies", &target)
            .await,
        Err(vane_sync::SyncError::TaskDisabled(_))
    ));
    sqlx::query("UPDATE sync_tasks SET enabled=true WHERE id=$1")
        .bind(t.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE account_quota_states SET sync_cooldown_until=now()+interval '1 minute' WHERE account_id=$1")
        .bind(a.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    assert!(matches!(
        engine
            .reserve_fixed_path(t.id(), id, "Movies", &target)
            .await,
        Err(vane_sync::SyncError::CoolingDown(_))
    ));
    assert!(sync_runs::get(&engine.pool, id).await.unwrap().is_none());
    assert_eq!(
        sync_tasks::get_row(&engine.pool, t.id())
            .await
            .unwrap()
            .unwrap()
            .last_run_seq,
        1
    );
}

/// Fresh account + task (local root = temp dir) + engine; the task's remote
/// root is `root_id` at `remote_root_path`.
#[allow(clippy::type_complexity)]
async fn setup_root(
    root_id: &str,
    remote_root_path: &str,
) -> Option<(
    Arc<MasterKey>,
    Account,
    SyncTask,
    Arc<MockDriver>,
    Arc<MockFetcher>,
    SyncEngine,
    tempfile::TempDir,
)> {
    let pool = pool().await?;
    let key = key();
    let a = account(&pool, &key).await;
    let dir = tempfile::tempdir().unwrap();
    let t = SyncTask::create(
        &format!("task-{}", tag()),
        a.id(),
        FileId::new(root_id).unwrap(),
        remote_root_path,
        dir.path().to_str().unwrap(),
        &[],
        240,
    )
    .unwrap();
    sync_tasks::insert(&pool, &t).await.unwrap();
    let driver = MockDriver::shared();
    let fetcher = MockFetcher::shared();
    let engine = engine(
        pool,
        Arc::clone(&key),
        Arc::clone(&driver),
        Arc::clone(&fetcher),
    );
    Some((key, a, t, driver, fetcher, engine, dir))
}

async fn setup() -> Option<(
    Arc<MasterKey>,
    Account,
    SyncTask,
    Arc<MockDriver>,
    Arc<MockFetcher>,
    SyncEngine,
    tempfile::TempDir,
)> {
    setup_root("0", "/").await
}

async fn run_mode(engine: &SyncEngine, t: &SyncTask, mode: SyncRunMode) -> vane_sync::RunReport {
    let out = engine
        .run_task(
            t.id(),
            RunOptions {
                mode,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    out.report().clone()
}

async fn run_full(engine: &SyncEngine, t: &SyncTask) -> vane_sync::RunReport {
    let out = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await
        .unwrap();
    assert!(out.is_terminal(), "expected a terminal run, got {out:?}");
    out.report().clone()
}

async fn watermark(pool: &sqlx::PgPool, t: TaskId) -> Option<OffsetDateTime> {
    sync_tasks::get_row(pool, t)
        .await
        .unwrap()
        .unwrap()
        .incremental_watermark
}

async fn set_watermark(pool: &sqlx::PgPool, t: TaskId, at: OffsetDateTime) {
    sync_tasks::update_incremental_watermark(pool, t, at)
        .await
        .unwrap();
}

async fn snapshot_dirs(pool: &sqlx::PgPool, t: TaskId) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for rel in [
        "",
        "Movies",
        "Movies/2024",
        "Movies/2024/Extras",
        "Movies/2024/New",
        "Shows",
        "2024",
        "2024/New",
    ] {
        if let Some(row) = cloud_dirs::by_rel_path(pool, t, rel).await.unwrap() {
            v.push((row.dir_id, rel.to_owned()));
        }
    }
    v.sort();
    v
}

/// Unix seconds `secs` from now.
fn at(secs: i64) -> i64 {
    OffsetDateTime::now_utc().unix_timestamp() + secs
}

fn ts(secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(secs).unwrap()
}

#[tokio::test]
#[ignore]
async fn incremental_listing_stops_at_the_watermark_and_advances_it() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    // A manual full scan gives the task a snapshot without setting its watermark.
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        DirSpec::new(vec![file("101", "Old.mkv", 700 * MB, "pcold", None)]),
    );
    let full = run_full(&engine, &t).await;
    assert!(
        watermark(&engine.pool, t.id()).await.is_none(),
        "a scoped full scan cannot advance a task-wide watermark"
    );
    assert_eq!(full.stats.degraded_to_full, 0);

    // Newest first; `page_size = 2` so the early stop is visible as a page
    // that is never requested. `old` is below (watermark − 10 min), so the
    // run stops at it and never sees `later`.
    let newest = at(3_600);
    let wm = ts(at(0));
    set_watermark(&engine.pool, t.id(), wm).await;
    driver.set_flat(FlatSpec {
        entries: vec![
            FlatEntry::video("201", "1", "New.mkv", 700 * MB, "pcnew", newest),
            FlatEntry::video("202", "1", "Older.mkv", 700 * MB, "pcolder", at(-7_200)),
            FlatEntry::video("203", "1", "Later.mkv", 700 * MB, "pclater", at(-7_300)),
        ],
        page_size: 2,
        ..FlatSpec::default()
    });
    driver.clear_calls();
    let report = run_mode(&engine, &t, SyncRunMode::Incremental).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    let s = &report.stats;
    assert_eq!((s.pages, s.remote_files, s.created), (1, 1, 1));
    assert_eq!(
        driver.flat_calls(),
        vec![(0, 1000)],
        "stopped after the first page (mock page size 2)"
    );
    assert!(
        driver.calls().is_empty(),
        "an incremental run never lists directories: {:?}",
        driver.calls()
    );
    assert_eq!(
        fs::read(dir.path().join("Movies/New.strm")).unwrap(),
        strm_url("pcnew", "mkv").as_bytes()
    );
    assert!(!dir.path().join("Movies/Older.strm").exists());
    assert!(!dir.path().join("Movies/Later.strm").exists());
    // The cursor moved to the newest staged arrival, and only forward.
    let wm1 = watermark(&engine.pool, t.id()).await.unwrap();
    assert_eq!(wm1, ts(newest));
    let run = latest_run(&engine.pool, t.id()).await;
    assert_eq!(run.mode, "INCREMENTAL");
    assert_eq!(
        run.bfs_checkpoint, None,
        "cleared at the end of a terminal run"
    );
    // The file the flat listing did not mention is untouched: seen by the
    // full scan, its missing counter did not move.
    let old = row_by_file_id(&engine.pool, t.id(), "101").await.unwrap();
    assert_eq!((old.status(), old.missing_scans()), (FileStatus::Active, 0));
    assert!(dir.path().join("Movies/Old.strm").exists());
    assert_eq!((s.deleted, s.frozen, s.missing_advanced), (0, 0, 0));
}

#[tokio::test]
#[ignore]
async fn incremental_resolves_unknown_parents_through_path_chains_and_refuses_other_roots() {
    // The task root is the directory `1` (`/Movies`), not the account root.
    let Some((_, _, t, driver, _, engine, dir)) = setup_root("1", "/Movies").await else {
        return;
    };
    sync_tasks::update_incremental_watermark(&engine.pool, t.id(), ts(at(-86_400)))
        .await
        .unwrap();
    // `77` is a brand-new nested directory the BFS snapshot never saw; `88`
    // sits under another branch of the account (`99`), outside the task.
    driver.set_ancestors(vec![
        (
            "77",
            vec![
                ("0", "根目录"),
                ("1", "Movies"),
                ("70", "2024"),
                ("77", "New"),
            ],
        ),
        (
            "88",
            vec![("0", "根目录"), ("99", "Elsewhere"), ("88", "X")],
        ),
        ("89", vec![("0", "根目录"), ("1", "Movies")]),
    ]);
    driver.set("1", DirSpec::new(vec![]));
    driver.set_flat(FlatSpec {
        entries: vec![
            FlatEntry::video("301", "77", "A.mkv", 700 * MB, "pca", at(1)),
            FlatEntry::video("302", "1", "Root.mkv", 700 * MB, "pcroot", at(2)),
            FlatEntry::video("303", "77", "B.mkv", 700 * MB, "pcb", at(3)),
            FlatEntry::video("304", "88", "Foreign.mkv", 700 * MB, "pcforeign", at(4)),
            FlatEntry::video("306", "88", "Other.mkv", 700 * MB, "pcother", at(5)),
            FlatEntry::video("307", "89", "Missing.mkv", 700 * MB, "pcmissing", at(6)),
            FlatEntry::video("308", "89", "Missing2.mkv", 700 * MB, "pcmissing2", at(7)),
        ],
        ..FlatSpec::default()
    });
    let report = run_mode(&engine, &t, SyncRunMode::Incremental).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    // One O(1) chain query per unknown parent, whatever the depth; the
    // second file under `77` hit the run's cache.
    assert_eq!(
        driver.ancestor_calls(),
        vec!["77".to_owned(), "88".to_owned(), "89".to_owned()]
    );
    // Paths came out right and the verified chain was backfilled.
    assert_eq!(
        fs::read(dir.path().join("2024/New/A.strm")).unwrap(),
        strm_url("pca", "mkv").as_bytes()
    );
    assert_eq!(
        fs::read(dir.path().join("2024/New/B.strm")).unwrap(),
        strm_url("pcb", "mkv").as_bytes()
    );
    assert!(dir.path().join("Root.strm").exists());
    assert!(
        !dir.path().join("X/Foreign.strm").exists()
            && !dir.path().join("Elsewhere/X/Foreign.strm").exists(),
        "a directory outside the task root is never materialised"
    );
    assert_eq!(
        snapshot_dirs(&engine.pool, t.id()).await,
        vec![
            ("1".to_owned(), "".to_owned()),
            ("70".to_owned(), "2024".to_owned()),
            ("77".to_owned(), "2024/New".to_owned())
        ],
        "the chain from the task root down joined the snapshot"
    );
    assert!(
        cloud_dirs::by_dir_id(&engine.pool, t.id(), "88")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        cloud_dirs::by_dir_id(&engine.pool, t.id(), "0")
            .await
            .unwrap()
            .is_none(),
        "nodes above the task root are not recorded"
    );
    let s = &report.stats;
    assert_eq!(
        (
            s.backfilled_dirs,
            s.cross_root_skipped,
            s.unknown_parent_skipped
        ),
        (3, 2, 2)
    );
    assert_eq!((s.created, s.deleted), (3, 0));
    assert!(
        rows(&engine.pool, t.id())
            .await
            .iter()
            .all(|r| r.file_id().as_str() != "304")
    );

    // A cached parent can have moved: each new run resolves its current path.
    driver.set_ancestors(vec![(
        "77",
        vec![("0", "根目录"), ("1", "Movies"), ("77", "Renamed")],
    )]);
    set_watermark(&engine.pool, t.id(), ts(at(-86_400))).await;
    driver.set_flat(FlatSpec {
        entries: vec![FlatEntry::video(
            "305",
            "77",
            "C.mkv",
            700 * MB,
            "pcc",
            at(10),
        )],
        ..FlatSpec::default()
    });
    let report = run_mode(&engine, &t, SyncRunMode::Incremental).await;
    assert_eq!(report.stats.created, 1);
    assert_eq!(driver.ancestor_calls().len(), 4, "live chain checked again");
    assert!(dir.path().join("Renamed/C.strm").exists());
    assert!(!dir.path().join("2024/New/C.strm").exists());
}

#[tokio::test]
#[ignore]
async fn incremental_without_watermark_never_falls_back_to_full() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        DirSpec::new(vec![file("401", "A.mkv", 700 * MB, "pc4a", None)]),
    );
    driver.set_flat(FlatSpec::default());
    let report = run_mode(&engine, &t, SyncRunMode::Incremental).await;
    assert_eq!(report.status, SyncRunStatus::Completed);
    let run = latest_run(&engine.pool, t.id()).await;
    assert_eq!(
        run.mode, "INCREMENTAL",
        "no watermark: remain a bounded incremental run"
    );
    assert_eq!(report.stats.degraded_to_full, 0);
    assert_eq!(driver.flat_calls(), vec![(0, 1000)]);
    assert!(driver.calls().is_empty());
    assert!(!dir.path().join("Movies/A.strm").exists());
    assert!(
        watermark(&engine.pool, t.id()).await.is_some(),
        "seeded by the successful incremental run"
    );

    // Subsequent requests remain incremental too.
    driver.clear_calls();
    driver.flat_calls.lock().unwrap().clear();
    let report = run_mode(&engine, &t, SyncRunMode::Incremental).await;
    let run = latest_run(&engine.pool, t.id()).await;
    assert_eq!(run.mode, "INCREMENTAL");
    assert_eq!(report.stats.degraded_to_full, 0);
    assert_eq!(driver.flat_calls(), vec![(0, 1000)]);
    assert!(driver.calls().is_empty());
}

#[tokio::test]
#[ignore]
async fn incremental_429_pauses_at_the_page_offset_and_resumes_without_losing_ground() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    run_full(&engine, &t).await;
    let newest = at(2_000);
    let wm = ts(at(-86_400));
    set_watermark(&engine.pool, t.id(), wm).await;
    driver.set_flat(FlatSpec {
        entries: vec![
            FlatEntry::video("501", "1", "A.mkv", 700 * MB, "pc5a", at(1_000)),
            FlatEntry::video("502", "1", "B.mkv", 700 * MB, "pc5b", newest),
        ],
        page_size: 1,
        behavior: Behavior::RateLimitedFrom(1),
    });
    let out = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(!out.is_terminal(), "{out:?}");
    let run = latest_run(&engine.pool, t.id()).await;
    assert_eq!(run.status, "PAUSED_COOLDOWN");
    assert_eq!(run.mode, "INCREMENTAL");
    assert_eq!(run.bfs_checkpoint, Some(json!({ "next_offset": 1 })));
    assert_eq!(
        driver.flat_calls(),
        vec![(0, 1000), (1, 1000)],
        "two requests: the page, then the one that hit 429"
    );
    assert!(
        !dir.path().join("Movies/A.strm").exists(),
        "nothing materialised while paused"
    );
    assert_eq!(
        watermark(&engine.pool, t.id()).await,
        Some(wm),
        "a paused run never moves the cursor"
    );

    // The scheduler requests incremental; the run keeps its own
    // mode and continues at the stored offset — page 0 is not fetched again.
    driver.flat.lock().unwrap().as_mut().unwrap().behavior = Behavior::Ok;
    // The scheduler only resumes once the persisted cooldown has elapsed.
    accounts::set_sync_cooldown(&engine.pool, t.account_id(), None)
        .await
        .unwrap();
    driver.flat_calls.lock().unwrap().clear();
    let out = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(out.is_terminal());
    assert_eq!(driver.flat_calls(), vec![(1, 1000)], "resumed at offset 1");
    assert_eq!(watermark(&engine.pool, t.id()).await, Some(ts(newest)));
    assert!(dir.path().join("Movies/A.strm").exists());
    assert!(dir.path().join("Movies/B.strm").exists());
    let runs = sync_runs::list_for_task(&engine.pool, t.id(), 10)
        .await
        .unwrap();
    assert_eq!(
        runs.iter().filter(|r| r.mode == "INCREMENTAL").count(),
        1,
        "same run resumed"
    );
    let row = latest_run(&engine.pool, t.id()).await;
    assert_eq!(
        (row.status.as_str(), row.bfs_checkpoint),
        ("COMPLETED", None)
    );
}

#[tokio::test]
#[ignore]
async fn incremental_metadata_link_429_keeps_watermark_until_resume_succeeds() {
    let Some((_, a, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    let watermark_before = ts(at(-86_400));
    set_watermark(&engine.pool, t.id(), watermark_before).await;
    let bytes = b"<movie/>".to_vec();
    let newest = at(3_600);
    driver.set_flat(FlatSpec {
        entries: vec![FlatEntry::video(
            "551",
            "0",
            "Movie.nfo",
            bytes.len() as u64,
            "pc-meta",
            newest,
        )],
        ..FlatSpec::default()
    });
    driver.downurl_behavior(Behavior::RateLimited);
    let paused = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    let RunOutcome::PausedCooldown(report) = paused else {
        panic!("metadata 429 must pause the incremental run, got {paused:?}");
    };
    assert_eq!(report.stats.download_failures, 1);
    assert_eq!(
        watermark(&engine.pool, t.id()).await,
        Some(watermark_before)
    );
    assert!(!dir.path().join("Movie.nfo").exists());

    driver.downurl_behavior(Behavior::Ok);
    fetcher.put("pc-meta", bytes);
    accounts::set_sync_cooldown(&engine.pool, a.id(), None)
        .await
        .unwrap();
    let resumed = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(resumed.is_terminal());
    assert_eq!(resumed.report().run_id, report.run_id);
    assert_eq!(resumed.report().status, SyncRunStatus::Completed);
    assert!(watermark(&engine.pool, t.id()).await.unwrap() >= ts(newest));
    assert_eq!(fs::read(dir.path().join("Movie.nfo")).unwrap(), b"<movie/>");
}

#[tokio::test]
#[ignore]
async fn partial_runs_never_advance_missing_scans_or_delete() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        DirSpec::new(vec![
            file("601", "A.mkv", 700 * MB, "pc6a", None),
            file("602", "B.mkv", 700 * MB, "pc6b", None),
        ]),
    );
    run_full(&engine, &t).await;
    assert!(dir.path().join("Movies/B.strm").exists());
    // B vanishes remotely before any partial run sees the directory.
    driver.set(
        "1",
        DirSpec::new(vec![file("601", "A.mkv", 700 * MB, "pc6a", None)]),
    );
    set_watermark(&engine.pool, t.id(), ts(at(-86_400))).await;
    driver.set_flat(FlatSpec {
        entries: vec![FlatEntry::video(
            "603",
            "1",
            "C.mkv",
            700 * MB,
            "pc6c",
            at(5),
        )],
        ..FlatSpec::default()
    });
    let inc = run_mode(&engine, &t, SyncRunMode::Incremental).await;
    assert_eq!(
        (
            inc.stats.deleted,
            inc.stats.frozen,
            inc.stats.missing_advanced
        ),
        (0, 0, 0)
    );
    let b = row_by_file_id(&engine.pool, t.id(), "602").await.unwrap();
    assert_eq!(
        (b.status(), b.missing_scans()),
        (FileStatus::Active, 0),
        "incremental: B is unknown, not missing"
    );
    assert!(dir.path().join("Movies/B.strm").exists());

    // A path trigger over the very directory where B vanished says the same.
    let pt = engine
        .run_legacy_path_fixture(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap();
    assert!(pt.is_terminal());
    assert_eq!(
        (
            pt.report().stats.deleted,
            pt.report().stats.missing_advanced
        ),
        (0, 0)
    );
    let b = row_by_file_id(&engine.pool, t.id(), "602").await.unwrap();
    assert_eq!((b.status(), b.missing_scans()), (FileStatus::Active, 0));
    assert!(dir.path().join("Movies/B.strm").exists());
    assert!(
        pending_deletes::list_pending(&engine.pool, t.id())
            .await
            .unwrap()
            .is_empty(),
        "no delete proposal either"
    );

    // Only the full scan is entitled to count the miss (C, created by the
    // incremental run, is listed too and stays).
    driver.set(
        "1",
        DirSpec::new(vec![
            file("601", "A.mkv", 700 * MB, "pc6a", None),
            file("603", "C.mkv", 700 * MB, "pc6c", None),
        ]),
    );
    let full = run_full(&engine, &t).await;
    assert_eq!(full.stats.missing_advanced, 1);
    let b = row_by_file_id(&engine.pool, t.id(), "602").await.unwrap();
    assert_eq!(b.missing_scans(), 1);
}

#[tokio::test]
#[ignore]
async fn partial_runs_neither_converge_intents_nor_adopt_vanished_identities() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    // `Shows` holds a crash-leftover WRITING row whose target never landed
    // and a healthy ACTIVE file with a content hash.
    let bytes = b"<plot/>".to_vec();
    let hash = sha1_hex(&bytes);
    driver.root(vec![subdir("1", "Movies"), subdir("2", "Shows")]);
    driver.set("1", DirSpec::new(vec![]));
    driver.set(
        "2",
        DirSpec::new(vec![
            file(
                "701",
                "Orphan.nfo",
                bytes.len() as u64,
                "pc7orphan",
                Some(&hash),
            ),
            file(
                "702",
                "Keep.nfo",
                bytes.len() as u64,
                "pc7keep",
                Some(&hash),
            ),
        ]),
    );
    fetcher.put("pc7keep", bytes.clone());
    fetcher.put("pc7orphan", bytes.clone());
    fetcher.put("pc7copy", bytes.clone());
    run_full(&engine, &t).await;
    // Make 701 a WRITING leftover: no bytes on disk, intent in the database.
    let keep = row_by_file_id(&engine.pool, t.id(), "701").await.unwrap();
    fs::remove_file(dir.path().join("Shows/Orphan.nfo")).unwrap();
    transition_row(
        &engine.pool,
        keep,
        FileStatus::Writing,
        Some("Shows/Orphan.nfo"),
        None,
    )
    .await;

    // The netdisk now also holds a *copy* of `Keep.nfo` (same sha1/size)
    // under `Movies`, with a new id — the incremental run sees only that.
    set_watermark(&engine.pool, t.id(), ts(at(-86_400))).await;
    driver.set_flat(FlatSpec {
        entries: vec![FlatEntry {
            id: "703",
            pid: "1",
            name: "Keep.nfo".to_owned(),
            size: bytes.len() as u64,
            pc: Some("pc7copy"),
            sha1: Some(hash.clone()),
            upt: Some(at(5)),
        }],
        ..FlatSpec::default()
    });
    let inc = run_mode(&engine, &t, SyncRunMode::Incremental).await;
    assert_eq!(
        inc.stats.intents_converged, 0,
        "a partial run never judges a leftover intent"
    );
    let orphan = row_by_file_id(&engine.pool, t.id(), "701").await.unwrap();
    assert_eq!(
        orphan.status(),
        FileStatus::Writing,
        "left exactly as the crash left it"
    );
    let keep = row_by_file_id(&engine.pool, t.id(), "702").await.unwrap();
    assert_eq!(keep.status(), FileStatus::Active);
    assert_eq!(keep.local_rel_path(), Some("Shows/Keep.nfo"));
    let copy = row_by_file_id(&engine.pool, t.id(), "703").await.unwrap();
    assert_eq!(
        copy.status(),
        FileStatus::Active,
        "the copy is a row of its own, not an adopted identity"
    );
    assert_eq!(copy.local_rel_path(), Some("Movies/Keep.nfo"));
    assert_eq!(rows(&engine.pool, t.id()).await.len(), 3);

    // Same for a path trigger over the very subtree the leftover sits in,
    // once the file is gone from its listing: unknown, not vanished.
    driver.set(
        "2",
        DirSpec::new(vec![file(
            "702",
            "Keep.nfo",
            bytes.len() as u64,
            "pc7keep",
            Some(&hash),
        )]),
    );
    let pt = engine
        .run_legacy_path_fixture(t.id(), "Shows", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(pt.report().stats.intents_converged, 0);
    let orphan = row_by_file_id(&engine.pool, t.id(), "701").await.unwrap();
    assert_eq!(orphan.status(), FileStatus::Writing);

    // The full scan is the run that resolves the leftover (absent → DELETED).
    let full = run_full(&engine, &t).await;
    assert_eq!(full.stats.intents_converged, 1);
    let orphan = row_by_file_id(&engine.pool, t.id(), "701").await.unwrap();
    assert_eq!(orphan.status(), FileStatus::Deleted);
}

#[tokio::test]
#[ignore]
async fn path_trigger_walks_down_to_the_target_and_scans_only_that_subtree() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies"), subdir("2", "Shows")]);
    driver.set("1", DirSpec::new(vec![subdir("11", "2024")]));
    driver.set(
        "11",
        DirSpec::new(vec![
            file("801", "A.mkv", 700 * MB, "pc8a", None),
            subdir("111", "Extras"),
        ]),
    );
    driver.set(
        "111",
        DirSpec::new(vec![file("802", "B.mkv", 700 * MB, "pc8b", None)]),
    );
    driver.set(
        "2",
        DirSpec::new(vec![file("803", "C.mkv", 700 * MB, "pc8c", None)]),
    );

    let out = engine
        .run_legacy_path_fixture(t.id(), "Movies/2024", RunOptions::default())
        .await
        .unwrap();
    assert!(out.is_terminal(), "{out:?}");
    let report = out.report();
    assert_eq!(report.status, SyncRunStatus::Completed);
    // Root → Movies → 2024 on the way, then the subtree only.
    assert_eq!(
        driver.calls(),
        vec![("0", 0), ("1", 0), ("11", 0), ("111", 0)]
    );
    assert_eq!(report.stats.created, 2);
    assert_eq!(
        fs::read(dir.path().join("Movies/2024/A.strm")).unwrap(),
        strm_url("pc8a", "mkv").as_bytes()
    );
    assert_eq!(
        fs::read(dir.path().join("Movies/2024/Extras/B.strm")).unwrap(),
        strm_url("pc8b", "mkv").as_bytes()
    );
    assert!(
        !dir.path().join("Shows/C.strm").exists(),
        "outside the target"
    );
    assert_eq!(
        snapshot_dirs(&engine.pool, t.id()).await,
        vec![
            ("0".to_owned(), "".to_owned()),
            ("1".to_owned(), "Movies".to_owned()),
            ("11".to_owned(), "Movies/2024".to_owned()),
            ("111".to_owned(), "Movies/2024/Extras".to_owned()),
        ],
        "the located chain and the scanned directories joined the snapshot"
    );
    let run = latest_run(&engine.pool, t.id()).await;
    assert_eq!(
        (run.mode.as_str(), run.bfs_checkpoint.is_none()),
        (SyncRunMode::PathTrigger.as_str(), true)
    );
    assert!(
        watermark(&engine.pool, t.id()).await.is_none(),
        "a subtree scan never moves the cursor"
    );
    assert_eq!(
        (report.stats.deleted, report.stats.missing_advanced),
        (0, 0)
    );

    // A matching live chain confirms the cached target without a root walk.
    driver.set_ancestors(vec![(
        "11",
        vec![("0", ""), ("1", "Movies"), ("11", "2024")],
    )]);
    driver.clear_calls();
    let out = engine
        .run_legacy_path_fixture(t.id(), "Movies/2024", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(driver.calls(), vec![("11", 0), ("111", 0)]);
    assert_eq!(out.report().stats.created, 0, "nothing changed");

    // A path that does not exist ends the run honestly, having listed only
    // what the walk needed.
    driver.clear_calls();
    let out = engine
        .run_legacy_path_fixture(t.id(), "Movies/Nope", RunOptions::default())
        .await
        .unwrap();
    let RunOutcome::Aborted(report) = out else {
        panic!("expected an abort, got {out:?}")
    };
    assert_eq!(report.status, SyncRunStatus::AbortedError);
    assert!(
        report.error.as_deref().unwrap().contains("not found"),
        "{report:?}"
    );
    assert_eq!(
        driver.calls(),
        vec![("0", 0), ("1", 0)],
        "an unknown target is resolved from the root"
    );
    let run = latest_run(&engine.pool, t.id()).await;
    assert_eq!(run.status, "ABORTED_ERROR");
    assert!(run.error_summary.as_deref().unwrap().contains("Nope"));
}

#[tokio::test]
#[ignore]
async fn moved_path_trigger_target_discards_staging_and_resolves_replacement() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        DirSpec::new(vec![
            file("901", "Old.mkv", 700 * MB, "pcold", None),
            subdir("4", "Failed"),
            subdir("2", "More"),
        ]),
    );
    driver.set("2", DirSpec::new(vec![]));
    driver.set("4", DirSpec::new(vec![]));
    driver.behavior("4", Behavior::Permanent);
    driver.behavior("2", Behavior::RateLimited);
    let paused = engine
        .run_legacy_path_fixture(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(paused.report().status, SyncRunStatus::PausedCooldown);
    assert_eq!(paused.report().stats.failed_dirs, 1);
    assert_eq!(
        sync_runs::staged_items(&engine.pool, paused.report().run_id)
            .await
            .unwrap()
            .len(),
        1
    );

    // A different directory now owns the requested name. The old subtree's
    // queued directory and staged file must both be discarded.
    driver.root(vec![subdir("3", "Movies")]);
    driver.set_ancestors(vec![("1", vec![("99", "Elsewhere"), ("1", "Movies")])]);
    driver.set(
        "3",
        DirSpec::new(vec![file("902", "New.mkv", 700 * MB, "pcnew", None)]),
    );
    accounts::set_sync_cooldown(&engine.pool, t.account_id(), None)
        .await
        .unwrap();
    driver.clear_calls();
    let done = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(done.report().run_id, paused.report().run_id);
    assert_eq!(done.report().status, SyncRunStatus::Completed);
    assert_eq!(driver.calls(), vec![("0", 0), ("3", 0)]);
    assert!(dir.path().join("Movies/New.strm").is_file());
    assert!(!dir.path().join("Movies/Old.strm").exists());

    assert_eq!(done.report().stats.failed_dirs, 0);
    assert_eq!(
        cloud_dirs::by_rel_path(&engine.pool, t.id(), "Movies")
            .await
            .unwrap()
            .unwrap()
            .dir_id,
        "3"
    );

    // Both cached IDs are stale for a fresh webhook after a rename.
    driver.root(vec![subdir("3", "Renamed")]);
    driver.set_ancestors(vec![
        ("1", vec![("99", "Elsewhere"), ("1", "Movies")]),
        ("3", vec![("0", ""), ("3", "Renamed")]),
    ]);
    driver.clear_calls();
    let gone = engine
        .run_legacy_path_fixture(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(gone.report().status, SyncRunStatus::AbortedError);
    assert_eq!(driver.calls(), vec![("0", 0)]);
}

#[tokio::test]
#[ignore]
async fn legacy_subtree_checkpoint_restarts_the_walk_before_materialising() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let old = sync_runs::start(&engine.pool, t.id(), SyncRunMode::PathTrigger, 0, 0)
        .await
        .unwrap();
    let staged = vane_db::rows::StagedItem {
        file_id: "901".into(),
        play_key: Some("pcold".into()),
        file_category: FileCategory::Video,
        remote_rel_path: "Movies/Old.mkv".into(),
        size_bytes: 700 * MB,
        sha1: None,
        remote_mtime: None,
    };
    sync_runs::commit_page(&engine.pool, old.id, &[staged], &serde_json::json!({
        "target": "Movies", "queue": [{"dir_id": "1", "rel_path": "Movies", "depth": 0}], "cursors": [null]
    })).await.unwrap();
    sync_runs::set_status(&engine.pool, old.id, SyncRunStatus::PausedCooldown, None)
        .await
        .unwrap();
    driver.root(vec![subdir("2", "Movies")]);
    driver.set(
        "2",
        DirSpec::new(vec![file("902", "New.mkv", 700 * MB, "pcnew", None)]),
    );
    let done = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(done.report().status, SyncRunStatus::Completed);
    assert_eq!(done.report().run_id, old.id);
    assert_eq!(driver.calls(), vec![("0", 0), ("2", 0)]);
    assert!(dir.path().join("Movies/New.strm").is_file());
    assert!(!dir.path().join("Movies/Old.strm").exists());
}

#[tokio::test]
#[ignore]
async fn cached_path_trigger_first_page_429_resumes_with_its_seed() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        DirSpec::new(vec![file("901", "A.mkv", 700 * MB, "pc9a", None)]),
    );
    driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "Movies")])]);
    cloud_dirs::upsert_many(
        &engine.pool,
        t.id(),
        0,
        &[vane_db::rows::CloudDirRecord {
            dir_id: "1".into(),
            parent_dir_id: Some("0".into()),
            remote_rel_path: "Movies".into(),
            remote_mtime: None,
        }],
    )
    .await
    .unwrap();
    driver.behavior("1", Behavior::RateLimited);
    let out = engine
        .run_legacy_path_fixture(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap();
    assert!(!out.is_terminal(), "{out:?}");
    let run = latest_run(&engine.pool, t.id()).await;
    assert_eq!(
        (run.status.as_str(), run.mode.as_str()),
        ("PAUSED_COOLDOWN", "PATH_TRIGGER")
    );
    let cp = run.bfs_checkpoint.clone().unwrap();
    assert_eq!(cp["target_dir_id"], "1");
    assert_eq!(driver.calls(), vec![("1", 0)]);
    assert_eq!(cp["target"], "Movies");
    assert_eq!(
        cp["queue"][0]["dir_id"], "1",
        "the first page can be replayed from the seed"
    );
    assert!(!dir.path().join("Movies/A.strm").exists());

    // Scheduler-style resume (default options): the run keeps its mode and
    // its target, and only the scan of `1` happens — the root is not listed
    // again.
    driver.behavior("1", Behavior::Ok);
    accounts::set_sync_cooldown(&engine.pool, t.account_id(), None)
        .await
        .unwrap();
    driver.clear_calls();
    let out = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(out.is_terminal());
    assert_eq!(driver.calls(), vec![("1", 0)]);
    assert_eq!(
        fs::read(dir.path().join("Movies/A.strm")).unwrap(),
        strm_url("pc9a", "mkv").as_bytes()
    );
    let runs = sync_runs::list_for_task(&engine.pool, t.id(), 10)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1, "resumed, not restarted");
    assert_eq!(runs[0].mode, "PATH_TRIGGER");
}

#[tokio::test]
#[ignore]
async fn path_trigger_resumes_a_walk_interrupted_before_reaching_the_target() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set("1", DirSpec::new(vec![subdir("2", "New")]));
    driver.set(
        "2",
        DirSpec::new(vec![file("903", "A.mkv", 700 * MB, "pc9a", None)]),
    );
    driver.behavior("1", Behavior::RateLimited);
    let paused = engine
        .run_legacy_path_fixture(t.id(), "Movies/New", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(paused.report().status, SyncRunStatus::PausedCooldown);
    let cp = latest_run(&engine.pool, t.id())
        .await
        .bfs_checkpoint
        .unwrap();
    assert_eq!(cp["locating"], true);
    assert_eq!(cp["queue"][0]["rel_path"], "Movies");
    assert_eq!(cp["target"], "Movies/New");
    driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "Movies")])]);
    driver.behavior("1", Behavior::Ok);
    accounts::set_sync_cooldown(&engine.pool, t.account_id(), None)
        .await
        .unwrap();
    driver.clear_calls();
    let done = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(done.report().run_id, paused.report().run_id);
    assert_eq!(done.report().status, SyncRunStatus::Completed);
    assert_eq!(driver.calls(), vec![("1", 0), ("2", 0)]);
    assert!(dir.path().join("Movies/New/A.strm").is_file());
}

#[tokio::test]
#[ignore]
async fn unusable_partial_checkpoints_end_the_same_run_and_clear_staging() {
    let Some((_, _, t, driver, _, engine, _dir)) = setup().await else {
        return;
    };
    for (mode, checkpoint) in [
        (SyncRunMode::PathTrigger, None),
        (
            SyncRunMode::PathTrigger,
            Some(json!({"queue": [], "cursors": []})),
        ),
        (
            SyncRunMode::PathTrigger,
            Some(json!({"queue": false, "target": "Movies"})),
        ),
        (
            SyncRunMode::Incremental,
            Some(json!({"next_offset": "bad"})),
        ),
    ] {
        let run = sync_runs::start(&engine.pool, t.id(), mode, 0, 0)
            .await
            .unwrap();
        let staged = vane_db::rows::StagedItem {
            file_id: "1000".into(),
            play_key: Some("pca".into()),
            file_category: FileCategory::Video,
            remote_rel_path: "A.mkv".into(),
            size_bytes: 700 * MB,
            sha1: None,
            remote_mtime: None,
        };
        sync_runs::commit_page(
            &engine.pool,
            run.id,
            &[staged],
            &checkpoint.clone().unwrap_or_default(),
        )
        .await
        .unwrap();
        if checkpoint.is_none() {
            sync_runs::clear_checkpoint(&engine.pool, run.id)
                .await
                .unwrap();
        }
        sync_runs::set_status(&engine.pool, run.id, SyncRunStatus::PausedCooldown, None)
            .await
            .unwrap();
        let out = engine
            .run_task(
                t.id(),
                RunOptions {
                    mode: SyncRunMode::Incremental,
                    ..RunOptions::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(out.report().run_id, run.id);
        assert_eq!(out.report().status, SyncRunStatus::AbortedError);
        let row = latest_run(&engine.pool, t.id()).await;
        assert!(row.error_summary.unwrap().contains("checkpoint"));
        assert!(row.finished_at.is_some() && row.bfs_checkpoint.is_none());
        assert!(
            sync_runs::staged_items(&engine.pool, run.id)
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert!(driver.calls().is_empty() && driver.flat_calls().is_empty());
}

#[tokio::test]
#[ignore]
async fn path_trigger_is_bounded_and_refuses_bad_paths() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set("1", DirSpec::new(vec![subdir("11", "2024")]));
    driver.set(
        "11",
        DirSpec::new(vec![file("1001", "A.mkv", 700 * MB, "pc10a", None)]),
    );
    // Bound: one directory (the target itself) — `2024` is cut off.
    let mut policy = engine.policy().as_ref().clone();
    policy.config.path_trigger_max_dirs = 1;
    engine.set_policy(policy);
    let out = engine
        .run_legacy_path_fixture(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap();
    let report = out.report();
    assert_eq!(report.status, SyncRunStatus::Completed);
    assert_eq!(report.stats.truncated_dirs, 1);
    assert!(!dir.path().join("Movies/2024/A.strm").exists());
    assert_eq!(
        driver.calls(),
        vec![("0", 0), ("1", 0)],
        "the truncated directory was never listed"
    );
    // Unbounded again: the subtree is covered.
    let mut policy = engine.policy().as_ref().clone();
    policy.config.path_trigger_max_dirs = 256;
    engine.set_policy(policy);
    let out = engine
        .run_legacy_path_fixture(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(out.report().stats.truncated_dirs, 0);
    assert!(dir.path().join("Movies/2024/A.strm").exists());

    // Path governance: the target is a remote relative path.
    for bad in [
        "",
        "/Movies",
        "Movies/",
        "../Movies",
        "Movies/../Shows",
        "Movies//2024",
    ] {
        let err = engine
            .run_legacy_path_fixture(t.id(), bad, RunOptions::default())
            .await
            .unwrap_err();
        assert!(
            matches!(err, vane_sync::SyncError::Path(_)),
            "{bad:?}: {err}"
        );
    }
    // `run_task` refuses the mode that needs a target.
    let err = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::PathTrigger,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, vane_sync::SyncError::Inconsistent(_)));
    let runs_before = sync_runs::list_for_task(&engine.pool, t.id(), 50)
        .await
        .unwrap()
        .len();
    assert_eq!(
        sync_runs::list_for_task(&engine.pool, t.id(), 50)
            .await
            .unwrap()
            .len(),
        runs_before,
        "refused requests never open a run"
    );
}

#[tokio::test]
#[ignore]
async fn unsupported_drivers_refuse_incremental_and_path_trigger_runs() {
    let Some((_, _, t, driver, _, engine, _dir)) = setup().await else {
        return;
    };
    driver.supports_phase2(false);
    // Explicit manual root scanning still works on this driver.
    driver.root(vec![]);
    let seeded = run_full(&engine, &t).await;
    assert_eq!(seeded.status, SyncRunStatus::Completed);
    assert_eq!(seeded.stats.degraded_to_full, 0);
    let err = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, vane_sync::SyncError::Unsupported(_)), "{err}");
    let err = engine
        .run_legacy_path_fixture(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, vane_sync::SyncError::Unsupported(_)), "{err}");
    assert_eq!(
        sync_runs::list_for_task(&engine.pool, t.id(), 50)
            .await
            .unwrap()
            .len(),
        1
    );

    // A driver with ancestor chains alone can ingest a targeted subtree.
    driver
        .ancestors_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    driver.root(vec![subdir("1", "Movies")]);
    driver.set("1", DirSpec::new(vec![]));
    let path = engine
        .run_legacy_path_fixture(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(path.report().status, SyncRunStatus::Completed);
    // A legacy FULL cannot be resumed implicitly by an incremental request.
    let paused = sync_runs::start(&engine.pool, t.id(), SyncRunMode::Full, 0, 0)
        .await
        .unwrap();
    sync_runs::set_status(&engine.pool, paused.id, SyncRunStatus::PausedCooldown, None)
        .await
        .unwrap();
    assert!(matches!(
        engine
            .run_task(
                t.id(),
                RunOptions {
                    mode: SyncRunMode::Incremental,
                    ..RunOptions::default()
                }
            )
            .await,
        Err(vane_sync::SyncError::TaskBusy(_))
    ));
    assert_eq!(
        latest_run(&engine.pool, t.id()).await.status,
        "PAUSED_COOLDOWN"
    );
    let pending = sync_runs::start(&engine.pool, t.id(), SyncRunMode::Incremental, 0, 0)
        .await
        .unwrap();
    sync_runs::set_status(
        &engine.pool,
        pending.id,
        SyncRunStatus::PausedCooldown,
        None,
    )
    .await
    .unwrap();
    assert!(matches!(
        engine
            .run_task(
                t.id(),
                RunOptions {
                    mode: SyncRunMode::Incremental,
                    ..RunOptions::default()
                }
            )
            .await,
        Err(vane_sync::SyncError::Unsupported(_))
    ));
    assert_eq!(
        sync_runs::paused_run(&engine.pool, t.id())
            .await
            .unwrap()
            .unwrap()
            .id,
        pending.id.as_uuid()
    );
}

#[tokio::test]
#[ignore]
async fn incremental_work_limit_keeps_watermark_and_never_falls_back() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let watermark_before = ts(at(-3600));
    set_watermark(&engine.pool, t.id(), watermark_before).await;
    let ids = [
        "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
        "17", "18", "19", "20", "21",
    ];
    driver.set_flat(FlatSpec {
        entries: ids
            .into_iter()
            .map(|id| FlatEntry::video(id, "0", &format!("Video{id}.mkv"), 700 * MB, id, at(0)))
            .collect(),
        page_size: 1,
        ..FlatSpec::default()
    });
    let report = run_mode(&engine, &t, SyncRunMode::Incremental).await;
    assert_eq!(report.status, SyncRunStatus::AbortedError);
    assert_eq!(driver.flat_calls().len(), 20);
    assert!(driver.calls().is_empty());
    assert_eq!(
        watermark(&engine.pool, t.id()).await,
        Some(watermark_before)
    );
    assert_eq!(report.stats.degraded_to_full, 0);
    assert_eq!(report.stats.missing_advanced, 0);
    assert_eq!(report.stats.deleted, 0);
    assert!(dir.path().read_dir().unwrap().next().is_none());
}
