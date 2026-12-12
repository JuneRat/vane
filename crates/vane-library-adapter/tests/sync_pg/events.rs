use super::*;
use vane_core::crypto::RowAad;
use vane_db::repos::{cloud_dirs, events};
use vane_library::enums::{EventIssue, SyncRunMode};

#[tokio::test]
#[ignore]
async fn manual_full_scope_is_literal_and_preserves_siblings_and_watermark() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "A_%"), subdir("2", "AB")]);
    driver.set(
        "1",
        DirSpec::new(vec![file("101", "A.mkv", 700 * MB, "a", None)]),
    );
    driver.set(
        "2",
        DirSpec::new(vec![file("201", "B.mkv", 700 * MB, "b", None)]),
    );
    run(&engine, &t).await;
    driver.set("1", DirSpec::default());
    driver.set("2", DirSpec::default());
    driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "A_%")])]);
    for index in 0..2 {
        engine
            .run_scoped_full(t.id(), "A_%", RunOptions::default())
            .await
            .unwrap();
        if index == 0 {
            assert!(dir.path().join("A_%/A.strm").exists());
            elapse_cleanup_grace(&engine, &t).await;
        }
    }
    assert!(!dir.path().join("A_%/A.strm").exists());
    assert!(dir.path().join("AB/B.strm").exists());
    let sibling = media_files::get_by_file_id(&engine.pool, t.id(), "201")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sibling.status(), FileStatus::Active);

    assert!(
        cloud_dirs::by_dir_id(&engine.pool, t.id(), "2")
            .await
            .unwrap()
            .is_some()
    );
    let last = sync_runs::list_for_task(&engine.pool, t.id(), 1)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(last.scope_path.as_deref(), Some("A_%"));
    assert_eq!(
        last.baseline_video_count, 1,
        "budget excludes sibling files"
    );
    assert!(
        sync_tasks::get_row(&engine.pool, t.id())
            .await
            .unwrap()
            .unwrap()
            .incremental_watermark
            .is_none()
    );
    assert!(
        engine
            .run_task(t.id(), RunOptions::default())
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore]
async fn full_cooldown_requires_manual_same_directory_and_never_auto_resumes() {
    let Some((_, _, t, driver, _, engine, _dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies")]);
    driver.set("1", DirSpec::default());
    run(&engine, &t).await;
    driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "Movies")])]);
    driver.behavior("1", Behavior::RateLimited);
    let out = engine
        .run_scoped_full(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(out.report().status, SyncRunStatus::PausedCooldown);
    let engine = Arc::new(engine);
    assert!(matches!(
        engine
            .try_reserve(
                t.id(),
                RunOptions {
                    mode: SyncRunMode::Incremental,
                    ..RunOptions::default()
                },
                None
            )
            .await,
        Err(vane_library_adapter::AdapterError::TaskBusy(_))
    ));
    assert!(matches!(
        engine
            .try_reserve(t.id(), RunOptions::default(), Some(""))
            .await,
        Err(vane_library_adapter::AdapterError::TaskBusy(_))
    ));
    let saved = sync_runs::get(&engine.pool, out.report().run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.bfs_checkpoint.unwrap()["target"], "Movies");
    driver.behavior("1", Behavior::Ok);
    accounts::set_sync_cooldown(&engine.pool, t.account_id(), None)
        .await
        .unwrap();
    let resumed = engine
        .run_scoped_full(t.id(), "Movies", RunOptions::default())
        .await
        .unwrap();
    assert_eq!(resumed.report().run_id, out.report().run_id);
    assert_eq!(resumed.report().status, SyncRunStatus::Completed);
}

#[tokio::test]
#[ignore]
async fn root_event_is_shallow_and_directory_move_updates_only_its_subtree() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![
        file("100", "Root.mkv", 700 * MB, "root", None),
        subdir("1", "Old"),
    ]);
    driver.set(
        "1",
        DirSpec::new(vec![file("101", "Video.mkv", 700 * MB, "video", None)]),
    );
    run(&engine, &t).await;
    let engine = Arc::new(engine);
    driver.root(vec![
        file("100", "NewRoot.mkv", 700 * MB, "root", None),
        subdir("1", "New"),
    ]);
    driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "New")])]);
    driver.clear_calls();
    let request = vane_library::events::EventRequest {
        directory_id: "0".into(),
        recursive: true,
    };
    let out = engine
        .reserve_single_event(t.id(), request)
        .await
        .unwrap()
        .run()
        .await
        .unwrap();
    assert_eq!(out.report().stats.truncated_dirs, 1);
    assert_eq!(driver.calls(), vec![("0", 0)]);
    assert!(dir.path().join("Old/Video.strm").exists());
    let request = vane_library::events::EventRequest {
        directory_id: "1".into(),
        recursive: true,
    };
    engine
        .reserve_single_event(t.id(), request)
        .await
        .unwrap()
        .run()
        .await
        .unwrap();
    assert!(dir.path().join("New/Video.strm").exists());
    assert!(!dir.path().join("Old/Video.strm").exists());
    driver.set("1", DirSpec::default());
    for _ in 0..3 {
        engine
            .reserve_single_event(
                t.id(),
                vane_library::events::EventRequest {
                    directory_id: "1".into(),
                    recursive: true,
                },
            )
            .await
            .unwrap()
            .run()
            .await
            .unwrap();
    }
    assert!(
        dir.path().join("New/Video.strm").exists(),
        "events never authorize deletion"
    );
}

#[tokio::test]
#[ignore]
async fn event_snapshot_and_work_are_atomic_and_generation_fenced() {
    let Some((key, a, t, _, _, engine, _dir)) = setup().await else {
        return;
    };
    accounts::set_status(
        &engine.pool,
        a.id(),
        vane_cloud::enums::AccountStatus::Disabled,
    )
    .await
    .unwrap();
    let enc = key
        .seal(b"private-cookie", &RowAad::EventCookie(a.id()))
        .unwrap();
    assert!(key.open(&enc, &RowAad::Account(a.id())).is_err());
    events::save_cookie(&engine.pool, a.id(), &enc)
        .await
        .unwrap();
    let snapshot = serde_json::json!([{"id":"9223372036854775800"}]);
    let hint = serde_json::json!({"file_id":"9007199254740993","name":"Video.mkv"});
    let hints = vec![("9007199254740993".into(), hint)];
    assert!(
        !events::commit_snapshot(&engine.pool, a.id(), 0, &snapshot, &hints)
            .await
            .unwrap()
    );
    assert!(events::jobs(&engine.pool, t.id()).await.unwrap().is_empty());
    assert!(
        events::commit_snapshot(&engine.pool, a.id(), 1, &snapshot, &hints)
            .await
            .unwrap()
    );
    let job = events::jobs(&engine.pool, t.id()).await.unwrap().remove(0);
    events::commit_snapshot(&engine.pool, a.id(), 1, &snapshot, &hints)
        .await
        .unwrap();
    events::settle(&engine.pool, &job, None, false, None)
        .await
        .unwrap();
    let newer = events::jobs(&engine.pool, t.id()).await.unwrap().remove(0);
    assert!(newer.pending);
    assert_eq!(newer.generation, job.generation + 1);
    events::poll_failed(&engine.pool, a.id(), 1, EventIssue::Coverage)
        .await
        .unwrap();
    let source = events::source(&engine.pool, a.id()).await.unwrap().unwrap();
    assert_eq!(source.snapshot, snapshot);
    assert!(source.last_success_at.is_some());
    let saved_success = source.last_success_at;
    let partial = serde_json::json!([{"id":"new-prefix"}]);
    events::commit_partial(&engine.pool, a.id(), 1, &partial, &hints)
        .await
        .unwrap();
    let incomplete = events::source(&engine.pool, a.id()).await.unwrap().unwrap();
    assert_eq!(incomplete.snapshot, snapshot);
    assert_eq!(incomplete.partial_snapshot, partial);
    assert_eq!(incomplete.last_success_at, saved_success);
    assert_eq!(
        incomplete.issue_code.as_deref(),
        Some(EventIssue::Coverage.as_str())
    );
    // Simulate 25 hours since the last complete observation, including the
    // independent clock that an explicit gap acknowledgment can advance.
    sqlx::query("UPDATE account_event_sources SET last_success_at=NOW()-INTERVAL '25 hours',coverage_checked_at=NOW()-INTERVAL '25 hours' WHERE account_id=$1").bind(a.id().as_uuid()).execute(&engine.pool).await.unwrap();
    events::commit_snapshot(&engine.pool, a.id(), 1, &snapshot, &[])
        .await
        .unwrap();
    assert!(
        events::source(&engine.pool, a.id())
            .await
            .unwrap()
            .unwrap()
            .coverage_gap
    );

    events::set_enabled(&engine.pool, a.id(), false)
        .await
        .unwrap();
    assert!(
        !events::commit_snapshot(&engine.pool, a.id(), 1, &serde_json::json!([]), &[])
            .await
            .unwrap()
    );
}

#[tokio::test]
#[ignore]
async fn event_directory_pages_are_bounded_without_missing_or_delete_effects() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![file("900", "Old.mkv", 700 * MB, "old", None)]);
    run(&engine, &t).await;
    let ids = [
        "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
        "17", "18", "19", "20", "21",
    ];
    driver.set(
        "0",
        DirSpec::paged(
            ids.into_iter()
                .map(|id| file(id, &format!("Video{id}.mkv"), 700 * MB, id, None))
                .collect(),
            1,
        ),
    );
    driver.clear_calls();
    let engine = Arc::new(engine);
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
    assert_eq!(out.report().stats.truncated_dirs, 1);
    assert_eq!(driver.calls().len(), 20);
    assert!(dir.path().join("Video20.strm").exists());
    assert!(!dir.path().join("Video21.strm").exists());
    assert!(dir.path().join("Old.strm").exists());
    let old = media_files::get_by_file_id(&engine.pool, t.id(), "900")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.status(), FileStatus::Active);

    assert_eq!(out.report().stats.deleted, 0);
}

fn batch(targets: &[(&str, bool)]) -> vane_library::events::EventBatch {
    vane_library::events::EventBatch {
        requests: targets
            .iter()
            .map(|(id, recursive)| vane_library::events::EventRequest {
                directory_id: (*id).into(),
                recursive: *recursive,
            })
            .collect(),
    }
}

#[tokio::test]
#[ignore]
async fn event_batch_merges_same_directory_and_counts_actual_retry_attempts() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "Movies")])]);
    driver.set(
        "1",
        DirSpec::new(vec![file("101", "A.mkv", 700 * MB, "a", None)]).with(Behavior::Flaky(1)),
    );
    let engine = Arc::new(engine);
    let out = engine
        .reserve_event_selection(t.id(), batch(&[("1", false); 64]))
        .await
        .unwrap()
        .run()
        .await
        .unwrap();
    assert_eq!(out.report().status, SyncRunStatus::Completed);
    assert_eq!(driver.calls(), vec![("1", 0), ("1", 0)]);
    assert_eq!(driver.ancestor_calls(), vec!["1"]);
    let stats = &out.report().stats;
    assert_eq!(
        (
            stats.event_hints,
            stats.event_merged,
            stats.directory_requests
        ),
        (64, 63, 2)
    );
    assert!(dir.path().join("Movies/A.strm").exists());
    assert_eq!(stats.deleted, 0);
    assert!(
        engine
            .reserve_event_selection(t.id(), batch(&[("1", false); 65]))
            .await
            .is_err()
    );
    assert!(
        engine
            .reserve_event_selection(t.id(), batch(&[]))
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore]
async fn event_batch_uses_live_ancestors_for_coverage_and_keeps_root_shallow() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![subdir("1", "Movies"), subdir("9", "Unselected")]);
    driver.set("1", DirSpec::new(vec![subdir("2", "Series")]));
    driver.set(
        "2",
        DirSpec::new(vec![file("101", "A.mkv", 700 * MB, "a", None)]),
    );
    driver.set(
        "9",
        DirSpec::new(vec![file("901", "Hidden.mkv", 700 * MB, "hidden", None)]),
    );
    driver.set_ancestors(vec![
        ("1", vec![("0", ""), ("1", "Movies")]),
        ("2", vec![("0", ""), ("1", "Movies"), ("2", "Series")]),
        ("3", vec![("99", "Other root"), ("3", "Outside")]),
    ]);
    let engine = Arc::new(engine);
    let out = engine
        .reserve_event_selection(
            t.id(),
            batch(&[
                ("0", false),
                ("1", false),
                ("1", true),
                ("2", true),
                ("3", true),
            ]),
        )
        .await
        .unwrap()
        .run()
        .await
        .unwrap();
    assert_eq!(out.report().status, SyncRunStatus::Completed);
    assert_eq!(driver.calls(), vec![("0", 0), ("1", 0), ("2", 0)]);
    assert_eq!(driver.ancestor_calls(), vec!["1", "2", "3"]);
    assert!(dir.path().join("Movies/Series/A.strm").exists());
    assert!(!dir.path().join("Unselected/Hidden.strm").exists());
    let stats = &out.report().stats;
    assert_eq!(
        (
            stats.event_hints,
            stats.event_merged,
            stats.directory_requests
        ),
        (5, 2, 3)
    );
    assert_eq!(stats.event_outside_directories, vec!["3"]);
    assert_eq!(stats.truncated_dirs, 0);
}

#[tokio::test]
#[ignore]
async fn event_batch_page_limit_is_shared_between_seed_directories() {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    let ids = [
        "101", "102", "103", "104", "105", "106", "107", "108", "109", "110", "111", "112", "113",
        "114", "115", "116", "117", "118", "119", "120", "121",
    ];
    for (id, files) in [("1", &ids[..10]), ("2", &ids[10..])] {
        driver.set(
            id,
            DirSpec::paged(
                files
                    .iter()
                    .map(|f| file(f, &format!("{f}.mkv"), 700 * MB, f, None))
                    .collect(),
                1,
            ),
        );
    }
    driver.set_ancestors(vec![
        ("1", vec![("0", ""), ("1", "A")]),
        ("2", vec![("0", ""), ("2", "B")]),
    ]);
    let engine = Arc::new(engine);
    let out = engine
        .reserve_event_selection(t.id(), batch(&[("1", false), ("1", false), ("2", false)]))
        .await
        .unwrap()
        .run()
        .await
        .unwrap();
    let stats = &out.report().stats;
    assert_eq!(
        (
            stats.directory_requests,
            stats.truncated_dirs,
            stats.event_merged
        ),
        (20, 1, 0)
    );
    assert_eq!(driver.calls().len(), 20);
    assert!(dir.path().join("B/120.strm").exists());
    assert!(!dir.path().join("B/121.strm").exists());
    assert_eq!(stats.deleted, 0);
}

#[tokio::test]
#[ignore]
async fn event_batch_resume_reloads_paths_and_rejects_singleton_checkpoints() {
    for invalid in [false, true] {
        let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
            return;
        };
        driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "Before")])]);
        driver.set(
            "1",
            DirSpec::paged(
                vec![
                    file("101", "Stale.mkv", 700 * MB, "a", None),
                    file("102", "Second.mkv", 700 * MB, "b", None),
                ],
                1,
            )
            .with(Behavior::RateLimitedFrom(1)),
        );
        let engine = Arc::new(engine);
        let out = engine
            .reserve_event_fixture(t.id(), batch(&[("1", false), ("1", false)]))
            .await
            .unwrap()
            .run()
            .await
            .unwrap();
        assert_eq!(out.report().status, SyncRunStatus::PausedCooldown);
        let run_id = out.report().run_id;
        if invalid {
            sqlx::query("UPDATE sync_runs SET bfs_checkpoint=$2 WHERE id=$1")
                .bind(run_id.as_uuid())
                .bind(serde_json::json!({"directory_id":"1","recursive":false}))
                .execute(&engine.pool)
                .await
                .unwrap();
        }
        driver.set_ancestors(vec![("1", vec![("0", ""), ("1", "After")])]);
        driver.set(
            "1",
            DirSpec::new(vec![file("103", "Current.mkv", 700 * MB, "c", None)]),
        );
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
        assert_eq!(out.report().run_id, run_id);
        if invalid {
            assert_eq!(out.report().status, SyncRunStatus::AbortedError);
            assert!(driver.calls().is_empty());
            assert!(!dir.path().join("After/Current.strm").exists());
            assert!(
                media_files::get_by_file_id(&engine.pool, t.id(), "101")
                    .await
                    .unwrap()
                    .is_none()
            );
            continue;
        }
        assert_eq!(out.report().status, SyncRunStatus::Completed);
        assert_eq!(out.report().stats.event_hints, 2);
        assert_eq!(out.report().stats.event_merged, 1);
        assert_eq!(out.report().stats.directory_requests, 3);
        assert!(dir.path().join("After/Current.strm").exists());
        assert!(
            media_files::get_by_file_id(&engine.pool, t.id(), "101")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(out.report().stats.deleted, 0);
        assert!(driver.flat_calls().is_empty());
    }
}

#[tokio::test]
#[ignore]
async fn event_debounce_shares_directory_deadline_and_continuous_arrivals_have_a_cap() {
    let Some((key, a, t, _, _, engine, _dir)) = setup().await else {
        return;
    };
    let pool = &engine.pool;
    let enc = key
        .seal(b"test-only", &RowAad::EventCookie(a.id()))
        .unwrap();
    events::save_cookie(pool, a.id(), &enc).await.unwrap();
    let hints: Vec<_> = ["101", "102"]
        .iter()
        .map(|id| {
            (
                id.to_string(),
                serde_json::json!({"file_id":id,"parent_id":"1","is_dir":false}),
            )
        })
        .collect();
    events::commit_snapshot(pool, a.id(), 1, &serde_json::json!([]), &hints)
        .await
        .unwrap();
    assert!(events::due_jobs(pool, a.id()).await.unwrap().is_empty());
    sqlx::query(
        "UPDATE task_event_jobs SET observed_at=NOW()-INTERVAL '16 seconds' WHERE task_id=$1",
    )
    .bind(t.id().as_uuid())
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(events::due_jobs(pool, a.id()).await.unwrap().len(), 2);
    let before = events::jobs(pool, t.id()).await.unwrap();
    events::commit_snapshot(pool, a.id(), 1, &serde_json::json!([]), &hints[..1])
        .await
        .unwrap();
    assert!(
        events::due_jobs(pool, a.id()).await.unwrap().is_empty(),
        "a fresh sibling extends the directory quiet window"
    );
    let after = events::jobs(pool, t.id()).await.unwrap();
    assert_eq!(
        after
            .iter()
            .find(|j| j.file_id == "101")
            .unwrap()
            .pending_since,
        before
            .iter()
            .find(|j| j.file_id == "101")
            .unwrap()
            .pending_since
    );
    sqlx::query("UPDATE task_event_jobs SET pending_since=NOW()-INTERVAL '121 seconds' WHERE task_id=$1 AND file_id='102'").bind(t.id().as_uuid()).execute(pool).await.unwrap();
    assert_eq!(
        events::due_jobs(pool, a.id()).await.unwrap().len(),
        2,
        "max wait wins over fresh arrivals"
    );
    let job = after.iter().find(|j| j.file_id == "101").unwrap();
    events::settle(pool, job, None, false, Some(EventIssue::Review))
        .await
        .unwrap();
    assert!(events::retry(pool, t.id(), job.id).await.unwrap());
    let retried = events::jobs(pool, t.id())
        .await
        .unwrap()
        .into_iter()
        .find(|j| j.id == job.id)
        .unwrap();
    assert!(retried.pending_since > job.pending_since);
    events::settle(pool, &retried, None, false, None)
        .await
        .unwrap();
    events::commit_snapshot(pool, a.id(), 1, &serde_json::json!([]), &hints[..1])
        .await
        .unwrap();
    let again = events::jobs(pool, t.id())
        .await
        .unwrap()
        .into_iter()
        .find(|j| j.id == job.id)
        .unwrap();
    assert!(again.pending_since > retried.pending_since);
    events::set_enabled(pool, a.id(), false).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn event_batch_membership_survives_pause_and_fences_new_generations() {
    let Some((key, a, t, driver, _, engine, _dir)) = setup().await else {
        return;
    };
    let enc = key
        .seal(b"test-only", &RowAad::EventCookie(a.id()))
        .unwrap();
    events::save_cookie(&engine.pool, a.id(), &enc)
        .await
        .unwrap();
    let hints = vec![(
        "101".to_string(),
        serde_json::json!({"file_id":"101","parent_id":"0","is_dir":false}),
    )];
    events::commit_snapshot(&engine.pool, a.id(), 1, &serde_json::json!([]), &hints)
        .await
        .unwrap();
    let job = events::jobs(&engine.pool, t.id()).await.unwrap().remove(0);
    driver.behavior("0", Behavior::RateLimited);
    let engine = Arc::new(engine);
    let reserved = engine
        .reserve_event_fixture(t.id(), batch(&[("0", false)]))
        .await
        .unwrap();
    let run_id = reserved.run_id().unwrap();
    events::attach_batch(
        &engine.pool,
        run_id.as_uuid(),
        &[events::BatchLink {
            job_id: job.id,
            generation: job.generation,
            directory_id: "0".into(),
            requires_review: false,
            known: false,
        }],
    )
    .await
    .unwrap();
    reserved.run().await.unwrap();
    assert!(
        events::finished_links(&engine.pool, a.id())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        events::due_jobs(&engine.pool, a.id())
            .await
            .unwrap()
            .is_empty()
    );
    events::commit_snapshot(&engine.pool, a.id(), 1, &serde_json::json!([]), &hints)
        .await
        .unwrap();
    driver.behavior("0", Behavior::Ok);
    accounts::set_sync_cooldown(&engine.pool, a.id(), None)
        .await
        .unwrap();
    engine
        .run_task(
            t.id(),
            RunOptions {
                mode: SyncRunMode::Incremental,
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    let links = events::finished_links(&engine.pool, a.id()).await.unwrap();
    assert_eq!(links.len(), 1);
    events::finish_link(&engine.pool, &links[0], None)
        .await
        .unwrap();
    let newer = events::jobs(&engine.pool, t.id()).await.unwrap().remove(0);
    assert!(newer.pending);
    assert_eq!(newer.generation, job.generation + 1);
    assert_eq!(newer.last_run_id, Some(run_id.as_uuid()));
    assert!(
        events::finished_links(&engine.pool, a.id())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(events::retry(&engine.pool, t.id(), job.id).await.unwrap());
    assert_eq!(
        events::due_jobs(&engine.pool, a.id()).await.unwrap().len(),
        1
    );
    events::set_enabled(&engine.pool, a.id(), false)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore]
async fn event_due_work_limits_tasks_and_hints_without_dropping_busy_tasks() {
    let Some((key, a, t, _, _, engine, _dir)) = setup().await else {
        return;
    };
    let enc = key
        .seal(b"test-only", &RowAad::EventCookie(a.id()))
        .unwrap();
    events::save_cookie(&engine.pool, a.id(), &enc)
        .await
        .unwrap();
    let sibling_dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    for (i, dir) in sibling_dirs.iter().enumerate() {
        let sibling = SyncTask::create(
            &format!("sibling-{}-{i}", a.id()),
            a.id(),
            vane_core::ids::FileId::new(&(i + 1).to_string()).unwrap(),
            &format!("/sibling-{i}"),
            dir.path().to_str().unwrap(),
            &[],
            240,
        )
        .unwrap();
        sync_tasks::insert(&engine.pool, &sibling).await.unwrap();
    }
    let hints: Vec<_> = (100..165)
        .map(|i| {
            (
                i.to_string(),
                serde_json::json!({"file_id":i.to_string(),"parent_id":"0","is_dir":false}),
            )
        })
        .collect();
    events::commit_snapshot(&engine.pool, a.id(), 1, &serde_json::json!([]), &hints)
        .await
        .unwrap();
    sqlx::query("UPDATE task_event_jobs SET observed_at=NOW()-INTERVAL '16 seconds' WHERE task_id IN(SELECT id FROM sync_tasks WHERE account_id=$1)").bind(a.id().as_uuid()).execute(&engine.pool).await.unwrap();
    let due = events::due_jobs(&engine.pool, a.id()).await.unwrap();
    assert_eq!(due.len(), 64);
    assert!(
        due.iter()
            .map(|j| j.task_id)
            .collect::<std::collections::HashSet<_>>()
            .len()
            <= 2
    );
    let busy = sync_runs::start_with_checkpoint(
        &engine.pool,
        t.id(),
        SyncRunMode::Event,
        0,
        0,
        Some(&serde_json::to_value(batch(&[("0", false)])).unwrap()),
    )
    .await
    .unwrap();
    // A running legacy task no longer removes hints from durable admission.
    // Execution waits behind that run after the request is accepted.
    let after_busy = events::due_jobs(&engine.pool, a.id()).await.unwrap();
    assert_eq!(
        after_busy.iter().map(|j| j.id).collect::<Vec<_>>(),
        due.iter().map(|j| j.id).collect::<Vec<_>>()
    );
    sync_runs::finish(
        &engine.pool,
        busy.id,
        SyncRunStatus::AbortedError,
        None,
        &serde_json::json!({}),
        None,
    )
    .await
    .unwrap();
    events::set_enabled(&engine.pool, a.id(), false)
        .await
        .unwrap();
}
