#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `vane-library-adapter` engine integration tests: real PostgreSQL 18, real temporary
//! directory, in-memory mock netdisk. Marked `#[ignore]`; CI runs them with
//! `VANE_TEST_DATABASE_URL`. Without the variable they return immediately.
//!
//! Test-only crate: helpers may `unwrap()`.
use vane_library::enums::{PendingDeleteResolution, SyncRunStatus};

#[path = "sync_pg/approval.rs"]
mod approval_cases;
#[path = "sync_pg/checkpoint.rs"]
mod checkpoint_cases;
#[path = "sync_pg/cleanup.rs"]
mod cleanup_cases;
mod common;
#[path = "sync_pg/events.rs"]
mod event_cases;
#[path = "sync_pg/filters.rs"]
mod filter_cases;
#[path = "sync_pg/materialization.rs"]
mod materialization_cases;
#[path = "sync_pg/ownership.rs"]
mod ownership_cases;
#[path = "sync_pg/repair.rs"]
mod repair_cases;

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    sync::Arc,
};

use common::*;
use time::OffsetDateTime;
use vane_cloud::account::Account;
use vane_core::crypto::MasterKey;

use vane_db::repos::{accounts, media_files, pending_deletes, sync_runs, sync_tasks};
use vane_library::{
    entity::{BudgetThresholds, DeleteBudget, SyncTask},
    enums::{FileCategory, FileStatus},
};
use vane_library_adapter::{ApprovalSelection, LibraryRuntime, RunOptions, RunOutcome};

/// Fresh account + task (local root = temp dir) + engine. The task row is
/// inserted; the remote tree is empty.
type SyncFixture = (
    Arc<MasterKey>,
    Account,
    SyncTask,
    Arc<MockDriver>,
    Arc<MockFetcher>,
    LibraryRuntime,
    tempfile::TempDir,
);

async fn setup() -> Option<SyncFixture> {
    Some(setup_in_pool(pool().await?).await)
}

async fn setup_in_pool(pool: sqlx::PgPool) -> SyncFixture {
    let key = key();
    let a = account(&pool, &key).await;
    let dir = tempfile::tempdir().unwrap();
    let t = task(&a, dir.path().to_str().unwrap());
    insert_registered(&pool, &t, None).await;
    let driver = MockDriver::shared();
    let fetcher = MockFetcher::shared();
    let engine = engine(
        pool,
        Arc::clone(&key),
        Arc::clone(&driver),
        Arc::clone(&fetcher),
    );
    (key, a, t, driver, fetcher, engine, dir)
}

async fn run(engine: &LibraryRuntime, t: &SyncTask) -> vane_library_adapter::RunReport {
    let out = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await
        .unwrap();
    assert!(out.is_terminal(), "expected a terminal run, got {out:?}");
    out.report().clone()
}

/// Simulate elapsed wall-clock grace without waiting a day. This never adds
/// observations; every test must run a second independent complete listing.
async fn elapse_cleanup_grace(engine: &LibraryRuntime, task: &SyncTask) {
    sqlx::query("UPDATE media_files f SET last_seen_at=now()-interval '26 hours' WHERE f.task_id=$1 AND EXISTS(SELECT 1 FROM library_missing m WHERE m.media_file_id=f.id)")
        .bind(task.id().as_uuid()).execute(&engine.pool).await.unwrap();
    sqlx::query("UPDATE library_missing m SET first_missing_at=now()-interval '25 hours' FROM media_files f WHERE f.id=m.media_file_id AND f.task_id=$1")
        .bind(task.id().as_uuid()).execute(&engine.pool).await.unwrap();
}

const MB: u64 = 1024 * 1024;

fn tree_movies() -> Vec<Entry> {
    vec![subdir("1", "Movies")]
}

fn movies(spec: Vec<Entry>) -> DirSpec {
    DirSpec::new(spec)
}

fn read(p: &std::path::Path) -> Vec<u8> {
    fs::read(p).unwrap()
}

#[tokio::test]
#[ignore]
async fn first_scan_materialises_strm_and_metadata_then_is_a_noop() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    let nfo_bytes: Vec<u8> = b"<movieplot>remote</movieplot>".to_vec();
    let nfo_sha1 = sha1_hex(&nfo_bytes);
    let nfo_len = nfo_bytes.len() as u64;
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![
            file(
                "101",
                "Movie.mkv",
                1_500 * MB,
                "pkmovie",
                Some(&"a".repeat(40)),
            ),
            file("102", "Movie.mp4", 2_000 * MB, "pkmovie2", None),
            file("103", "Movie.nfo", nfo_len, "pcnfo", Some(&nfo_sha1)),
            file("104", "sample.mkv", 5 * MB, "pksample", None),
            file(
                "105",
                "Poster.jpg",
                1000,
                "pcposter",
                Some(&sha1_hex(&vec![0xFF; 1000])),
            ),
        ]),
    );
    fetcher.put("pcnfo", nfo_bytes.clone());
    fetcher.put("pcposter", vec![0xFF; 1000]);

    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    let s = &report.stats;
    assert_eq!(
        (
            s.remote_files,
            s.created,
            s.samples_skipped,
            s.skipped_no_play_key
        ),
        (4, 4, 1, 0)
    );
    assert_eq!(
        (s.fs_errors, s.conflicts_create, s.download_failures),
        (0, 0, 0)
    );
    assert_eq!(
        driver.download_calls.lock().unwrap().len(),
        2,
        "metadata only"
    );

    let movies_dir = dir.path().join("Movies");
    assert_eq!(
        read(&movies_dir.join("Movie.strm")),
        strm_url(&t, "pkmovie", "mkv").as_bytes()
    );
    assert_eq!(
        read(&movies_dir.join("Movie - mp4.strm")),
        strm_url(&t, "pkmovie2", "mp4").as_bytes()
    );
    assert_eq!(read(&movies_dir.join("Movie.nfo")), nfo_bytes);
    assert_eq!(read(&movies_dir.join("Poster.jpg")).len(), 1000);
    assert!(
        !movies_dir.join("sample.strm").exists(),
        "samples are skipped"
    );
    assert!(
        !movies_dir.join("Movie - mkv.strm").exists(),
        "first arrival keeps {{stem}}.strm"
    );

    let rows = rows(&engine.pool, t.id()).await;
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter()
            .all(|r| r.status() == FileStatus::Active && r.last_seen_run_seq() == report.run_seq)
    );
    let nfo = row_by_file_id(&engine.pool, t.id(), "103").await.unwrap();
    assert_eq!(nfo.local_rel_path(), Some("Movies/Movie.nfo"));
    assert_eq!(nfo.category(), FileCategory::Nfo);
    // Remote directory snapshot feeds the approval fallback later.
    assert!(
        vane_db::repos::cloud_dirs::by_rel_path(&engine.pool, t.id(), "Movies")
            .await
            .unwrap()
            .is_some()
    );

    // Second scan: nothing changes, mtimes untouched.
    let before: Vec<std::time::Duration> =
        ["Movie.strm", "Movie - mp4.strm", "Movie.nfo", "Poster.jpg"]
            .iter()
            .map(|n| mtime(&movies_dir.join(n)))
            .collect();
    driver.clear_calls();
    let report2 = run(&engine, &t).await;
    assert_eq!(report2.run_seq, report.run_seq + 1);
    let s2 = &report2.stats;
    assert_eq!(
        (
            s2.created,
            s2.rewritten,
            s2.moved,
            s2.adopted,
            s2.deleted,
            s2.fs_errors
        ),
        (0, 0, 0, 0, 0, 0)
    );
    assert_eq!(report2.stats.remote_files, 4);
    assert_eq!(
        driver.download_calls.lock().unwrap().len(),
        2,
        "unchanged metadata is not re-downloaded"
    );
    let after: Vec<std::time::Duration> =
        ["Movie.strm", "Movie - mp4.strm", "Movie.nfo", "Poster.jpg"]
            .iter()
            .map(|n| mtime(&movies_dir.join(n)))
            .collect();
    assert_eq!(before, after, "zero-overwrite when nothing changed");
    // Staging is cleared and the checkpoint reset after a terminal run.
    let r = latest_run(&engine.pool, t.id()).await;
    assert!(r.bfs_checkpoint.is_none());
    assert_eq!(
        sync_runs::staged_items(&engine.pool, vane_core::ids::SyncRunId::from_uuid(r.id))
            .await
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
#[ignore]
async fn sticky_naming_never_renames_an_active_strm() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        movies(vec![file("201", "Film (2020).mkv", 700 * MB, "pc1", None)]),
    );
    run(&engine, &t).await;
    let first = dir.path().join("Movies/Film (2020).strm");
    assert_eq!(read(&first), strm_url(&t, "pc1", "mkv").as_bytes());
    let before = mtime(&first);

    // A same-stem sibling arrives later: the ACTIVE path is sticky, the new
    // arrival takes "{stem} - {ext}.strm".
    driver.set(
        "1",
        movies(vec![
            file("201", "Film (2020).mkv", 700 * MB, "pc1", None),
            file("202", "Film (2020).mp4", 800 * MB, "pc2", None),
        ]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.created, 1);
    assert_eq!(mtime(&first), before, "existing .strm untouched");
    assert_eq!(
        read(&dir.path().join("Movies/Film (2020) - mp4.strm")),
        strm_url(&t, "pc2", "mp4").as_bytes()
    );
    let r1 = row_by_file_id(&engine.pool, t.id(), "201").await.unwrap();
    assert_eq!(r1.local_rel_path(), Some("Movies/Film (2020).strm"));
    let r2 = row_by_file_id(&engine.pool, t.id(), "202").await.unwrap();
    assert_eq!(r2.local_rel_path(), Some("Movies/Film (2020) - mp4.strm"));

    // Remote rename of the *second* file changes its stem: it moves, the first stays.
    driver.set(
        "1",
        movies(vec![
            file("201", "Film (2020).mkv", 700 * MB, "pc1", None),
            file("202", "Film (2020) - 2160p.mp4", 800 * MB, "pc2", None),
        ]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.moved, 1);
    assert_eq!(mtime(&first), before);
    assert!(!dir.path().join("Movies/Film (2020) - mp4.strm").exists());
    assert!(dir.path().join("Movies/Film (2020) - 2160p.strm").exists());
}

#[tokio::test]
#[ignore]
async fn remote_rename_moves_with_noreplace_and_conflict_keeps_old_path() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        movies(vec![file("301", "X.mkv", 100 * MB, "pcx", None)]),
    );
    run(&engine, &t).await;
    assert!(dir.path().join("Movies/X.strm").exists());

    // Moved remotely to a new directory under the same file id.
    driver.root(vec![subdir("1", "Movies"), subdir("2", "Z")]);
    driver.set("1", movies(vec![]));
    driver.set(
        "2",
        movies(vec![file("301", "X.mkv", 100 * MB, "pcx", None)]),
    );
    fs::create_dir(dir.path().join("Z")).unwrap();
    let foreign = dir
        .path()
        .join("Z/.vane.tmp.00000000000000001234567890abcdef");
    fs::write(&foreign, b"private").unwrap();
    let report = run(&engine, &t).await;
    assert_eq!(read(&foreign), b"private");
    assert_eq!((report.stats.moved, report.stats.conflicts_move), (1, 0));
    assert!(
        !dir.path().join("Movies").exists(),
        "emptied directory is pruned"
    );
    assert_eq!(
        read(&dir.path().join("Z/X.strm")),
        strm_url(&t, "pcx", "mkv").as_bytes()
    );
    let row = row_by_file_id(&engine.pool, t.id(), "301").await.unwrap();
    assert_eq!(
        (row.status(), row.local_rel_path()),
        (FileStatus::Active, Some("Z/X.strm"))
    );

    // Target occupied by an unmanaged file: CONFLICT_MOVE keeps the old path
    // and the foreign file.
    fs::create_dir(dir.path().join("W")).unwrap();
    fs::write(dir.path().join("W/X.strm"), b"foreign").unwrap();
    driver.root(vec![
        subdir("1", "Movies"),
        subdir("2", "Z"),
        subdir("3", "W"),
    ]);
    driver.set("2", movies(vec![]));
    driver.set(
        "3",
        movies(vec![file("301", "X.mkv", 100 * MB, "pcx", None)]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.conflicts_move, 1);
    let row = row_by_file_id(&engine.pool, t.id(), "301").await.unwrap();
    assert_eq!(row.status(), FileStatus::ConflictMove);
    assert_eq!(row.local_rel_path(), Some("Z/X.strm"), "old path kept");
    assert_eq!(row.pending_target_path(), Some("W/X.strm"));
    assert_eq!(
        read(&dir.path().join("Z/X.strm")),
        strm_url(&t, "pcx", "mkv").as_bytes(),
        "source kept"
    );
    assert_eq!(
        read(&dir.path().join("W/X.strm")),
        b"foreign",
        "target untouched"
    );

    // Target freed: the next scan completes the move.
    fs::remove_file(dir.path().join("W/X.strm")).unwrap();
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.moved, 1);
    let row = row_by_file_id(&engine.pool, t.id(), "301").await.unwrap();
    assert_eq!(
        (row.status(), row.local_rel_path()),
        (FileStatus::Active, Some("W/X.strm"))
    );
    assert!(!dir.path().join("Z/X.strm").exists());
}

#[tokio::test]
#[ignore]
async fn foreign_files_are_never_overwritten_but_vane_files_are_adopted() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    let movies_dir = dir.path().join("Movies");
    fs::create_dir(&movies_dir).unwrap();
    // Emby wrote its own NFO with different content.
    fs::write(movies_dir.join("M.nfo"), b"<emby>generated</emby>").unwrap();
    // A previous Vane install left a canonical .strm for N.mkv.
    fs::write(
        movies_dir.join("N.strm"),
        strm_url(&t, "pcn", "mkv").as_bytes(),
    )
    .unwrap();
    let foreign_mtime = mtime(&movies_dir.join("M.nfo"));
    let adopted_mtime = mtime(&movies_dir.join("N.strm"));

    let remote_nfo = b"<movieplot>remote</movieplot>".to_vec();
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        movies(vec![
            file("401", "M.mkv", 100 * MB, "pcm", None),
            file(
                "402",
                "M.nfo",
                remote_nfo.len() as u64,
                "pcm_nfo",
                Some(&sha1_hex(&remote_nfo)),
            ),
            file("403", "N.mkv", 100 * MB, "pcn", None),
        ]),
    );
    fetcher.put("pcm_nfo", remote_nfo.clone());
    let report = run(&engine, &t).await;
    assert_eq!(
        (
            report.stats.created,
            report.stats.adopted,
            report.stats.conflicts_create
        ),
        (1, 1, 1)
    );
    assert_eq!(
        read(&movies_dir.join("M.strm")),
        strm_url(&t, "pcm", "mkv").as_bytes()
    );
    assert_eq!(
        read(&movies_dir.join("M.nfo")),
        b"<emby>generated</emby>",
        "foreign NFO untouched"
    );
    assert_eq!(mtime(&movies_dir.join("M.nfo")), foreign_mtime);
    assert_eq!(
        read(&movies_dir.join("N.strm")),
        strm_url(&t, "pcn", "mkv").as_bytes()
    );
    assert_eq!(
        mtime(&movies_dir.join("N.strm")),
        adopted_mtime,
        "adoption is zero-overwrite"
    );
    let m_nfo = row_by_file_id(&engine.pool, t.id(), "402").await.unwrap();
    assert_eq!(m_nfo.status(), FileStatus::ConflictCreate);
    assert_eq!(m_nfo.local_rel_path(), None);
    let n = row_by_file_id(&engine.pool, t.id(), "403").await.unwrap();
    assert_eq!(n.status(), FileStatus::Active);

    // The conflict resolves once the foreign file goes away.
    fs::remove_file(movies_dir.join("M.nfo")).unwrap();
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.created, 1);
    assert_eq!(read(&movies_dir.join("M.nfo")), remote_nfo);
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "402")
            .await
            .unwrap()
            .status(),
        FileStatus::Active
    );
}

#[tokio::test]
#[ignore]
async fn rescan_after_db_wipe_adopts_by_strong_fingerprint_only() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    let nfo = b"<plot>remote</plot>".to_vec();
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        movies(vec![
            file("501", "A.mkv", 100 * MB, "pca", None),
            file(
                "502",
                "A.nfo",
                nfo.len() as u64,
                "pca_nfo",
                Some(&sha1_hex(&nfo)),
            ),
            file("503", "B.mkv", 100 * MB, "pcb", None),
        ]),
    );
    fetcher.put("pca_nfo", nfo.clone());
    run(&engine, &t).await;
    let movies_dir = dir.path().join("Movies");
    let mtimes: Vec<std::time::Duration> = ["A.strm", "A.nfo", "B.strm"]
        .iter()
        .map(|n| mtime(&movies_dir.join(n)))
        .collect();

    // 清库: rows gone, files still on disk. Everything is adopted, zero writes.
    sqlx::query("DELETE FROM media_files WHERE task_id = $1")
        .bind(t.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    let report = run(&engine, &t).await;
    assert_eq!(
        (
            report.stats.adopted,
            report.stats.created,
            report.stats.conflicts_create
        ),
        (3, 0, 0)
    );
    let after: Vec<std::time::Duration> = ["A.strm", "A.nfo", "B.strm"]
        .iter()
        .map(|n| mtime(&movies_dir.join(n)))
        .collect();
    assert_eq!(mtimes, after);

    // Tampered .strm and metadata without a remote sha1 are refused.
    fs::write(movies_dir.join("A.strm"), b"http://evil/p/115/pca.mkv").unwrap();
    let tampered_mtime = mtime(&movies_dir.join("A.strm"));
    sqlx::query("DELETE FROM media_files WHERE task_id = $1")
        .bind(t.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    driver.set(
        "1",
        movies(vec![
            file("501", "A.mkv", 100 * MB, "pca", None),
            file("502", "A.nfo", nfo.len() as u64, "pca_nfo", None),
            file("503", "B.mkv", 100 * MB, "pcb", None),
        ]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(
        (report.stats.adopted, report.stats.conflicts_create),
        (1, 2)
    );
    assert_eq!(
        read(&movies_dir.join("A.strm")),
        b"http://evil/p/115/pca.mkv"
    );
    assert_eq!(mtime(&movies_dir.join("A.strm")), tampered_mtime);
    assert_eq!(
        read(&movies_dir.join("A.nfo")),
        nfo,
        "not ours to judge without sha1: left as is"
    );
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "502")
            .await
            .unwrap()
            .status(),
        FileStatus::ConflictCreate
    );
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "503")
            .await
            .unwrap()
            .status(),
        FileStatus::Active
    );
}

#[tokio::test]
#[ignore]
async fn missing_files_follow_the_grace_period_then_are_deleted() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        movies(vec![
            file("601", "A.mkv", 100 * MB, "pca", None),
            file("602", "B.mkv", 100 * MB, "pcb", None),
        ]),
    );
    run(&engine, &t).await;
    assert!(dir.path().join("Movies/B.strm").exists());

    // Gone remotely: first miss only counts.
    driver.set(
        "1",
        movies(vec![file("601", "A.mkv", 100 * MB, "pca", None)]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(
        (report.stats.missing_advanced, report.stats.deleted),
        (1, 0)
    );
    let b = row_by_file_id(&engine.pool, t.id(), "602").await.unwrap();
    assert_eq!(b.status(), FileStatus::Active);
    assert!(dir.path().join("Movies/B.strm").exists());

    // A second immediate observation cannot replace elapsed time.
    assert_eq!(run(&engine, &t).await.stats.deleted, 0);
    assert!(dir.path().join("Movies/B.strm").exists());
    elapse_cleanup_grace(&engine, &t).await;
    // Only a later independent observation after grace may delete.
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.deleted, 1);
    assert!(!dir.path().join("Movies/B.strm").exists());
    assert!(
        dir.path().join("Movies/A.strm").exists(),
        "directory stays (not empty)"
    );
    let b = row_by_file_id(&engine.pool, t.id(), "602").await.unwrap();
    assert_eq!(b.status(), FileStatus::Deleted);
    assert_eq!(
        b.local_rel_path(),
        Some("Movies/B.strm"),
        "history path kept"
    );

    // The file comes back: DELETED → WRITING → ACTIVE on the same row.
    driver.set(
        "1",
        movies(vec![
            file("601", "A.mkv", 100 * MB, "pca", None),
            file("602", "B.mkv", 100 * MB, "pcb", None),
        ]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.created, 1);
    let b = row_by_file_id(&engine.pool, t.id(), "602").await.unwrap();
    assert_eq!(b.status(), FileStatus::Active);

    assert!(dir.path().join("Movies/B.strm").exists());
}

#[tokio::test]
#[ignore]
async fn rate_limit_pauses_with_checkpoint_and_resumes_without_replaying() {
    let Some((_, a, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    // An existing ACTIVE file that disappears before the paused run: must survive.
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        movies(vec![file("701", "Old.mkv", 100 * MB, "pco", None)]),
    );
    run(&engine, &t).await;
    assert!(dir.path().join("Movies/Old.strm").exists());

    // Five files at the root, two per page; the page at offset 2 answers 429.
    driver.root(vec![
        file("711", "a.mkv", 100 * MB, "pa", None),
        file("712", "b.mkv", 100 * MB, "pb", None),
        file("713", "c.mkv", 100 * MB, "pc", None),
        file("714", "d.mkv", 100 * MB, "pe", None),
        file("715", "e.mkv", 100 * MB, "pf", None),
    ]);
    driver.behavior("0", Behavior::RateLimitedFrom(2));
    // Two items per page come from the mock's page size.
    driver.dirs.lock().unwrap().get_mut("0").unwrap().page_size = 2;
    driver.clear_calls();

    let out = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await
        .unwrap();
    assert!(!out.is_terminal(), "{out:?}");
    let RunOutcome::PausedCooldown(report) = out else {
        panic!("{out:?}")
    };
    assert_eq!(report.status, SyncRunStatus::PausedCooldown);
    let run_id = report.run_id;
    let run_row = sync_runs::get(&engine.pool, run_id).await.unwrap().unwrap();
    let cp: vane_library::traversal::Checkpoint =
        serde_json::from_value(run_row.bfs_checkpoint.clone().unwrap()).unwrap();
    assert_eq!(
        cp.cursors[0].as_ref().map(|c| c.offset),
        Some(2),
        "checkpoint points at the page that was never fetched"
    );
    assert_eq!(
        cp.cursors[0].as_ref().map(|c| c.entry.dir_id.as_str()),
        Some("0")
    );
    let staged = sync_runs::staged_items(&engine.pool, run_id).await.unwrap();
    assert_eq!(staged.len(), 2, "only committed pages are staged");
    assert_eq!(driver.calls(), vec![("0", 0), ("0", 2)]);
    let q = accounts::quota_state(&engine.pool, a.id())
        .await
        .unwrap()
        .unwrap();
    assert!(
        q.sync_cooldown_until
            .is_some_and(|u| u > OffsetDateTime::now_utc()),
        "cooldown written"
    );
    // Nothing was deleted or counted while paused.
    let old = row_by_file_id(&engine.pool, t.id(), "701").await.unwrap();
    assert_eq!(old.status(), FileStatus::Active);
    assert!(dir.path().join("Movies/Old.strm").exists());
    assert!(
        !dir.path().join("a.strm").exists(),
        "materialisation waits for a complete scan"
    );

    // Cooldown over, listing healthy: the same run resumes at offset 2.
    accounts::set_sync_cooldown(&engine.pool, a.id(), None)
        .await
        .unwrap();
    driver.clear_calls();
    driver.behavior("0", Behavior::Ok);
    let report = run(&engine, &t).await;
    assert!(report.resumed);
    assert_eq!(report.run_id, run_id, "same sync_run_id");
    assert_eq!(report.status, SyncRunStatus::Completed);
    assert_eq!(
        driver.calls(),
        vec![("0", 2), ("0", 4)],
        "committed pages are not replayed"
    );
    assert_eq!(report.stats.created, 5);
    assert_eq!(
        report.stats.remote_files, 5,
        "resume keeps counters from committed pages"
    );
    assert_eq!(report.stats.pages, 3);
    let progress = sync_runs::get(&engine.pool, run_id)
        .await
        .unwrap()
        .unwrap()
        .progress;
    assert_eq!(progress["stage"], "FINISHED");
    assert_eq!(progress["processed_files"], 5);
    for n in ["a", "b", "c", "d", "e"] {
        assert!(dir.path().join(format!("{n}.strm")).exists(), "{n}");
    }
    // Now the complete scan counts the missing old file (first miss).
    let old = row_by_file_id(&engine.pool, t.id(), "701").await.unwrap();
    assert_eq!(old.status(), FileStatus::Active);

    assert!(dir.path().join("Movies/Old.strm").exists());
    // Only one resumable run ever exists for the task.
    let paused = sync_runs::list_for_task(&engine.pool, t.id(), 10)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.status().unwrap() == SyncRunStatus::PausedCooldown)
        .count();
    assert_eq!(paused, 0);
}

#[tokio::test]
#[ignore]
async fn failing_directory_aborts_the_run_and_deletes_nothing() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies"), subdir("2", "Broken")]);
    driver.set(
        "1",
        movies(vec![file("801", "A.mkv", 100 * MB, "pca", None)]),
    );
    driver.set(
        "2",
        movies(vec![file("802", "B.mkv", 100 * MB, "pcb", None)]),
    );
    run(&engine, &t).await;
    assert!(dir.path().join("Movies/A.strm").exists() && dir.path().join("Broken/B.strm").exists());

    // A disappears remotely AND a directory fails permanently: nothing is
    // deleted, nothing materialised, run aborted, staging cleared.
    driver.set("1", movies(vec![]));
    driver.behavior("2", Behavior::Permanent);
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::AbortedError);
    assert_eq!(report.stats.failed_dirs, 1);
    assert!(
        report
            .error
            .as_deref()
            .is_some_and(|e| e.contains("delete phases skipped"))
    );
    let a = row_by_file_id(&engine.pool, t.id(), "801").await.unwrap();
    assert_eq!(a.status(), FileStatus::Active);

    assert!(dir.path().join("Movies/A.strm").exists());
    let run_row = latest_run(&engine.pool, t.id()).await;
    assert_eq!(run_row.failed_dirs, 1);
    assert!(run_row.bfs_checkpoint.is_none());
    assert_eq!(
        sync_runs::staged_items(
            &engine.pool,
            vane_core::ids::SyncRunId::from_uuid(run_row.id)
        )
        .await
        .unwrap()
        .len(),
        0
    );

    // Flaky directories recover after bounded retries and the run completes.
    driver.set(
        "1",
        movies(vec![file("801", "A.mkv", 100 * MB, "pca", None)]),
    );
    driver.behavior("2", Behavior::Flaky(2));
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed);
    assert_eq!(report.stats.failed_dirs, 0);
}

#[tokio::test]
#[ignore]
async fn metadata_link_429_pauses_full_delete_and_resumes_materialization() {
    let Some((_, a, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    sqlx::query("UPDATE sync_tasks SET soft_delete_scans = 1 WHERE id = $1")
        .bind(t.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("801", "Old.mkv", 100 * MB, "old-play", None)]),
    );
    run(&engine, &t).await;
    assert!(dir.path().join("Movies/Old.strm").exists());

    let bytes = b"<movie/>".to_vec();
    driver.set(
        "1",
        movies(vec![file(
            "802",
            "New.nfo",
            bytes.len() as u64,
            "new-meta",
            Some(&sha1_hex(&bytes)),
        )]),
    );
    driver.downurl_behavior(Behavior::RateLimited);
    let paused = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await
        .unwrap();
    let RunOutcome::PausedCooldown(report) = paused else {
        panic!("metadata 429 must pause the run, got {paused:?}");
    };
    assert_eq!(report.stats.download_failures, 1);
    let old = row_by_file_id(&engine.pool, t.id(), "801").await.unwrap();
    assert_eq!(old.status(), FileStatus::Active);
    assert!(dir.path().join("Movies/Old.strm").exists());
    assert_eq!(
        sync_runs::get(&engine.pool, report.run_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SyncRunStatus::PausedCooldown.as_str()
    );

    driver.downurl_behavior(Behavior::Ok);
    fetcher.put("new-meta", bytes);
    accounts::set_sync_cooldown(&engine.pool, a.id(), None)
        .await
        .unwrap();
    let resumed = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await
        .unwrap();
    assert!(resumed.is_terminal());
    assert_eq!(resumed.report().run_id, report.run_id);
    assert_eq!(resumed.report().status, SyncRunStatus::Completed);
    let old = row_by_file_id(&engine.pool, t.id(), "801").await.unwrap();
    assert_eq!(
        old.status(),
        FileStatus::Active,
        "completed resume supplies only one distinct observation"
    );
    assert!(dir.path().join("Movies/Old.strm").exists());
    elapse_cleanup_grace(&engine, &t).await;
    assert_eq!(run(&engine, &t).await.stats.deleted, 1);
    let old = row_by_file_id(&engine.pool, t.id(), "801").await.unwrap();
    assert_eq!(old.status(), FileStatus::Deleted);
    assert!(!dir.path().join("Movies/Old.strm").exists());
    assert_eq!(read(&dir.path().join("Movies/New.nfo")), b"<movie/>");
}

#[tokio::test]
#[ignore]
async fn metadata_reauth_aborts_full_run_before_delete() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    sqlx::query("UPDATE sync_tasks SET soft_delete_scans = 1 WHERE id = $1")
        .bind(t.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("811", "Old.mkv", 100 * MB, "old-play", None)]),
    );
    run(&engine, &t).await;

    let bytes = b"<movie/>".to_vec();
    driver.set(
        "1",
        movies(vec![file(
            "812",
            "New.nfo",
            bytes.len() as u64,
            "new-meta",
            Some(&sha1_hex(&bytes)),
        )]),
    );
    driver.downurl_behavior(Behavior::Reauth);
    let out = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await
        .unwrap();
    let RunOutcome::Aborted(report) = out else {
        panic!("metadata reauth must abort the run, got {out:?}");
    };
    assert_eq!(report.status, SyncRunStatus::AbortedError);
    let old = row_by_file_id(&engine.pool, t.id(), "811").await.unwrap();
    assert_eq!(old.status(), FileStatus::Active);
    assert!(dir.path().join("Movies/Old.strm").exists());
}

#[tokio::test]
#[ignore]
async fn full_scan_keeps_failed_directory_gate_across_cooldown() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![
        subdir("1", "Broken"),
        subdir("2", "Healthy"),
        subdir("3", "Paused"),
    ]);
    driver.set(
        "1",
        movies(vec![file("801", "Keep.mkv", 100 * MB, "pca", None)]),
    );
    driver.set("2", movies(vec![]));
    driver.set("3", movies(vec![]));
    run(&engine, &t).await;
    driver.behavior("1", Behavior::Permanent);
    driver.behavior("3", Behavior::RateLimited);
    let paused = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(paused.report().status, SyncRunStatus::PausedCooldown);
    assert_eq!(paused.report().stats.failed_dirs, 1);

    driver.behavior("3", Behavior::Ok);
    accounts::set_sync_cooldown(&engine.pool, t.account_id(), None)
        .await
        .unwrap();
    let report = run(&engine, &t).await;
    assert_eq!(report.run_id, paused.report().run_id);
    assert_eq!(report.status, SyncRunStatus::AbortedError);
    assert_eq!(report.stats.failed_dirs, 1);
    let kept = row_by_file_id(&engine.pool, t.id(), "801").await.unwrap();
    assert_eq!(kept.status(), FileStatus::Active);

    assert!(dir.path().join("Broken/Keep.strm").is_file());
}

#[tokio::test]
#[ignore]
async fn delete_budget_freezes_then_approval_rechecks_and_executes() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    fetcher.put("pcc", vec![0u8; 10]);
    driver.root(vec![
        file("901", "A.mkv", 100 * MB, "pca", Some(&"1".repeat(40))),
        file("902", "B.mkv", 100 * MB, "pcb", Some(&"2".repeat(40))),
        file("903", "C.nfo", 10, "pcc", None),
    ]);
    // Budget: any video deletion freezes.
    let strict = with_budget(
        &t,
        BudgetThresholds::new(0, 0, 0).unwrap(),
        DeleteBudget::DEFAULT.meta,
    );
    sync_tasks::update(&engine.pool, &strict).await.unwrap();
    run(&engine, &t).await;
    for n in ["A.strm", "B.strm", "C.nfo"] {
        assert!(dir.path().join(n).exists(), "{n}");
    }

    // Everything vanishes remotely: grace scan first (soft_delete_scans = 2).
    driver.root(vec![]);
    run(&engine, &t).await;
    elapse_cleanup_grace(&engine, &t).await;
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::DeleteFrozen);
    assert_eq!(report.stats.frozen, 3);
    let pending = pending_deletes::list_pending(&engine.pool, t.id())
        .await
        .unwrap();
    assert_eq!(pending.len(), 3);
    for id in ["901", "902", "903"] {
        assert_eq!(
            row_by_file_id(&engine.pool, t.id(), id)
                .await
                .unwrap()
                .status(),
            FileStatus::DeleteFrozen
        );
    }
    for n in ["A.strm", "B.strm", "C.nfo"] {
        assert!(dir.path().join(n).exists(), "{n} kept while frozen");
    }
    // A frozen file reappearing on a normal scan is restored automatically.
    driver.root(vec![file("903", "C.nfo", 10, "pcc", None)]);
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.unfrozen, 1);
    let c = row_by_file_id(&engine.pool, t.id(), "903").await.unwrap();
    assert_eq!(c.status(), FileStatus::Active);
    assert_eq!(
        pending_deletes::list_pending(&engine.pool, t.id())
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        pending_deletes::list_for_file(&engine.pool, c.id().as_uuid())
            .await
            .unwrap()[0]
            .resolution()
            .unwrap(),
        PendingDeleteResolution::AutoCancelledReappeared
    );
    driver.root(vec![]);

    // Approval: A missing (sha1 search empty), B reappeared (sha1 hit).
    *driver.presence.lock().unwrap() = Presence::Present(vec!["902"]);
    let report = engine
        .approve_pending(t.id(), ApprovalSelection::All)
        .await
        .unwrap();
    assert_eq!(report.resolved.len(), 1, "{report:?}");
    assert_eq!(report.cancelled_reappeared.len(), 1);
    assert!(report.skipped_stale.is_empty() && report.aborted.is_none());
    assert!(!dir.path().join("A.strm").exists(), "A unlinked");
    assert!(dir.path().join("B.strm").exists(), "B kept (reappeared)");
    let a = row_by_file_id(&engine.pool, t.id(), "901").await.unwrap();
    assert_eq!(a.status(), FileStatus::Deleted);
    let b = row_by_file_id(&engine.pool, t.id(), "902").await.unwrap();
    assert_eq!(b.status(), FileStatus::Active);
    assert!(
        pending_deletes::list_pending(&engine.pool, t.id())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(report.left_pending, 0);
}

#[tokio::test]
#[ignore]
async fn approval_uncertain_identity_keeps_pending_until_presence_or_absence_is_proven() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![
        file("941", "A.mkv", 100 * MB, "pca", Some(&"4".repeat(40))),
        file("942", "B.mkv", 100 * MB, "pcb", Some(&"4".repeat(40))),
    ]);
    let strict = with_budget(
        &t,
        BudgetThresholds::new(0, 0, 0).unwrap(),
        DeleteBudget::DEFAULT.meta,
    );
    sync_tasks::update(&engine.pool, &strict).await.unwrap();
    run(&engine, &t).await;
    driver.root(vec![]);
    run(&engine, &t).await;
    elapse_cleanup_grace(&engine, &t).await;
    assert_eq!(run(&engine, &t).await.status, SyncRunStatus::DeleteFrozen);
    let before = pending_deletes::list_pending(&engine.pool, t.id())
        .await
        .unwrap();
    assert_eq!(before.len(), 2);

    // Full pages and pages whose rows were all discarded must both be retryable.
    for result in [Presence::ForeignId, Presence::Unknown] {
        *driver.presence.lock().unwrap() = result;
        let report = engine
            .approve_pending(t.id(), ApprovalSelection::All)
            .await
            .unwrap();
        assert!(
            report
                .aborted
                .as_deref()
                .is_some_and(|s| s.contains("uncertain"))
        );
        assert_eq!(report.left_pending, 2);
        assert!(report.resolved.is_empty() && report.skipped_stale.is_empty());
        for (id, name) in [("941", "A.strm"), ("942", "B.strm")] {
            assert!(dir.path().join(name).is_file());
            assert_eq!(
                row_by_file_id(&engine.pool, t.id(), id)
                    .await
                    .unwrap()
                    .status(),
                FileStatus::DeleteFrozen
            );
        }
        let pending = pending_deletes::list_pending(&engine.pool, t.id())
            .await
            .unwrap();
        assert_eq!(
            pending.iter().map(|p| p.id).collect::<Vec<_>>(),
            before.iter().map(|p| p.id).collect::<Vec<_>>()
        );
    }

    // A positive match proves presence even in an otherwise incomplete page.
    let a = before.iter().find(|p| p.file_id == "941").unwrap();
    *driver.presence.lock().unwrap() = Presence::Present(vec!["941"]);
    let report = engine
        .approve_pending(
            t.id(),
            ApprovalSelection::Only(vec![vane_core::ids::PendingDeleteId::from_uuid(a.id)]),
        )
        .await
        .unwrap();
    assert_eq!(report.cancelled_reappeared, vec![a.id]);
    assert!(dir.path().join("A.strm").is_file());
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "941")
            .await
            .unwrap()
            .status(),
        FileStatus::Active
    );

    // The remaining original approval can be retried after an exhaustive search.
    *driver.presence.lock().unwrap() = Presence::Missing;
    let report = engine
        .approve_pending(t.id(), ApprovalSelection::All)
        .await
        .unwrap();
    assert_eq!(report.resolved.len(), 1);
    assert!(report.aborted.is_none());
    assert!(!dir.path().join("B.strm").exists());
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "942")
            .await
            .unwrap()
            .status(),
        FileStatus::Deleted
    );
    assert!(
        pending_deletes::list_pending(&engine.pool, t.id())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
#[ignore]
async fn approval_protocol_failure_aborts_and_stale_entries_are_skipped() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![
        file("951", "A.mkv", 100 * MB, "pca", Some(&"9".repeat(40))),
        file("952", "B.mkv", 100 * MB, "pcb", None),
    ]);
    let strict = with_budget(
        &t,
        BudgetThresholds::new(0, 0, 0).unwrap(),
        DeleteBudget::DEFAULT.meta,
    );
    sync_tasks::update(&engine.pool, &strict).await.unwrap();
    run(&engine, &t).await;
    driver.root(vec![]);
    run(&engine, &t).await;
    elapse_cleanup_grace(&engine, &t).await;
    assert_eq!(run(&engine, &t).await.status, SyncRunStatus::DeleteFrozen);
    assert_eq!(
        pending_deletes::list_pending(&engine.pool, t.id())
            .await
            .unwrap()
            .len(),
        2
    );

    // Two empty search bodies → Protocol → the whole recheck aborts, nothing deleted.
    *driver.presence.lock().unwrap() = Presence::Protocol;
    let report = engine
        .approve_pending(t.id(), ApprovalSelection::All)
        .await
        .unwrap();
    assert!(
        report
            .aborted
            .as_deref()
            .is_some_and(|a| a.contains("empty body")),
        "{report:?}"
    );
    assert_eq!((report.resolved.len(), report.left_pending), (0, 2));
    assert!(dir.path().join("A.strm").exists() && dir.path().join("B.strm").exists());
    assert_eq!(
        pending_deletes::list_pending(&engine.pool, t.id())
            .await
            .unwrap()
            .len(),
        2
    );

    // Rate-limited recheck aborts as well (fail closed).
    *driver.presence.lock().unwrap() = Presence::RateLimited;
    let report = engine
        .approve_pending(t.id(), ApprovalSelection::All)
        .await
        .unwrap();
    assert!(report.aborted.is_some() && report.resolved.is_empty());
    assert!(dir.path().join("A.strm").exists());

    // Stale: the row moved on since the freeze (version drift) → SKIPPED_STALE, file intact.
    accounts::set_sync_cooldown(&engine.pool, t.account_id(), None)
        .await
        .unwrap();
    engine.governor.align_cooldowns(
        engine.governor.observe_cooldowns(t.account_id()),
        None,
        None,
    );
    sqlx::query("UPDATE pending_deletes SET expected_row_version = expected_row_version + 1 WHERE file_id = '951'")
        .execute(&engine.pool)
        .await
        .unwrap();
    *driver.presence.lock().unwrap() = Presence::Missing;
    let report = engine
        .approve_pending(t.id(), ApprovalSelection::All)
        .await
        .unwrap();
    assert_eq!(report.skipped_stale.len(), 1, "{report:?}");
    assert!(report.skipped_stale[0].reason.contains("row_version"));
    assert!(
        dir.path().join("A.strm").exists(),
        "stale entries are never deleted"
    );
    // B has no sha1: the parent directory is listed instead (root "" → Movies? no: root).
    assert_eq!(report.resolved.len(), 1, "{report:?}");
    assert!(!dir.path().join("B.strm").exists());
    assert_eq!(
        pending_deletes::list_for_file(
            &engine.pool,
            row_by_file_id(&engine.pool, t.id(), "951")
                .await
                .unwrap()
                .id()
                .as_uuid()
        )
        .await
        .unwrap()[0]
            .resolution()
            .unwrap(),
        PendingDeleteResolution::SkippedStale
    );
}

#[tokio::test]
#[ignore]
async fn reject_keeps_the_file_and_protects_it() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![file("961", "A.mkv", 100 * MB, "pca", None)]);
    let strict = with_budget(
        &t,
        BudgetThresholds::new(0, 0, 0).unwrap(),
        DeleteBudget::DEFAULT.meta,
    );
    sync_tasks::update(&engine.pool, &strict).await.unwrap();
    run(&engine, &t).await;
    driver.root(vec![]);
    run(&engine, &t).await;
    elapse_cleanup_grace(&engine, &t).await;
    assert_eq!(run(&engine, &t).await.status, SyncRunStatus::DeleteFrozen);

    let report = engine
        .reject_pending(t.id(), ApprovalSelection::All)
        .await
        .unwrap();
    assert_eq!(report.resolved.len(), 1, "{report:?}");
    let a = row_by_file_id(&engine.pool, t.id(), "961").await.unwrap();
    assert_eq!(a.status(), FileStatus::Active);
    assert!(a.delete_protected());

    assert!(dir.path().join("A.strm").exists());
    assert!(
        pending_deletes::list_pending(&engine.pool, t.id())
            .await
            .unwrap()
            .is_empty()
    );

    // Protected rows are neither counted nor deleted on later scans.
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed);
    assert_eq!(report.stats.deleted, 0);
    assert!(dir.path().join("A.strm").exists());
    // Lifting the protection (and the strict budget) lets the grace period run its course again.
    sync_tasks::update(&engine.pool, &t).await.unwrap();
    let a = row_by_file_id(&engine.pool, t.id(), "961").await.unwrap();
    media_files::set_delete_protected(&engine.pool, a.id(), a.row_version(), false)
        .await
        .unwrap();
    run(&engine, &t).await;
    elapse_cleanup_grace(&engine, &t).await;
    let report = run(&engine, &t).await;
    assert_eq!(
        report.stats.deleted, 1,
        "independent observations and elapsed grace permit deletion"
    );
    assert!(!dir.path().join("A.strm").exists());
}

#[tokio::test]
#[ignore]
async fn crash_leftover_intents_converge_by_fingerprint() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let movies_dir = dir.path().join("Movies");
    fs::create_dir(&movies_dir).unwrap();
    // (a) WRITING at A.strm with our exact content, remote gone → ACTIVE.
    fs::write(
        movies_dir.join("A.strm"),
        strm_url(&t, "pca", "mkv").as_bytes(),
    )
    .unwrap();
    // (b) WRITING at B.nfo, foreign bytes → CONFLICT_CREATE (file untouched).
    fs::write(movies_dir.join("B.nfo"), b"emby").unwrap();
    // (c) MOVING old C.strm (absent) → D.strm (present, ours) → ACTIVE at D.
    fs::write(
        movies_dir.join("D.strm"),
        strm_url(&t, "pcc", "mkv").as_bytes(),
    )
    .unwrap();
    let a = insert_intent(
        &engine.pool,
        &t,
        "971",
        "Movies/A.mkv",
        FileCategory::Video,
        Some("pca"),
        FileStatus::Writing,
        Some("Movies/A.strm"),
        None,
    )
    .await;
    let b = insert_intent(
        &engine.pool,
        &t,
        "972",
        "Movies/B.nfo",
        FileCategory::Nfo,
        None,
        FileStatus::Writing,
        Some("Movies/B.nfo"),
        None,
    )
    .await;
    let c = insert_intent(
        &engine.pool,
        &t,
        "973",
        "Movies/C.mkv",
        FileCategory::Video,
        Some("pcc"),
        FileStatus::Moving,
        Some("Movies/C.strm"),
        Some("Movies/D.strm"),
    )
    .await;
    let d = insert_intent(
        &engine.pool,
        &t,
        "974",
        "Movies/E.mkv",
        FileCategory::Video,
        Some("pcd"),
        FileStatus::Moving,
        Some("Movies/E.strm"),
        Some("Movies/F.strm"),
    )
    .await;
    assert!(matches!(a.status(), FileStatus::Writing) && matches!(b.status(), FileStatus::Writing));
    assert!(matches!(c.status(), FileStatus::Moving) && matches!(d.status(), FileStatus::Moving));
    driver.root(vec![]); // all four vanished remotely
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.intents_converged, 4, "{report:?}");
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "971")
            .await
            .unwrap()
            .status(),
        FileStatus::Active
    );
    // Foreign bytes remain CONFLICT_CREATE; listing absence cannot expire
    // this registration or alter the foreign file.
    let bb = row_by_file_id(&engine.pool, t.id(), "972").await.unwrap();
    assert_eq!(
        (bb.status(), bb.local_rel_path()),
        (FileStatus::ConflictCreate, None)
    );
    assert_eq!(report.stats.conflict_create_expired, 0);
    assert_eq!(read(&movies_dir.join("B.nfo")), b"emby");
    let cc = row_by_file_id(&engine.pool, t.id(), "973").await.unwrap();
    assert_eq!(
        (cc.status(), cc.local_rel_path()),
        (FileStatus::Active, Some("Movies/D.strm"))
    );
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "974")
            .await
            .unwrap()
            .status(),
        FileStatus::Deleted
    );
}

#[tokio::test]
#[ignore]
async fn symlinked_directory_inside_the_root_is_never_followed() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), dir.path().join("Movies")).unwrap();
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        movies(vec![file("991", "X.mkv", 100 * MB, "pcx", None)]),
    );
    let report = run(&engine, &t).await;
    assert!(report.stats.fs_errors >= 1, "{report:?}");
    assert_eq!(
        read_dir_count(outside.path()),
        0,
        "nothing escaped the root"
    );
    let row = row_by_file_id(&engine.pool, t.id(), "991").await.unwrap();
    assert_ne!(
        row.status(),
        FileStatus::Active,
        "never claimed a path through a symlink"
    );
    // A prefix alone never establishes ownership.
    fs::remove_file(dir.path().join("Movies")).unwrap();
    fs::create_dir(dir.path().join("Movies")).unwrap();
    let foreign = dir.path().join("Movies/.vane.tmp.leftover");
    fs::write(&foreign, b"private").unwrap();
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.temp_files_swept, 0);
    assert_eq!(read(&foreign), b"private");
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "991")
            .await
            .unwrap()
            .status(),
        FileStatus::Active
    );
    assert_eq!(
        read(&dir.path().join("Movies/X.strm")),
        strm_url(&t, "pcx", "mkv").as_bytes()
    );
}

fn read_dir_count(p: &std::path::Path) -> usize {
    fs::read_dir(p).map(|d| d.count()).unwrap_or(0)
}

#[tokio::test]
#[ignore]
async fn startup_reconciliation_archives_stale_runs_and_keeps_one_resumable() {
    let Some((_, _, t, _, _, engine, _)) = setup().await else {
        return;
    };
    // RUNNING with a checkpoint → PAUSED_COOLDOWN (staging kept).
    let r1 = new_running_run(&engine.pool, t.id()).await;
    sync_runs::commit_page(
        &engine.pool,
        r1.id,
        &[staged("1", "a.mkv", FileCategory::Video, 1)],
        &serde_json::json!({"queue": [], "cursors": [null]}),
    )
    .await
    .unwrap();
    // RUNNING without → ABORTED_ERROR (staging cleared).
    let r2 = new_running_run(&engine.pool, t.id()).await;
    sync_runs::commit_page(
        &engine.pool,
        r2.id,
        &[staged("2", "b.mkv", FileCategory::Video, 1)],
        &serde_json::json!({"queue": [], "cursors": [null]}),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE sync_runs SET bfs_checkpoint = NULL WHERE id = $1")
        .bind(r2.id.as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    let report =
        vane_library_adapter::reconcile_startup(&engine.pool, &engine.locks, "restart during test")
            .await
            .unwrap();
    assert!(report.paused >= 1 && report.aborted >= 1, "{report:?}");
    assert_eq!(
        sync_runs::get(&engine.pool, r1.id)
            .await
            .unwrap()
            .unwrap()
            .status()
            .unwrap(),
        SyncRunStatus::PausedCooldown
    );
    assert_eq!(
        sync_runs::get(&engine.pool, r2.id)
            .await
            .unwrap()
            .unwrap()
            .status()
            .unwrap(),
        SyncRunStatus::AbortedError
    );
    assert_eq!(
        sync_runs::staged_items(&engine.pool, r2.id)
            .await
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        sync_runs::staged_items(&engine.pool, r1.id)
            .await
            .unwrap()
            .len(),
        1
    );
    // Orphaned staging of terminal runs is purged.
    sync_runs::commit_page(
        &engine.pool,
        r2.id,
        &[staged("3", "c.mkv", FileCategory::Video, 1)],
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    assert!(
        vane_library_adapter::reconcile_startup(&engine.pool, &engine.locks, "again")
            .await
            .unwrap()
            .orphan_staging
            >= 1
    );

    // Every paused run retains its own identity and staging; no implicit supersession.
    let r3 = new_running_run(&engine.pool, t.id()).await;
    sync_runs::set_status(&engine.pool, r3.id, SyncRunStatus::PausedCooldown, None)
        .await
        .unwrap();
    sync_runs::commit_page(
        &engine.pool,
        r3.id,
        &[staged("4", "d.mkv", FileCategory::Video, 1)],
        &serde_json::json!({"queue": [], "cursors": [null]}),
    )
    .await
    .unwrap();
    vane_library_adapter::reconcile_startup(&engine.pool, &engine.locks, "again")
        .await
        .unwrap();
    let paused = sync_runs::paused_run(&engine.pool, t.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(paused.id, r3.id.as_uuid(), "the newest paused run survives");
    assert_eq!(
        sync_runs::get(&engine.pool, r1.id)
            .await
            .unwrap()
            .unwrap()
            .status()
            .unwrap(),
        SyncRunStatus::PausedCooldown
    );
    assert_eq!(
        sync_runs::staged_items(&engine.pool, r1.id)
            .await
            .unwrap()
            .len(),
        1,
        "paused staging remains attached to its original run"
    );
}

#[tokio::test]
#[ignore]
async fn disabled_tasks_refuse_to_run_unless_forced() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![]);
    let disabled = SyncTask::rehydrate(vane_library::entity::SyncTaskParams {
        id: t.id(),
        name: t.name().to_owned(),
        account_id: t.account_id(),
        remote_root_id: t.remote_root_id().clone(),
        remote_root_path: vane_core::path::RemotePath::new(t.remote_root_path().as_str()).unwrap(),
        local_root: vane_core::path::normalize_local_root(t.local_root().as_str()).unwrap(),
        delete_budget: DeleteBudget::DEFAULT,
        soft_delete_scans: 2,
        path_policy: vane_core::path::PathPolicy::default(),
        fsync_files: false,
        sync_options: Default::default(),
        incremental_cron_expr: None,
        enabled: false,
    })
    .unwrap();
    sync_tasks::update(&engine.pool, &disabled).await.unwrap();
    let err = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        vane_library_adapter::AdapterError::TaskDisabled(_)
    ));
    let out = engine
        .run_scoped_full(
            t.id(),
            "",
            RunOptions {
                force: true,
                nowait: false,
                mode: vane_library::enums::SyncRunMode::Full,
            },
        )
        .await
        .unwrap();
    assert!(out.is_terminal());
    assert_eq!(out.report().stats.failed_dirs, 0);
    drop(dir);
}

#[tokio::test]
#[ignore]
async fn root_level_files_reserve_their_names_across_scans() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    // First scan: a video directly under the remote root lands at the root.
    driver.root(vec![file("301", "Movie.mkv", 700 * MB, "pc1", None)]);
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    assert_eq!(
        read(&dir.path().join("Movie.strm")),
        strm_url(&t, "pc1", "mkv").as_bytes()
    );

    // A same-stem sibling arrives: the root-level `Movie.strm` must be seen as
    // taken so the newcomer gets `Movie - mp4.strm` instead of colliding on
    // `uq_media_files_owned_local_path` (which used to abort the whole run).
    driver.root(vec![
        file("301", "Movie.mkv", 700 * MB, "pc1", None),
        file("302", "Movie.mp4", 800 * MB, "pc2", None),
    ]);
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    assert_eq!((report.stats.created, report.stats.fs_errors), (1, 0));
    assert_eq!(
        read(&dir.path().join("Movie.strm")),
        strm_url(&t, "pc1", "mkv").as_bytes()
    );
    assert_eq!(
        read(&dir.path().join("Movie - mp4.strm")),
        strm_url(&t, "pc2", "mp4").as_bytes()
    );
    let r2 = row_by_file_id(&engine.pool, t.id(), "302").await.unwrap();
    assert_eq!(r2.local_rel_path(), Some("Movie - mp4.strm"));
}

#[tokio::test]
#[ignore]
async fn blocked_move_keeps_the_old_path_reserved_for_later_files() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("401", "A.mkv", 700 * MB, "pc1", None)]),
    );
    run(&engine, &t).await;
    let movies_dir = dir.path().join("Movies");
    assert_eq!(
        read(&movies_dir.join("A.strm")),
        strm_url(&t, "pc1", "mkv").as_bytes()
    );

    // Run 2: `A.mkv` was renamed to `1.mkv` remotely (sorts before `A.mp4`),
    // but a foreign file sits at the new target so the move is blocked. The
    // same run also brings a brand-new `A.mp4`, whose first name choice is the
    // old path `A.strm` — still held by the `CONFLICT_MOVE` row.
    fs::write(movies_dir.join("1.strm"), b"foreign").unwrap();
    driver.set(
        "1",
        movies(vec![
            file("401", "1.mkv", 700 * MB, "pc1", None),
            file("402", "A.mp4", 800 * MB, "pc2", None),
        ]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    assert_eq!((report.stats.conflicts_move, report.stats.created), (1, 1));
    let r1 = row_by_file_id(&engine.pool, t.id(), "401").await.unwrap();
    assert_eq!(r1.status(), FileStatus::ConflictMove);
    assert_eq!(r1.local_rel_path(), Some("Movies/A.strm"));
    assert_eq!(
        read(&movies_dir.join("1.strm")),
        b"foreign",
        "target untouched"
    );
    assert_eq!(
        read(&movies_dir.join("A.strm")),
        strm_url(&t, "pc1", "mkv").as_bytes()
    );
    let r2 = row_by_file_id(&engine.pool, t.id(), "402").await.unwrap();
    assert_eq!(r2.status(), FileStatus::Active);
    assert_eq!(r2.local_rel_path(), Some("Movies/A - mp4.strm"));
    assert_eq!(
        read(&movies_dir.join("A - mp4.strm")),
        strm_url(&t, "pc2", "mp4").as_bytes()
    );
}

#[tokio::test]
#[ignore]
async fn fs_error_on_an_owned_file_never_counts_as_remote_missing() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("501", "Movie.mkv", 700 * MB, "pc1", None)]),
    );
    let first = run(&engine, &t).await;
    let movies_dir = dir.path().join("Movies");
    assert_eq!(
        read(&movies_dir.join("Movie.strm")),
        strm_url(&t, "pc1", "mkv").as_bytes()
    );

    // The pick code changes in place (new `.strm` content), but the directory
    // is read-only: the rewrite fails per-file. The file is still present
    // remotely, so it must still count as seen.
    if rustix::process::geteuid().is_root() {
        eprintln!("running as root — permissions do not block writes; skipping");
        return;
    }
    fs::set_permissions(&movies_dir, fs::Permissions::from_mode(0o555)).unwrap();
    driver.set(
        "1",
        movies(vec![file("501", "Movie.mkv", 700 * MB, "pc1b", None)]),
    );
    let second = run(&engine, &t).await;
    let row = row_by_file_id(&engine.pool, t.id(), "501").await.unwrap();
    fs::set_permissions(&movies_dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(second.status, SyncRunStatus::Completed, "{second:?}");
    assert_eq!(second.stats.fs_errors, 1, "{second:?}");
    assert_eq!(row.status(), FileStatus::Active);

    assert_eq!(
        read(&movies_dir.join("Movie.strm")),
        strm_url(&t, "pc1", "mkv").as_bytes(),
        "nothing changed on disk"
    );

    // Writable again: the pending change is applied.
    let third = run(&engine, &t).await;
    assert_eq!(third.stats.rewritten, 1, "{third:?}");
    assert_eq!(
        read(&movies_dir.join("Movie.strm")),
        strm_url(&t, "pc1b", "mkv").as_bytes()
    );
    drop(first);
}

#[tokio::test]
#[ignore]
async fn moving_orphan_with_a_foreign_target_is_neither_adopted_nor_unlinked() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("601", "A.mkv", 700 * MB, "pc601", None)]),
    );
    run(&engine, &t).await;
    let movies_dir = dir.path().join("Movies");
    // Crash mid-move: the intent was written, the source is gone and a file
    // that is *not* ours (a `.strm` for another pick code) sits at the target.
    let row = row_by_file_id(&engine.pool, t.id(), "601").await.unwrap();
    transition_row(
        &engine.pool,
        row,
        FileStatus::Moving,
        Some("Movies/A.strm"),
        Some("Movies/B.strm"),
    )
    .await;
    fs::remove_file(movies_dir.join("A.strm")).unwrap();
    let foreign = strm_url(&t, "pcOther", "mkv").as_bytes().to_vec();
    fs::write(movies_dir.join("B.strm"), &foreign).unwrap();
    driver.set("1", movies(vec![])); // the file vanished remotely: orphan intent

    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    assert_eq!(
        (
            report.stats.intents_converged,
            report.stats.fs_errors,
            report.stats.deleted
        ),
        (1, 0, 0)
    );
    let row = row_by_file_id(&engine.pool, t.id(), "601").await.unwrap();
    assert_eq!(
        (row.status(), row.local_rel_path()),
        (FileStatus::Deleted, None),
        "a foreign target is never adopted as ours"
    );
    assert_eq!(
        read(&movies_dir.join("B.strm")),
        foreign,
        "target untouched"
    );
    assert!(!movies_dir.join("A.strm").exists());

    // Later scans keep leaving the foreign file alone.
    run(&engine, &t).await;
    assert_eq!(read(&movies_dir.join("B.strm")), foreign);
}

#[tokio::test]
#[ignore]
async fn blocked_move_with_a_vanished_source_recreates_without_clobbering() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("611", "A.mkv", 700 * MB, "pc611", None)]),
    );
    run(&engine, &t).await;
    let movies_dir = dir.path().join("Movies");
    // Remote rename to B.mkv; the source vanished on disk and a foreign file
    // occupies the new target.
    driver.set(
        "1",
        movies(vec![file("611", "B.mkv", 700 * MB, "pc611", None)]),
    );
    fs::remove_file(movies_dir.join("A.strm")).unwrap();
    let foreign = strm_url(&t, "pcOther", "mkv").as_bytes().to_vec();
    fs::write(movies_dir.join("B.strm"), &foreign).unwrap();

    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    assert_eq!(
        (
            report.stats.conflicts_move,
            report.stats.conflicts_create,
            report.stats.created
        ),
        (1, 1, 0),
        "{report:?}"
    );
    let row = row_by_file_id(&engine.pool, t.id(), "611").await.unwrap();
    assert_eq!(
        (row.status(), row.local_rel_path()),
        (FileStatus::ConflictCreate, None),
        "falls back to a create that refuses the foreign occupant"
    );
    assert_eq!(
        read(&movies_dir.join("B.strm")),
        foreign,
        "target untouched"
    );
    assert!(!movies_dir.join("A.strm").exists());

    // Once the occupant is gone the file is created at the planned path.
    fs::remove_file(movies_dir.join("B.strm")).unwrap();
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.created, 1, "{report:?}");
    let row = row_by_file_id(&engine.pool, t.id(), "611").await.unwrap();
    assert_eq!(
        (row.status(), row.local_rel_path()),
        (FileStatus::Active, Some("Movies/B.strm"))
    );
    assert_eq!(
        read(&movies_dir.join("B.strm")),
        strm_url(&t, "pc611", "mkv").as_bytes()
    );
}

#[tokio::test]
#[ignore]
async fn writing_orphan_without_a_parent_directory_converges_to_deleted() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    // Crash before the parent directory was ever created: the intent target
    // cannot even be opened. It must converge (nothing was written), not
    // stay `WRITING` forever.
    insert_intent(
        &engine.pool,
        &t,
        "621",
        "Movies/X.mkv",
        FileCategory::Video,
        Some("pc621"),
        FileStatus::Writing,
        Some("Movies/X.strm"),
        None,
    )
    .await;
    assert!(!dir.path().join("Movies").exists());
    driver.root(vec![]);
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    assert_eq!(
        (report.stats.intents_converged, report.stats.fs_errors),
        (1, 0)
    );
    let row = row_by_file_id(&engine.pool, t.id(), "621").await.unwrap();
    assert_eq!(row.status(), FileStatus::Deleted);
}

#[tokio::test]
#[ignore]
async fn changed_metadata_is_re_downloaded_and_a_failed_download_keeps_the_signal() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    let v1: Vec<u8> = b"<plot>v1</plot>".to_vec();
    let v2: Vec<u8> = b"<plot>v2 -- extended plot</plot>".to_vec();
    let v3: Vec<u8> = b"<plot>v3</plot>".to_vec();
    let nfo = |bytes: &[u8]| {
        file(
            "701",
            "Movie.nfo",
            bytes.len() as u64,
            "pcnfo",
            Some(&sha1_hex(bytes)),
        )
    };
    let path = dir.path().join("Movies/Movie.nfo");
    driver.root(tree_movies());
    driver.set("1", movies(vec![nfo(&v1)]));
    fetcher.put("pcnfo", v1.clone());
    run(&engine, &t).await;
    assert_eq!(read(&path), v1);

    // The remote content changes: the new bytes are downloaded and written.
    driver.set("1", movies(vec![nfo(&v2)]));
    fetcher.objects.lock().unwrap().clear();
    fetcher.put("pcnfo", v2.clone());
    let report = run(&engine, &t).await;
    assert_eq!(
        (report.stats.rewritten, report.stats.updated),
        (1, 1),
        "{report:?}"
    );
    assert_eq!(read(&path), v2);
    let row = row_by_file_id(&engine.pool, t.id(), "701").await.unwrap();
    assert_eq!(
        row.sha1().map(|s| s.as_str().to_owned()),
        Some(sha1_hex(&v2))
    );

    // It changes again but the CDN has nothing: the download fails and the
    // recorded facts stay at v2, so the change is retried next run.
    driver.set("1", movies(vec![nfo(&v3)]));
    fetcher.objects.lock().unwrap().clear();
    let report = run(&engine, &t).await;
    assert_eq!(
        (report.stats.download_failures, report.stats.updated),
        (1, 0),
        "{report:?}"
    );
    assert_eq!(read(&path), v2);
    let row = row_by_file_id(&engine.pool, t.id(), "701").await.unwrap();
    assert_eq!(
        row.sha1().map(|s| s.as_str().to_owned()),
        Some(sha1_hex(&v2))
    );

    // CDN recovers: v3 lands and the facts follow.
    fetcher.put("pcnfo", v3.clone());
    let report = run(&engine, &t).await;
    assert_eq!(
        (report.stats.rewritten, report.stats.updated),
        (1, 1),
        "{report:?}"
    );
    assert_eq!(read(&path), v3);
    let row = row_by_file_id(&engine.pool, t.id(), "701").await.unwrap();
    assert_eq!(
        row.sha1().map(|s| s.as_str().to_owned()),
        Some(sha1_hex(&v3))
    );

    // A locally deleted copy is re-created even though the remote is unchanged.
    fs::remove_file(&path).unwrap();
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.created, 1, "{report:?}");
    assert_eq!(read(&path), v3);
}

#[tokio::test]
#[ignore]
async fn copy_then_delete_on_the_netdisk_is_matched_as_a_move() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    let movies_dir = dir.path().join("Movies");
    let s = "d".repeat(40);
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("801", "A.mkv", 700 * MB, "pc801", Some(&s))]),
    );
    run(&engine, &t).await;
    assert_eq!(
        read(&movies_dir.join("A.strm")),
        strm_url(&t, "pc801", "mkv").as_bytes()
    );

    // The file was copied to B.mkv (new id, new pick code, same bytes) and the
    // original deleted: the existing row is re-identified and its file moved
    // instead of being deleted and re-created.
    driver.set(
        "1",
        movies(vec![file("802", "B.mkv", 700 * MB, "pc802", Some(&s))]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    assert_eq!(
        (
            report.stats.moved,
            report.stats.rewritten,
            report.stats.created,
            report.stats.deleted
        ),
        (1, 1, 0, 0)
    );
    assert!(!movies_dir.join("A.strm").exists());
    assert_eq!(
        read(&movies_dir.join("B.strm")),
        strm_url(&t, "pc802", "mkv").as_bytes()
    );
    let row = row_by_file_id(&engine.pool, t.id(), "802").await.unwrap();
    assert_eq!(
        (row.status(), row.local_rel_path()),
        (FileStatus::Active, Some("Movies/B.strm"))
    );
    assert_eq!(
        row.play_key().map(|k| k.as_str().to_owned()).as_deref(),
        Some("pc802")
    );
    assert!(
        row_by_file_id(&engine.pool, t.id(), "801").await.is_none(),
        "identity rewritten"
    );
    assert_eq!(rows(&engine.pool, t.id()).await.len(), 1);

    // Unchanged afterwards.
    let report = run(&engine, &t).await;
    assert_eq!(
        (
            report.stats.moved,
            report.stats.created,
            report.stats.rewritten
        ),
        (0, 0, 0)
    );

    // Two identical copies vanish and one comes back: ambiguous, so nothing is
    // guessed — the arrival is created and the old rows go missing.
    driver.set(
        "1",
        movies(vec![
            file("802", "B.mkv", 700 * MB, "pc802", Some(&s)),
            file("803", "C.mkv", 700 * MB, "pc803", Some(&s)),
            file("804", "D.mkv", 700 * MB, "pc804", Some(&s)),
        ]),
    );
    run(&engine, &t).await;
    driver.set(
        "1",
        movies(vec![
            file("802", "B.mkv", 700 * MB, "pc802", Some(&s)),
            file("805", "E.mkv", 700 * MB, "pc805", Some(&s)),
        ]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(
        (report.stats.created, report.stats.moved),
        (1, 0),
        "{report:?}"
    );
    assert!(movies_dir.join("E.strm").exists());
    for old in ["803", "804"] {
        let count:i32 = sqlx::query_scalar("SELECT observations FROM library_missing m JOIN media_files f ON f.id=m.media_file_id WHERE f.task_id=$1 AND f.file_id=$2").bind(t.id().as_uuid()).bind(old).fetch_one(&engine.pool).await.unwrap();
        assert_eq!(count, 1);
    }

    // Same `play_key` under a new id with no sha1 at all: matched by pick code.
    let nfo: Vec<u8> = b"0123456789".to_vec();
    fetcher.put("pcm", nfo.clone());
    driver.set("1", movies(vec![file("811", "M.nfo", 10, "pcm", None)]));
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.created, 1, "{report:?}");
    assert_eq!(read(&movies_dir.join("M.nfo")), nfo);
    driver.set("1", movies(vec![file("812", "M.nfo", 10, "pcm", None)]));
    let report = run(&engine, &t).await;
    assert_eq!(
        (
            report.stats.created,
            report.stats.moved,
            report.stats.updated
        ),
        (0, 0, 1),
        "{report:?}"
    );
    let row = row_by_file_id(&engine.pool, t.id(), "812").await.unwrap();
    assert_eq!(
        (row.status(), row.local_rel_path()),
        (FileStatus::Active, Some("Movies/M.nfo"))
    );
    assert!(row_by_file_id(&engine.pool, t.id(), "811").await.is_none());
    assert_eq!(read(&movies_dir.join("M.nfo")), nfo, "never re-downloaded");
}

#[tokio::test]
#[ignore]
async fn blocked_adoption_keeps_the_held_copy_playable_and_retries_the_move() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let movies_dir = dir.path().join("Movies");
    let s = "e".repeat(40);
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("821", "A.mkv", 700 * MB, "pc821", Some(&s))]),
    );
    run(&engine, &t).await;
    // Copied to B.mkv (original deleted) while a foreign file occupies the
    // new local name.
    let foreign = strm_url(&t, "pcOther", "mkv").as_bytes().to_vec();
    fs::write(movies_dir.join("B.strm"), &foreign).unwrap();
    driver.set(
        "1",
        movies(vec![file("822", "B.mkv", 700 * MB, "pc822", Some(&s))]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    assert_eq!((report.stats.conflicts_move, report.stats.created), (1, 0));
    let row = row_by_file_id(&engine.pool, t.id(), "822").await.unwrap();
    assert_eq!(row.status(), FileStatus::ConflictMove);
    assert_eq!(row.local_rel_path(), Some("Movies/A.strm"));

    assert!(row_by_file_id(&engine.pool, t.id(), "821").await.is_none());
    assert_eq!(
        read(&movies_dir.join("A.strm")),
        strm_url(&t, "pc822", "mkv").as_bytes(),
        "held copy follows the new pick code"
    );
    assert_eq!(
        read(&movies_dir.join("B.strm")),
        foreign,
        "occupant untouched"
    );

    // Occupant gone: the pending move completes.
    fs::remove_file(movies_dir.join("B.strm")).unwrap();
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.moved, 1, "{report:?}");
    assert!(!movies_dir.join("A.strm").exists());
    assert_eq!(
        read(&movies_dir.join("B.strm")),
        strm_url(&t, "pc822", "mkv").as_bytes()
    );
}

#[tokio::test]
#[ignore]
async fn blocked_move_refreshes_the_held_copy_before_recording_new_facts() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    let movies_dir = dir.path().join("Movies");
    let v1: Vec<u8> = b"<plot>v1</plot>".to_vec();
    let v2: Vec<u8> = b"<plot>v2 -- replaced remotely</plot>".to_vec();
    let v3: Vec<u8> = b"<plot>v3 -- replaced again</plot>".to_vec();
    let nfo = |pc: &'static str, bytes: &[u8]| {
        file(
            "901",
            "N.nfo",
            bytes.len() as u64,
            pc,
            Some(&sha1_hex(bytes)),
        )
    };
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file(
            "901",
            "M.nfo",
            v1.len() as u64,
            "pcm",
            Some(&sha1_hex(&v1)),
        )]),
    );
    fetcher.put("pcm", v1.clone());
    run(&engine, &t).await;
    assert_eq!(read(&movies_dir.join("M.nfo")), v1);

    // Renamed to N.nfo with new bytes, but a foreign file sits at N.nfo: the
    // move is blocked, the held copy is refreshed in place first, and only
    // then are the new facts recorded.
    fs::write(movies_dir.join("N.nfo"), b"foreign").unwrap();
    driver.set("1", movies(vec![nfo("pcn", &v2)]));
    fetcher.objects.lock().unwrap().clear();
    fetcher.put("pcn", v2.clone());
    let report = run(&engine, &t).await;
    assert_eq!(
        (
            report.stats.conflicts_move,
            report.stats.rewritten,
            report.stats.updated
        ),
        (1, 1, 1),
        "{report:?}"
    );
    let row = row_by_file_id(&engine.pool, t.id(), "901").await.unwrap();
    assert_eq!(
        (row.status(), row.local_rel_path()),
        (FileStatus::ConflictMove, Some("Movies/M.nfo"))
    );
    assert_eq!(
        row.sha1().map(|s| s.as_str().to_owned()),
        Some(sha1_hex(&v2)),
        "facts follow the refreshed copy"
    );
    assert_eq!(read(&movies_dir.join("M.nfo")), v2);
    assert_eq!(
        read(&movies_dir.join("N.nfo")),
        b"foreign",
        "occupant untouched"
    );

    // Changed again while the CDN has nothing: the download is deferred and
    // the facts stay at v2 so the change is retried next run.
    driver.set("1", movies(vec![nfo("pcn2", &v3)]));
    fetcher.objects.lock().unwrap().clear();
    let report = run(&engine, &t).await;
    assert_eq!(
        (report.stats.download_failures, report.stats.updated),
        (1, 0),
        "{report:?}"
    );
    let row = row_by_file_id(&engine.pool, t.id(), "901").await.unwrap();
    assert_eq!(
        row.sha1().map(|s| s.as_str().to_owned()),
        Some(sha1_hex(&v2))
    );
    assert_eq!(read(&movies_dir.join("M.nfo")), v2);

    // CDN recovers: the content lands, the facts follow.
    fetcher.put("pcn2", v3.clone());
    let report = run(&engine, &t).await;
    assert_eq!(
        (report.stats.rewritten, report.stats.updated),
        (1, 1),
        "{report:?}"
    );
    let row = row_by_file_id(&engine.pool, t.id(), "901").await.unwrap();
    assert_eq!(
        row.sha1().map(|s| s.as_str().to_owned()),
        Some(sha1_hex(&v3))
    );
    assert_eq!(read(&movies_dir.join("M.nfo")), v3);
    assert_eq!(read(&movies_dir.join("N.nfo")), b"foreign");
}

#[tokio::test]
#[ignore]
async fn kicked_tokens_are_refreshed_per_request_and_reauth_marks_the_account() {
    let Some((key, a, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    // A credential source that rotates the stored token on every
    // refresh_rejected (as the production orchestrator does) and flags the
    // account on mark_reauth_required.
    let pool = engine.pool.clone();
    let source = Arc::new(RotatingCredentialSource {
        store: vane_db::PgCredentialStore::new(pool.clone(), Arc::clone(&key)),
        pool: pool.clone(),
        refreshes: Default::default(),
        marks: Default::default(),
    });
    let engine = engine_with(pool.clone(), Arc::clone(&driver), fetcher, source.clone());
    // Two subdirectories: the first listing is refused with the initial
    // token, the second with its successor — two expirations within one run
    // (a long scan outlives several 2-hour access tokens).
    driver.root(vec![subdir("1", "A"), subdir("2", "B")]);
    driver.set(
        "1",
        DirSpec::new(vec![]).with(Behavior::Kicked(&["ACCESS"])),
    );
    driver.set("2", DirSpec::new(vec![]).with(Behavior::Kicked(&["T1"])));
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed, "{report:?}");
    assert_eq!(
        source.refreshes.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "one refresh per refused request, no per-run cap"
    );
    assert_eq!(driver.calls().len(), 5, "root + refused/replayed pairs");
    let stored = accounts::load_encrypted_credentials(&pool, a.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.1, 3, "both refreshes landed through the CAS");

    // A dead refresh token: the run aborts before any diff and the account is
    // flagged so the scheduler stops dispatching it.
    driver.behavior("2", Behavior::Reauth);
    let out = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(out.report().status, SyncRunStatus::AbortedError, "{out:?}");
    assert!(
        out.report()
            .error
            .as_deref()
            .is_some_and(|e| e.contains("ReauthRequired")),
        "{:?}",
        out.report().error
    );
    assert_eq!(source.marks.load(std::sync::atomic::Ordering::SeqCst), 1);
    let row = accounts::get(&pool, a.id()).await.unwrap().unwrap();
    assert_eq!(
        row.status,
        vane_cloud::enums::AccountStatus::ReauthRequired.as_str()
    );
    drop(dir);
}

#[tokio::test]
#[ignore]
async fn deferred_parent_creation_retains_original_remote_facts_until_content_lands() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("101", "Movie.mkv", 1_500 * MB, "oldkey", None)]),
    );
    fs::write(dir.path().join("Movies"), b"fixture foreign parent").unwrap();
    let first = run(&engine, &t).await;
    assert_eq!(first.stats.fs_errors, 1);
    assert_eq!(first.stats.created, 0);
    let old = media_files::get_by_file_id(&engine.pool, t.id(), "101")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.status(), FileStatus::Writing);
    assert_eq!(old.play_key().unwrap().as_str(), "oldkey");
    driver.set(
        "1",
        movies(vec![file(
            "101",
            "Movie.mkv",
            1_600 * MB,
            "newkey",
            Some(&"a".repeat(40)),
        )]),
    );
    let second = run(&engine, &t).await;
    assert_eq!(second.stats.fs_errors, 1);
    assert_eq!(second.stats.updated, 0);
    let held = media_files::get(&engine.pool, old.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held.play_key(), old.play_key());
    assert_eq!(held.size_bytes(), old.size_bytes());
    assert_eq!(held.sha1(), old.sha1());
    assert_eq!(held.status(), FileStatus::Writing);
    assert_eq!(read(&dir.path().join("Movies")), b"fixture foreign parent");
    // The fixture owner removes its own obstruction; Vane never removes it.
    fs::remove_file(dir.path().join("Movies")).unwrap();
    let third = run(&engine, &t).await;
    assert_eq!(third.stats.created, 1);
    assert_eq!(third.stats.updated, 1);
    let aligned = media_files::get(&engine.pool, old.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(aligned.id(), old.id());
    assert_eq!(aligned.status(), FileStatus::Active);
    assert_eq!(aligned.play_key().unwrap().as_str(), "newkey");
    assert_eq!(aligned.size_bytes(), 1_600 * MB);
    assert!(
        String::from_utf8(read(&dir.path().join("Movies/Movie.strm")))
            .unwrap()
            .contains("newkey")
    );
}

#[tokio::test]
#[ignore]
async fn blocked_existing_create_keeps_old_identity_facts_and_foreign_target() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("101", "Movie.mkv", 1_500 * MB, "oldkey", None)]),
    );
    run(&engine, &t).await;
    let old = media_files::get_by_file_id(&engine.pool, t.id(), "101")
        .await
        .unwrap()
        .unwrap();
    media_files::transition(
        &engine.pool,
        old.id(),
        old.row_version(),
        &media_files::Transition {
            status: FileStatus::Writing,
            local_rel_path: old.local_rel_path().map(str::to_owned),
            pending_target_path: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    fs::write(
        dir.path().join("Movies/Movie.strm"),
        b"fixture foreign target",
    )
    .unwrap();
    driver.set(
        "1",
        movies(vec![file("101", "Movie.mkv", 1_600 * MB, "newkey", None)]),
    );
    let result = run(&engine, &t).await;
    assert_eq!(result.stats.conflicts_create, 1);
    assert_eq!(result.stats.updated, 0);
    let held = media_files::get(&engine.pool, old.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held.status(), FileStatus::ConflictCreate);
    assert_eq!(held.play_key(), old.play_key());
    assert_eq!(held.size_bytes(), old.size_bytes());
    assert_eq!(
        read(&dir.path().join("Movies/Movie.strm")),
        b"fixture foreign target"
    );
}

#[tokio::test]
#[ignore]
async fn stale_create_intent_does_not_write_or_consume_changed_metadata() {
    struct BumpOnFetch {
        pool: sqlx::PgPool,
        id: vane_core::ids::MediaFileId,
        version: u64,
        path: String,
        bytes: Vec<u8>,
    }
    #[async_trait::async_trait]
    impl vane_library_adapter::Fetcher for BumpOnFetch {
        async fn fetch(
            &self,
            _: &str,
            _: &str,
            _: u64,
        ) -> Result<Vec<u8>, vane_library_adapter::AdapterError> {
            media_files::transition(
                &self.pool,
                self.id,
                self.version,
                &media_files::Transition {
                    status: FileStatus::Active,
                    local_rel_path: Some(self.path.clone()),
                    pending_target_path: None,
                },
            )
            .await?
            .unwrap();
            Ok(self.bytes.clone())
        }
    }
    let Some((_, _, t, driver, fetcher, mut engine, dir)) = setup().await else {
        return;
    };
    let old_bytes = b"<movie>old</movie>".to_vec();
    let new_bytes = b"<movie>new facts</movie>".to_vec();
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file(
            "102",
            "Movie.nfo",
            old_bytes.len() as u64,
            "oldkey",
            Some(&sha1_hex(&old_bytes)),
        )]),
    );
    fetcher.put("oldkey", old_bytes);
    run(&engine, &t).await;
    let old = media_files::get_by_file_id(&engine.pool, t.id(), "102")
        .await
        .unwrap()
        .unwrap();
    fs::remove_file(dir.path().join("Movies/Movie.nfo")).unwrap();
    driver.set(
        "1",
        movies(vec![file(
            "102",
            "Movie.nfo",
            new_bytes.len() as u64,
            "newkey",
            Some(&sha1_hex(&new_bytes)),
        )]),
    );
    engine.fetcher = Arc::new(BumpOnFetch {
        pool: engine.pool.clone(),
        id: old.id(),
        version: old.row_version(),
        path: old.local_rel_path().unwrap().to_owned(),
        bytes: new_bytes.clone(),
    });
    let result = run(&engine, &t).await;
    assert_eq!(result.stats.created, 0);
    assert_eq!(result.stats.updated, 0);
    assert_eq!(result.stats.fs_errors, 1);
    assert!(!dir.path().join("Movies/Movie.nfo").exists());
    let held = media_files::get(&engine.pool, old.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held.play_key(), old.play_key());
    assert_eq!(held.size_bytes(), old.size_bytes());
    assert_eq!(held.sha1(), old.sha1());
    assert_eq!(held.delete_protected(), old.delete_protected());
    assert_eq!(held.row_version(), old.row_version() + 2);
    assert_eq!(held.last_seen_run_seq(), result.run_seq);
    assert_eq!(held.status(), FileStatus::Active);
    fetcher.put("newkey", new_bytes.clone());
    engine.fetcher = fetcher;
    let retry = run(&engine, &t).await;
    assert_eq!(retry.stats.created, 1);
    assert_eq!(retry.stats.updated, 1);
    assert_eq!(read(&dir.path().join("Movies/Movie.nfo")), new_bytes);
    let aligned = media_files::get(&engine.pool, old.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(aligned.id(), old.id());
    assert_eq!(aligned.delete_protected(), old.delete_protected());
    assert_eq!(aligned.play_key().unwrap().as_str(), "newkey");
}

#[tokio::test]
#[ignore]
async fn cleanup_does_not_count_an_unsettled_delete() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        movies(vec![
            file("601", "A.mkv", 100 * MB, "pca", None),
            file("602", "B.mkv", 100 * MB, "pcb", None),
        ]),
    );
    run(&engine, &t).await;
    assert!(dir.path().join("Movies/B.strm").exists());

    // Gone remotely: first miss only counts.
    driver.set(
        "1",
        movies(vec![file("601", "A.mkv", 100 * MB, "pca", None)]),
    );
    let report = run(&engine, &t).await;
    assert_eq!(
        (report.stats.missing_advanced, report.stats.deleted),
        (1, 0)
    );
    let b = row_by_file_id(&engine.pool, t.id(), "602").await.unwrap();
    assert_eq!(b.status(), FileStatus::Active);
    assert!(dir.path().join("Movies/B.strm").exists());

    // A second immediate observation cannot replace elapsed time.
    assert_eq!(run(&engine, &t).await.stats.deleted, 0);
    assert!(dir.path().join("Movies/B.strm").exists());
    elapse_cleanup_grace(&engine, &t).await;

    // A suppressed UPDATE has the same RETURNING result as a stale version.
    // Parallel tests share media_files. Scope both the trigger and its
    // function to this fixture, even if the run fails unexpectedly.
    let hook = format!("skip_delete_{}", b.id().as_uuid().simple());
    sqlx::raw_sql(&format!(
        "CREATE FUNCTION {hook}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END $$;
      CREATE TRIGGER {hook} BEFORE UPDATE ON media_files FOR EACH ROW
      WHEN (NEW.id = '{}' AND NEW.status = 'DELETED') EXECUTE FUNCTION {hook}()",
        b.id().as_uuid()
    ))
    .execute(&engine.pool)
    .await
    .unwrap();
    let error = engine
        .run_scoped_full(t.id(), "", RunOptions::default())
        .await;
    sqlx::raw_sql(&format!(
        "DROP TRIGGER {hook} ON media_files; DROP FUNCTION {hook}()"
    ))
    .execute(&engine.pool)
    .await
    .unwrap();
    let error = error.unwrap_err();
    assert!(matches!(error, vane_library_adapter::AdapterError::FileChanged(id) if id == b.id()));
    let deleted: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum((stats->>'deleted')::int),0) FROM sync_runs WHERE task_id=$1",
    )
    .bind(t.id().as_uuid())
    .fetch_one(&engine.pool)
    .await
    .unwrap();
    assert_eq!(deleted, 0);
    assert!(!dir.path().join("Movies/B.strm").exists());
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "602")
            .await
            .unwrap()
            .status(),
        FileStatus::Active
    );
}

#[tokio::test]
#[ignore]
async fn cancelled_output_keeps_target_busy_until_the_disk_worker_returns() {
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };
    use vane_db::LockDomain;
    use vane_library_adapter::fsops::OutputProbe;

    let Some((_, account, source, driver, _, mut engine, _root)) = setup().await else {
        return;
    };
    driver.root(vec![file("101", "Movie.mkv", 700 * MB, "movie", None)]);
    let output = tempfile::tempdir().unwrap();
    let target = task(&account, output.path().to_str().unwrap());
    insert_registered(&engine.pool, &target, Some(source.id().as_uuid())).await;
    let target_root = target.local_root().as_str().to_owned();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let gate = Mutex::new(Some((started_tx, release_rx)));
    engine.blocking_fs = vane_library_adapter::BlockingFs::new(1).on_root_open(move |path| {
        if path == target_root
            && let Some((started, release)) = gate.lock().unwrap().take()
        {
            let _ = started.send(());
            let _ = release.recv_timeout(Duration::from_secs(15));
        }
    });
    let engine = Arc::new(engine);
    let job = {
        let engine = engine.clone();
        tokio::spawn(async move { run(&engine, &source).await })
    };
    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .unwrap()
        .unwrap();
    job.abort();
    assert!(job.await.unwrap_err().is_cancelled());
    assert!(
        engine
            .locks
            .try_acquire(LockDomain::SyncTask, target.id().as_uuid())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(2),
            engine.probe_output(target.id(), target.local_root().as_str())
        )
        .await
        .unwrap()
        .unwrap(),
        OutputProbe::Busy
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), engine.blocking_fs.reserve())
            .await
            .is_err()
    );
    release_tx.send(()).unwrap();
    let guard = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(guard) = engine
                .locks
                .try_acquire(LockDomain::SyncTask, target.id().as_uuid())
                .await
                .unwrap()
            {
                break guard;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(guard.unlock().await.unwrap());
    assert_ne!(
        engine
            .probe_output(target.id(), target.local_root().as_str())
            .await
            .unwrap(),
        OutputProbe::Busy
    );
}

#[tokio::test]
#[ignore]
async fn output_success_and_failure_release_locks_and_allow_source_completion() {
    let Some((_, account, source, driver, _, engine, root)) = setup().await else {
        return;
    };
    driver.root(vec![file("101", "Movie.mkv", 700 * MB, "movie", None)]);
    let output = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let missing = other.path().join("unavailable");
    let good = task(&account, output.path().to_str().unwrap());
    let failed = task(&account, missing.to_str().unwrap());
    fs::create_dir(&missing).unwrap();
    for target in [&good, &failed] {
        insert_registered(&engine.pool, target, Some(source.id().as_uuid())).await;
    }
    fs::rename(&missing, other.path().join("retained")).unwrap();
    let report = run(&engine, &source).await;
    assert_eq!(report.status, SyncRunStatus::Completed);
    assert!(root.path().join("Movie.strm").exists());
    assert!(output.path().join("Movie.strm").exists());
    for (target, expected) in [(&good, "COMPLETED"), (&failed, "ABORTED_ERROR")] {
        let status: String = sqlx::query_scalar(
            "SELECT status FROM sync_runs WHERE task_id=$1 AND source_run_id=$2",
        )
        .bind(target.id().as_uuid())
        .bind(report.run_id.as_uuid())
        .fetch_one(&engine.pool)
        .await
        .unwrap();
        assert_eq!(status, expected);
        assert!(
            engine
                .locks
                .try_acquire(vane_db::LockDomain::SyncTask, target.id().as_uuid())
                .await
                .unwrap()
                .unwrap()
                .unlock()
                .await
                .unwrap()
        );
    }
}
