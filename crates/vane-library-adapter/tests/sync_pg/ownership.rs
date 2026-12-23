use super::*;

const FOREIGN: &[u8] = b"external media manager content";

// Exercise both in-place edits and inode replacement. A symlink must itself
// survive, and its target must never be read as proof or modified.
fn replace(path: &std::path::Path, kind: &str) {
    match kind {
        "edit" => fs::write(path, FOREIGN).unwrap(),
        "replace" => {
            let other = path.with_extension("replacement");
            fs::write(&other, FOREIGN).unwrap();
            fs::rename(other, path).unwrap();
        }
        "symlink" => {
            fs::remove_file(path).unwrap();
            let other = path.with_extension("external");
            fs::write(&other, FOREIGN).unwrap();
            symlink(other, path).unwrap();
        }
        "missing" => fs::remove_file(path).unwrap(),
        "original" => {}
        _ => panic!("unknown fixture"),
    }
}

fn assert_preserved(path: &std::path::Path, kind: &str) {
    assert_eq!(read(path), FOREIGN, "{kind}");
    assert_eq!(path.is_symlink(), kind == "symlink");
}

async fn assert_delete_conflict(engine: &LibraryRuntime, task: &SyncTask) {
    let result = engine
        .run_scoped_full(task.id(), "", RunOptions::default())
        .await;
    assert!(
        matches!(
            result,
            Err(vane_library_adapter::AdapterError::LocalOwnershipConflict(
                _
            ))
        ),
        "{result:?}"
    );
    let runs = sync_runs::list_for_task(&engine.pool, task.id(), 1)
        .await
        .unwrap();
    assert_eq!(runs[0].status, SyncRunStatus::AbortedError.as_str());
    assert_eq!(runs[0].stats["deleted"], 0);
}

#[tokio::test]
#[ignore]
async fn current_ownership_guards_updates_and_moves() {
    let Some(pool) = pool().await else { return };
    for moving in [false, true] {
        for kind in ["edit", "replace", "symlink", "missing", "original"] {
            let (_, _, t, driver, _, engine, dir) = setup_in_pool(pool.clone()).await;
            driver.root(vec![file("501", "A.mkv", 100 * MB, "pca", None)]);
            run(&engine, &t).await;
            let path = dir.path().join("A.strm");
            replace(&path, kind);
            driver.root(vec![file(
                "501",
                if moving { "B.mkv" } else { "A.mkv" },
                100 * MB,
                "pcb",
                None,
            )]);
            let report = run(&engine, &t).await;
            let row = row_by_file_id(&engine.pool, t.id(), "501").await.unwrap();
            if matches!(kind, "missing" | "original") {
                assert_eq!(report.stats.updated, 1, "{report:?}");
                assert_eq!(
                    read(&dir.path().join(if moving { "B.strm" } else { "A.strm" })),
                    strm_url(&t, "pcb", "mkv").as_bytes()
                );
            } else {
                assert_preserved(&path, kind);
                assert_eq!(
                    (
                        report.stats.updated,
                        report.stats.rewritten,
                        report.stats.moved
                    ),
                    (0, 0, 0),
                    "{report:?}"
                );
                assert!(report.stats.fs_errors > 0);
                assert_eq!(row.play_key().unwrap().as_str(), "pca");
                assert_eq!(row.remote_rel_path(), "A.mkv");
                assert_eq!(row.local_rel_path(), Some("A.strm"));
                if moving {
                    assert_eq!(row.status(), FileStatus::ConflictMove);
                    assert!(!dir.path().join("B.strm").exists());
                }
                // Restoring the registered bytes permits a later retry.
                fs::remove_file(&path).unwrap();
                fs::write(&path, strm_url(&t, "pca", "mkv").as_bytes()).unwrap();
                let retry = run(&engine, &t).await;
                assert_eq!(retry.stats.updated, 1, "{retry:?}");
            }
        }
    }
}

#[tokio::test]
#[ignore]
async fn current_ownership_guards_automatic_and_approved_deletes() {
    let Some(pool) = pool().await else { return };
    for approval in [false, true] {
        for kind in ["edit", "replace", "symlink", "missing", "original"] {
            let (_, _, t, driver, _, engine, dir) = setup_in_pool(pool.clone()).await;
            if approval {
                let strict = with_budget(
                    &t,
                    BudgetThresholds::new(0, 0, 0).unwrap(),
                    DeleteBudget::DEFAULT.meta,
                );
                sync_tasks::update(&engine.pool, &strict).await.unwrap();
            }
            driver.root(vec![file("501", "A.mkv", 100 * MB, "pca", None)]);
            run(&engine, &t).await;
            let path = dir.path().join("A.strm");
            driver.root(vec![]);
            run(&engine, &t).await;
            elapse_cleanup_grace(&engine, &t).await;
            if approval {
                assert_eq!(run(&engine, &t).await.status, SyncRunStatus::DeleteFrozen);
            }
            // Replace after both remote absence and (for approval) freeze.
            replace(&path, kind);
            let conflict = !matches!(kind, "original" | "missing");
            if approval {
                let result = engine.approve_pending(t.id(), ApprovalSelection::All).await;
                if conflict {
                    assert!(
                        matches!(
                            result,
                            Err(vane_library_adapter::AdapterError::LocalOwnershipConflict(
                                _
                            ))
                        ),
                        "{result:?}"
                    );
                    assert_eq!(
                        pending_deletes::list_pending(&engine.pool, t.id())
                            .await
                            .unwrap()
                            .len(),
                        1
                    );
                } else {
                    assert_eq!(result.unwrap().resolved.len(), 1);
                }
            } else {
                if conflict {
                    assert_delete_conflict(&engine, &t).await;
                } else {
                    assert_eq!(run(&engine, &t).await.stats.deleted, 1);
                }
            }
            let row = row_by_file_id(&engine.pool, t.id(), "501").await.unwrap();
            if conflict {
                assert_preserved(&path, kind);
                assert_ne!(row.status(), FileStatus::Deleted);
            } else {
                assert!(!path.exists());
                assert_eq!(row.status(), FileStatus::Deleted);
            }
        }
    }
}

#[tokio::test]
#[ignore]
async fn current_ownership_metadata_uses_previous_hash_and_refuses_unknown_hash() {
    let Some(pool) = pool().await else { return };
    for has_hash in [false, true] {
        for operation in ["update", "move", "delete", "approve"] {
            let (_, _, t, driver, fetcher, engine, dir) = setup_in_pool(pool.clone()).await;
            let bytes = b"original nfo";
            let entry = |name: &str, content: &[u8]| {
                file(
                    "501",
                    name,
                    content.len() as u64,
                    "pca",
                    has_hash.then(|| sha1_hex(content)).as_deref(),
                )
            };
            fetcher.put("pca", bytes.to_vec());
            driver.root(vec![entry("A.nfo", bytes)]);
            run(&engine, &t).await;
            let path = dir.path().join("A.nfo");
            // With no remote SHA1 even the original bytes are not proof.
            if has_hash {
                replace(&path, "replace");
            }
            if operation == "approve" {
                let strict = with_budget(
                    &t,
                    DeleteBudget::DEFAULT.video,
                    BudgetThresholds::new(0, 0, 0).unwrap(),
                );
                sync_tasks::update(&engine.pool, &strict).await.unwrap();
            }
            match operation {
                "update" => {
                    let fresh = b"fresh new nfo";
                    driver.root(vec![entry("A.nfo", fresh)]);
                    fetcher.objects.lock().unwrap().clear();
                    fetcher.put("pca", fresh.to_vec());
                    let report = run(&engine, &t).await;
                    assert_eq!((report.stats.updated, report.stats.rewritten), (0, 0));
                    assert!(report.stats.fs_errors > 0);
                }
                "move" => {
                    driver.root(vec![entry("B.nfo", bytes)]);
                    let report = run(&engine, &t).await;
                    assert_eq!((report.stats.moved, report.stats.updated), (0, 0));
                    assert_eq!(report.stats.conflicts_move, 1);
                }
                _ => {
                    driver.root(vec![]);
                    run(&engine, &t).await;
                    elapse_cleanup_grace(&engine, &t).await;
                    if operation == "approve" {
                        assert_eq!(run(&engine, &t).await.stats.deleted, 0);
                        assert!(matches!(
                            engine.approve_pending(t.id(), ApprovalSelection::All).await,
                            Err(vane_library_adapter::AdapterError::LocalOwnershipConflict(
                                _
                            ))
                        ));
                        assert_eq!(
                            pending_deletes::list_pending(&engine.pool, t.id())
                                .await
                                .unwrap()
                                .len(),
                            1
                        );
                    } else {
                        assert_delete_conflict(&engine, &t).await;
                    }
                }
            }
            assert_eq!(read(&path), if has_hash { FOREIGN } else { bytes });
            let row = row_by_file_id(&engine.pool, t.id(), "501").await.unwrap();
            assert_eq!(row.remote_rel_path(), "A.nfo");
            assert_eq!(row.size_bytes(), bytes.len() as u64);
            assert_ne!(row.status(), FileStatus::Deleted);
        }
    }
}

#[tokio::test]
#[ignore]
async fn current_ownership_checks_orphan_move_source_before_recovery() {
    let Some(pool) = pool().await else { return };
    for kind in ["replace", "symlink"] {
        let (_, _, t, driver, _, engine, dir) = setup_in_pool(pool.clone()).await;
        driver.root(vec![file("501", "A.mkv", 100 * MB, "pca", None)]);
        run(&engine, &t).await;
        let row = row_by_file_id(&engine.pool, t.id(), "501").await.unwrap();
        transition_row(
            &engine.pool,
            row,
            FileStatus::Moving,
            Some("A.strm"),
            Some("B.strm"),
        )
        .await;
        let path = dir.path().join("A.strm");
        replace(&path, kind);
        driver.root(vec![]);
        let report = run(&engine, &t).await;
        assert_eq!(
            (report.stats.intents_converged, report.stats.deleted),
            (0, 0)
        );
        assert!(report.stats.fs_errors > 0);
        assert_preserved(&path, kind);
        let row = row_by_file_id(&engine.pool, t.id(), "501").await.unwrap();
        assert_eq!(row.status(), FileStatus::ConflictMove);
        assert_eq!(row.local_rel_path(), Some("A.strm"));
    }
}

#[tokio::test]
#[ignore]
async fn unknown_or_replaced_root_cannot_receive_files_or_refreshes() {
    use vane_library_adapter::{AdapterError, BlockingFs, fsops::OutputProbe};
    for scenario in ["unknown", "before", "after"] {
        let Some((_, _, task, driver, _, mut engine, root)) = setup().await else {
            return;
        };
        driver.root(vec![file("101", "Movie.mkv", 700 * MB, "movie", None)]);
        let path = root.path().to_owned();
        let holding = tempfile::tempdir().unwrap();
        let original = holding.path().join("retained");
        let swap = move |name: &str| {
            fs::rename(name, &original).unwrap();
            fs::create_dir(name).unwrap();
        };
        match scenario {
            "unknown" => {
                sqlx::query(
                    "UPDATE sync_tasks SET local_root_dev=NULL, local_root_ino=NULL WHERE id=$1",
                )
                .bind(task.id().as_uuid())
                .execute(&engine.pool)
                .await
                .unwrap();
            }
            "before" => swap(task.local_root().as_str()),
            _ => engine.blocking_fs = BlockingFs::new(1).on_root_open(swap),
        }
        assert!(
            matches!(
                engine
                    .run_scoped_full(task.id(), "", RunOptions::default())
                    .await,
                Err(AdapterError::LocalOwnershipConflict(_))
            ),
            "{scenario}"
        );
        assert_ne!(
            engine
                .probe_output(task.id(), task.local_root().as_str())
                .await
                .unwrap(),
            OutputProbe::Passed
        );
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        if scenario != "unknown" {
            assert_eq!(
                fs::read_dir(holding.path().join("retained"))
                    .unwrap()
                    .count(),
                0
            );
        }
        let facts:(i64,i64,i64) = sqlx::query_as("SELECT (SELECT count(*) FROM media_files WHERE task_id=$1),(SELECT count(*) FROM media_refresh_intents WHERE task_id=$1),(SELECT count(*) FROM sync_runs WHERE task_id=$1 AND status='COMPLETED')")
            .bind(task.id().as_uuid()).fetch_one(&engine.pool).await.unwrap();
        assert_eq!(facts, (0, 0, 0));
    }
}

#[tokio::test]
#[ignore]
async fn replaced_output_is_isolated_from_healthy_siblings() {
    let Some((_, account, source, driver, _, engine, root)) = setup().await else {
        return;
    };
    driver.root(vec![file("101", "Movie.mkv", 700 * MB, "movie", None)]);
    let work = tempfile::tempdir().unwrap();
    let bad = work.path().join("bad");
    let good = work.path().join("good");
    for path in [&bad, &good] {
        fs::create_dir(path).unwrap();
    }
    let target = task(&account, bad.to_str().unwrap());
    let sibling = task(&account, good.to_str().unwrap());
    for output in [&target, &sibling] {
        insert_registered(&engine.pool, output, Some(source.id().as_uuid())).await;
    }
    let retained = work.path().join("retained");
    fs::rename(&bad, &retained).unwrap();
    fs::create_dir(&bad).unwrap();
    assert_eq!(run(&engine, &source).await.status, SyncRunStatus::Completed);
    assert!(root.path().join("Movie.strm").is_file());
    assert!(good.join("Movie.strm").is_file());
    assert_eq!(fs::read_dir(&bad).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&retained).unwrap().count(), 0);
    let status:(String,i64,i64) = sqlx::query_as("SELECT status,(SELECT count(*) FROM media_files WHERE task_id=$1),(SELECT count(*) FROM media_refresh_intents WHERE task_id=$1) FROM sync_runs WHERE task_id=$1")
        .bind(target.id().as_uuid()).fetch_one(&engine.pool).await.unwrap();
    assert_eq!(status, ("ABORTED_ERROR".into(), 0, 0));
}
