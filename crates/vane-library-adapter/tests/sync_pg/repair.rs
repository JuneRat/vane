use super::*;
use vane_library::enums::SyncRunMode;

use vane_library::entity::MediaFile;
use vane_library_adapter::{
    AdapterError,
    repair::{RepairAction, RepairFile, RepairRequest},
};

fn selection(action: RepairAction, rows: &[MediaFile]) -> RepairRequest {
    RepairRequest::new(
        action,
        rows.iter()
            .map(|r| RepairFile {
                id: r.id().as_uuid(),
                row_version: r.row_version(),
            })
            .collect(),
    )
    .unwrap()
}

async fn repair(
    engine: &Arc<LibraryRuntime>,
    task: &SyncTask,
    action: RepairAction,
    ids: &[&str],
) -> vane_library_adapter::RunReport {
    let mut rows = Vec::new();
    for id in ids {
        rows.push(row_by_file_id(&engine.pool, task.id(), id).await.unwrap());
    }
    let reserved = engine
        .try_reserve_repair(task.id(), selection(action, &rows))
        .await
        .unwrap();
    assert!(
        reserved.run_id().is_some(),
        "audit receipt exists before the worker starts"
    );
    assert!(!reserved.is_resume());
    reserved.run().await.unwrap().report().clone()
}

#[tokio::test]
#[ignore]
async fn rebuild_is_selected_missing_only_and_never_advances_deletion_or_watermark() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    driver.root(vec![
        subdir("1", "Movies"),
        file("2", "Keep.mkv", 20 * MB, "keep", None),
        file("3", "Foreign.mkv", 20 * MB, "foreign", None),
        file("4", "Untouched.mkv", 20 * MB, "untouched", None),
    ]);
    driver.set(
        "1",
        DirSpec::new(vec![file("1", "Lost.mkv", 20 * MB, "lost", None)]),
    );
    driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "Movies")])]);
    run(&engine, &t).await;
    let watermark = sync_tasks::get_row(&engine.pool, t.id())
        .await
        .unwrap()
        .unwrap()
        .incremental_watermark;
    let untouched = row_by_file_id(&engine.pool, t.id(), "4").await.unwrap();
    let keep_mtime = mtime(&dir.path().join("Keep.strm"));
    fs::remove_dir_all(dir.path().join("Movies")).unwrap();
    fs::remove_file(dir.path().join("Untouched.strm")).unwrap();
    fs::write(dir.path().join("Foreign.strm"), b"external content").unwrap();
    let report = repair(&engine, &t, RepairAction::RebuildStrm, &["1", "2", "3"]).await;
    assert_eq!(report.status, SyncRunStatus::Completed);
    assert_eq!(
        (
            report.stats.created,
            report.stats.repair_skipped,
            report.stats.deleted,
            report.stats.missing_advanced
        ),
        (1, 2, 0, 0)
    );
    assert_eq!(
        read(&dir.path().join("Movies/Lost.strm")),
        strm_url(&t, "lost", "mkv").as_bytes()
    );
    assert_eq!(read(&dir.path().join("Foreign.strm")), b"external content");
    assert_eq!(mtime(&dir.path().join("Keep.strm")), keep_mtime);
    assert!(!dir.path().join("Untouched.strm").exists());
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "4")
            .await
            .unwrap()
            .row_version(),
        untouched.row_version()
    );
    assert_eq!(
        sync_tasks::get_row(&engine.pool, t.id())
            .await
            .unwrap()
            .unwrap()
            .incremental_watermark,
        watermark
    );
    let run = sync_runs::get(&engine.pool, report.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.mode().unwrap(), SyncRunMode::FileRepair);
    assert!(run.progress.to_string().contains("REPAIR_LOCAL_OCCUPIED"));
    assert!(run.progress.to_string().contains("REPAIR_NOT_MISSING"));
}

#[tokio::test]
#[ignore]
async fn retry_recovers_create_move_and_initial_metadata_download_failures() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    fs::write(dir.path().join("A.strm"), b"foreign").unwrap();
    let meta = b"<movie>new</movie>".to_vec();
    let hash = sha1_hex(&meta);
    driver.root(vec![
        file("1", "A.mkv", 20 * MB, "aa", None),
        file("2", "B.mkv", 20 * MB, "bb", None),
        file("3", "A.nfo", meta.len() as u64, "meta", Some(&hash)),
    ]);
    let report = run(&engine, &t).await;
    assert_eq!(report.stats.download_failures, 1);
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "1")
            .await
            .unwrap()
            .status(),
        FileStatus::ConflictCreate
    );
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "3")
            .await
            .unwrap()
            .status(),
        FileStatus::Writing
    );
    fs::write(dir.path().join("Renamed.strm"), b"another foreign").unwrap();
    driver.root(vec![
        file("1", "A.mkv", 20 * MB, "aa", None),
        file("2", "Renamed.mkv", 20 * MB, "bb", None),
        file("3", "A.nfo", meta.len() as u64, "meta", Some(&hash)),
    ]);
    let blocked = repair(&engine, &t, RepairAction::Retry, &["1", "2"]).await;
    assert_eq!(
        (blocked.stats.conflicts_create, blocked.stats.conflicts_move),
        (1, 1)
    );
    assert_eq!(read(&dir.path().join("A.strm")), b"foreign");
    assert_eq!(read(&dir.path().join("Renamed.strm")), b"another foreign");
    assert!(dir.path().join("B.strm").exists());
    fs::remove_file(dir.path().join("A.strm")).unwrap();
    fs::remove_file(dir.path().join("Renamed.strm")).unwrap();
    fetcher.put("meta", meta.clone());
    let repaired = repair(&engine, &t, RepairAction::Retry, &["1", "2", "3"]).await;
    assert_eq!(
        (
            repaired.stats.created,
            repaired.stats.moved,
            repaired.stats.fs_errors
        ),
        (2, 1, 0)
    );
    for id in ["1", "2", "3"] {
        assert_eq!(
            row_by_file_id(&engine.pool, t.id(), id)
                .await
                .unwrap()
                .status(),
            FileStatus::Active
        );
    }
    assert_eq!(read(&dir.path().join("A.nfo")), meta);
    assert!(!dir.path().join("B.strm").exists());
}

#[tokio::test]
#[ignore]
async fn repair_refuses_stale_cross_task_frozen_deleted_and_busy_selections() {
    let Some((key, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    driver.root(vec![file("1", "A.mkv", 20 * MB, "aa", None)]);
    run(&engine, &t).await;
    let row = row_by_file_id(&engine.pool, t.id(), "1").await.unwrap();
    let request = selection(RepairAction::Retry, std::slice::from_ref(&row));
    let other_dir = tempfile::tempdir().unwrap();
    let other_account = account(&engine.pool, &key).await;
    let other = task(&other_account, other_dir.path().to_str().unwrap());
    sync_tasks::insert(&engine.pool, &other).await.unwrap();
    assert!(matches!(
        engine.try_reserve_repair(other.id(), request.clone()).await,
        Err(AdapterError::RepairSelection(_))
    ));
    let held = engine
        .try_reserve_repair(t.id(), request.clone())
        .await
        .unwrap();
    assert!(matches!(
        engine.try_reserve_repair(t.id(), request.clone()).await,
        Err(AdapterError::TaskBusy(_))
    ));
    held.run().await.unwrap();
    assert!(matches!(
        engine.try_reserve_repair(t.id(), request).await,
        Err(AdapterError::RepairSelection(_))
    ));
    for status in [FileStatus::DeleteFrozen, FileStatus::Deleted] {
        let row = row_by_file_id(&engine.pool, t.id(), "1").await.unwrap();
        media_files::transition(
            &engine.pool,
            row.id(),
            row.row_version(),
            &media_files::Transition {
                status,
                local_rel_path: row.local_rel_path().map(str::to_owned),
                pending_target_path: None,
            },
        )
        .await
        .unwrap();
        let row = row_by_file_id(&engine.pool, t.id(), "1").await.unwrap();
        assert!(matches!(
            engine
                .try_reserve_repair(t.id(), selection(RepairAction::Retry, &[row]))
                .await,
            Err(AdapterError::RepairSelection(_))
        ));
    }
    assert_eq!(
        read(&dir.path().join("A.strm")),
        strm_url(&t, "aa", "mkv").as_bytes()
    );
}

#[tokio::test]
#[ignore]
async fn repair_resume_rechecks_remote_facts_and_preserves_exact_selection() {
    let Some((_, a, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    driver.root(vec![
        file("1", "A.mkv", 20 * MB, "aa", None),
        file("2", "B.mkv", 20 * MB, "bb", None),
    ]);
    run(&engine, &t).await;
    fs::remove_file(dir.path().join("A.strm")).unwrap();
    driver.behavior("0", Behavior::RateLimited);
    let paused = repair(&engine, &t, RepairAction::Retry, &["1"]).await;
    assert_eq!(paused.status, SyncRunStatus::PausedCooldown);
    // A crash could leave old staging from a prior attempt. It must never
    // expand the explicit selection when this run resumes.
    let saved = sync_runs::get(&engine.pool, paused.run_id)
        .await
        .unwrap()
        .unwrap();
    sync_runs::commit_page(
        &engine.pool,
        paused.run_id,
        &[vane_db::rows::StagedItem {
            file_id: "unselected".into(),
            play_key: Some("unselectedkey".into()),
            file_category: FileCategory::Video,
            remote_rel_path: "Unselected.mkv".into(),
            size_bytes: 20 * MB,
            sha1: None,
            remote_mtime: None,
        }],
        saved.bfs_checkpoint.as_ref().unwrap(),
    )
    .await
    .unwrap();
    let row = row_by_file_id(&engine.pool, t.id(), "2").await.unwrap();
    assert!(matches!(
        engine
            .try_reserve_repair(t.id(), selection(RepairAction::Retry, &[row]))
            .await,
        Err(AdapterError::TaskBusy(_))
    ));
    // The selected object disappears during cooldown; a new sibling must not be ingested.
    driver.root(vec![
        file("2", "B.mkv", 20 * MB, "bb", None),
        file("3", "New.mkv", 20 * MB, "cc", None),
    ]);
    accounts::set_sync_cooldown(&engine.pool, a.id(), None)
        .await
        .unwrap();
    let resumed = engine
        .run_task(
            t.id(),
            RunOptions {
                mode: vane_library::enums::SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    let resumed = resumed.report();
    assert!(resumed.resumed);
    assert_eq!(resumed.run_id, paused.run_id);
    assert_eq!(resumed.stats.repair_skipped, 1);
    assert!(!dir.path().join("A.strm").exists());
    assert!(!dir.path().join("New.strm").exists());
    assert!(!dir.path().join("Unselected.strm").exists());
}

#[tokio::test]
#[ignore]
async fn repair_rejects_cross_root_ancestor_and_symlink_parent() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    driver.root(vec![subdir("1", "Movies")]);
    driver.set(
        "1",
        DirSpec::new(vec![file("10", "A.mkv", 20 * MB, "aa", None)]),
    );
    run(&engine, &t).await;
    fs::remove_dir_all(dir.path().join("Movies")).unwrap();
    driver.set_ancestors(vec![("1", vec![("99", "Elsewhere"), ("1", "Movies")])]);
    let report = repair(&engine, &t, RepairAction::Retry, &["10"]).await;
    assert_eq!(report.stats.repair_skipped, 1);
    assert!(!dir.path().join("Movies").exists());
    driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "Movies")])]);
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("A.strm"), b"outside").unwrap();
    symlink(outside.path(), dir.path().join("Movies")).unwrap();
    let report = repair(&engine, &t, RepairAction::RebuildStrm, &["10"]).await;
    assert_eq!(report.stats.created, 0);
    assert_eq!(read(&outside.path().join("A.strm")), b"outside");
}

#[tokio::test]
#[ignore]
async fn admitted_repair_can_be_stopped_before_any_remote_or_local_work() {
    let Some((_, _, task, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    driver.root(vec![file("1", "A.mkv", 20 * MB, "aa", None)]);
    run(&engine, &task).await;
    fs::remove_file(dir.path().join("A.strm")).unwrap();
    let row = row_by_file_id(&engine.pool, task.id(), "1").await.unwrap();
    let reserved = engine
        .try_reserve_repair(task.id(), selection(RepairAction::RebuildStrm, &[row]))
        .await
        .unwrap();
    let id = reserved.run_id().unwrap();
    assert!(sync_runs::request_cancel(&engine.pool, id).await.unwrap());
    driver.clear_calls();
    let report = reserved.run().await.unwrap();
    assert_eq!(report.report().status, SyncRunStatus::Cancelled);
    assert!(driver.calls().is_empty());
    assert!(!dir.path().join("A.strm").exists());
    let row = sync_runs::get(&engine.pool, id).await.unwrap().unwrap();
    assert!(row.bfs_checkpoint.is_none());
    assert!(
        sync_runs::staged_items(&engine.pool, id)
            .await
            .unwrap()
            .is_empty()
    );
}

async fn scan_root(engine: &Arc<LibraryRuntime>, t: &SyncTask) {
    let out = engine
        .reserve_single_event(
            t.id(),
            vane_library::events::EventRequest {
                directory_id: "0".into(),
                recursive: false,
            },
        )
        .await
        .unwrap()
        .run()
        .await
        .unwrap();
    assert_eq!(out.report().status, SyncRunStatus::Completed);
}

#[tokio::test]
#[ignore]
async fn replacement_reuses_only_unique_paths_in_each_output() {
    let Some((_, account, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    let second = tempfile::tempdir().unwrap();
    let output = task(&account, second.path().to_str().unwrap());
    insert_registered(&engine.pool, &output, Some(t.id().as_uuid())).await;
    let sha = "A".repeat(40);
    driver.root(vec![file("101", "Film.mkv", 700 * MB, "pc1", Some(&sha))]);
    scan_root(&engine, &t).await;
    let old = row_by_file_id(&engine.pool, t.id(), "101").await.unwrap();
    driver.root(vec![file("102", "Film.mkv", 700 * MB, "pc2", Some(&sha))]);
    scan_root(&engine, &t).await;
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "102")
            .await
            .unwrap()
            .id(),
        old.id()
    );
    for path in [dir.path(), second.path()] {
        assert_eq!(fs::read_dir(path).unwrap().count(), 1);
        assert!(
            fs::read_to_string(path.join("Film.strm"))
                .unwrap()
                .contains("pc2")
        );
    }
    driver.root(vec![
        file("102", "Film.mkv", 700 * MB, "pc2", Some(&sha)),
        file("103", "Film.mkv", 800 * MB, "pc3", Some(&"B".repeat(40))),
    ]);
    scan_root(&engine, &t).await;
    scan_root(&engine, &t).await;
    for path in [dir.path(), second.path()] {
        assert_eq!(fs::read_dir(path).unwrap().count(), 2);
        assert!(
            fs::read_to_string(path.join("Film.strm"))
                .unwrap()
                .contains("pc2")
        );
    }
}

#[tokio::test]
#[ignore]
async fn replacement_unknown_requires_current_delete_hint_and_exact_parent() {
    let Some((_, account, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    let sha = "A".repeat(40);
    driver.root(vec![
        file("101", "Film.mkv", 700 * MB, "pc1", Some(&sha)),
        file("201", "Other.mkv", 700 * MB, "other1", Some(&sha)),
    ]);
    scan_root(&engine, &t).await;
    *driver.presence.lock().unwrap() = Presence::Unknown;
    sqlx::query("UPDATE media_files SET last_seen_at=now()-interval '1 hour' WHERE task_id=$1")
        .bind(t.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    let hint = serde_json::json!({"id":"100","kind":22,"is_dir":false,"parent_id":"0","file_id":"101","name":"Film.mkv","updated":(OffsetDateTime::now_utc().unix_timestamp()-5).to_string(),"sha1":sha,"size":(700*MB).to_string()});
    sqlx::query("INSERT INTO task_event_jobs(task_id,file_id,hint) VALUES($1,'101',$2)")
        .bind(t.id().as_uuid())
        .bind(&hint)
        .execute(&engine.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO account_event_sources(account_id,cookie_enc,snapshot,last_success_at) VALUES($1,$2,$3,now())").bind(account.id().as_uuid()).bind(vec![1u8;64]).bind(serde_json::json!([hint])).execute(&engine.pool).await.unwrap();
    driver.root(vec![
        file("102", "Film.mkv", 800 * MB, "pc2", Some(&"B".repeat(40))),
        file("202", "Other.mkv", 700 * MB, "other2", Some(&sha)),
    ]);
    scan_root(&engine, &t).await;
    assert!(
        fs::read_to_string(dir.path().join("Film.strm"))
            .unwrap()
            .contains("pc2")
    );
    assert!(
        fs::read_to_string(dir.path().join("Other.strm"))
            .unwrap()
            .contains("other1")
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    sqlx::query("UPDATE account_event_sources SET partial_snapshot=snapshot WHERE account_id=$1")
        .bind(account.id().as_uuid())
        .execute(&engine.pool)
        .await
        .unwrap();
    assert!(
        vane_db::repos::events::current_file_deletion(
            &engine.pool,
            t.id(),
            "101",
            OffsetDateTime::UNIX_EPOCH
        )
        .await
        .unwrap()
        .is_none()
    );
}

#[tokio::test]
#[ignore]
async fn cleanup_checks_parent_presence_and_local_ownership_then_retires_one() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    driver.root(vec![
        file("101", "Film.mkv", 700 * MB, "pc1", None),
        file("102", "Film.mkv", 800 * MB, "pc2", None),
    ]);
    scan_root(&engine, &t).await;
    let old = row_by_file_id(&engine.pool, t.id(), "101").await.unwrap();
    let path = dir.path().join(old.local_rel_path().unwrap());
    let bytes = fs::read(&path).unwrap();
    let siblings = media_files::same_path_videos(&engine.pool, old.id())
        .await
        .unwrap();
    assert_eq!(siblings.len(), 1);
    assert_eq!(siblings[0].file_id().as_str(), "102");
    let clean = || repair(&engine, &t, RepairAction::CleanStrm, &["101"]);
    assert_eq!(clean().await.stats.repair_skipped, 1);
    driver.root(vec![file("102", "Film.mkv", 800 * MB, "pc2", None)]);
    *driver.presence.lock().unwrap() = Presence::Present(vec!["101"]);
    assert_eq!(clean().await.stats.repair_skipped, 1);
    *driver.presence.lock().unwrap() = Presence::Unknown;
    fs::write(&path, b"external").unwrap();
    assert_eq!(clean().await.stats.repair_skipped, 1);
    assert_eq!(fs::read(&path).unwrap(), b"external");
    fs::write(&path, bytes).unwrap();
    assert_eq!(clean().await.stats.deleted, 1);
    assert!(!path.exists());
    assert_eq!(
        row_by_file_id(&engine.pool, t.id(), "101")
            .await
            .unwrap()
            .status(),
        FileStatus::Deleted
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[tokio::test]
#[ignore]
async fn replacement_preserves_foreign_bytes_and_ambiguous_old_paths() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let engine = Arc::new(engine);
    let sha = "A".repeat(40);
    driver.root(vec![
        file("101", "Film.mkv", 700 * MB, "pc1", Some(&sha)),
        file("201", "Pair.mkv", 700 * MB, "pa1", Some(&sha)),
        file("202", "Pair.mkv", 700 * MB, "pa2", Some(&sha)),
    ]);
    scan_root(&engine, &t).await;
    let path = dir.path().join("Film.strm");
    fs::write(&path, b"external").unwrap();
    driver.root(vec![
        file("102", "Film.mkv", 700 * MB, "pc2", Some(&sha)),
        file("203", "Pair.mkv", 700 * MB, "pa3", Some(&sha)),
    ]);
    scan_root(&engine, &t).await;
    assert_eq!(fs::read(path).unwrap(), b"external");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 5);
    for id in ["101", "102", "201", "202", "203"] {
        assert!(row_by_file_id(&engine.pool, t.id(), id).await.is_some());
    }
}
