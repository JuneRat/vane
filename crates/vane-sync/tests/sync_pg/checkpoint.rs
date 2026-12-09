use super::*;
use std::time::Duration;
use tokio::{sync::Semaphore, time::timeout};
use vane_core::enums::SyncRunMode;
use vane_sync::bfs::{Checkpoint, Cursor, QueueEntry};

async fn checkpoint(pool: &sqlx::PgPool, id: vane_core::ids::SyncRunId) -> Checkpoint {
    serde_json::from_value(
        sync_runs::get(pool, id)
            .await
            .unwrap()
            .unwrap()
            .bfs_checkpoint
            .unwrap(),
    )
    .unwrap()
}

/// Block one real page INSERT, let the other HTTP response finish, then
/// interrupt the run. Neither worker's cursor may escape its staging commit.
async fn interrupted_page(blocked: usize, fail_sql: bool) {
    let Some((_, _, t, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(vec![
        subdir("1", "A"),
        subdir("2", "B"),
        subdir("3", "Extras"),
    ]);
    driver.set(
        "1",
        DirSpec::new(vec![file("101", "a.mkv", 100 * MB, "a", None)]),
    );
    driver.set(
        "2",
        DirSpec::new(vec![file("102", "b.mkv", 100 * MB, "b", None)]),
    );
    driver.set(
        "3",
        DirSpec::new(vec![file("103", "extra.mkv", 100 * MB, "extra", None)]),
    );
    run(&engine, &t).await;
    let before_a = fs::read(dir.path().join("A/a.strm")).unwrap();
    let before_b = fs::read(dir.path().join("B/b.strm")).unwrap();
    let t = super::filter_cases::configured(
        &t,
        vane_library::sync_options::SyncOptionsParams {
            exclude_dirs: vec!["Extras".into()],
            ..Default::default()
        },
    );
    sync_tasks::update(&engine.pool, &t).await.unwrap();
    let mut policy = (*engine.policy()).clone();
    policy.config.max_concurrent_dir_fetches = 2;
    engine.set_policy(policy);
    let cp = Checkpoint {
        queue: vec![QueueEntry {
            dir_id: "3".into(),
            rel_path: "Extras".into(),
            depth: 1,
        }],
        cursors: [("1", "A"), ("2", "B")]
            .into_iter()
            .map(|(id, path)| {
                Some(Cursor {
                    entry: QueueEntry {
                        dir_id: id.into(),
                        rel_path: path.into(),
                        depth: 1,
                    },
                    offset: 0,
                })
            })
            .collect(),
        target: Some(String::new()),
        target_dir_id: Some("0".into()),
        locating: false,
    };
    let started = sync_runs::start_with_checkpoint(
        &engine.pool,
        t.id(),
        SyncRunMode::Full,
        3,
        0,
        Some(&serde_json::to_value(&cp).unwrap()),
    )
    .await
    .unwrap();
    sync_runs::set_status(
        &engine.pool,
        started.id,
        SyncRunStatus::PausedCooldown,
        None,
    )
    .await
    .unwrap();

    // An uncommitted competing INSERT blocks only this file's upsert, not the
    // peer's page or the sync_runs row. No test triggers or global locks needed.
    let mut blocker = engine.pool.begin().await.unwrap();
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sync_run_items (sync_run_id, file_id, file_category, remote_rel_path, size_bytes) VALUES ($1, $2, 'VIDEO', 'uncommitted', 1)")
        .bind(started.id.as_uuid()).bind(["101", "102"][blocked]).execute(&mut *blocker).await.unwrap();
    let gates = [Arc::new(Semaphore::new(0)), Arc::new(Semaphore::new(0))];
    for (id, gate) in ["1", "2"].into_iter().zip(&gates) {
        driver
            .list_gates
            .lock()
            .unwrap()
            .insert(id, Arc::clone(gate));
    }
    driver.clear_calls();
    let engine = Arc::new(engine);
    let running = {
        let engine = Arc::clone(&engine);
        let task_id = t.id();
        tokio::spawn(async move {
            engine
                .run_scoped_full(task_id, "", RunOptions::default())
                .await
        })
    };
    timeout(Duration::from_secs(5), async {
        while driver.calls().len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    gates[blocked].add_permits(1);
    let waiting_pid: i32 = timeout(Duration::from_secs(5), async {
        loop {
            let pid: Option<i32> = sqlx::query_scalar("SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)) AND query LIKE 'INSERT INTO sync_run_items%'")
                .bind(blocker_pid).fetch_optional(&engine.pool).await.unwrap();
            if let Some(pid) = pid { break pid; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    gates[1 - blocked].add_permits(1);
    // Give the peer a bounded opportunity to commit. The original code did so
    // immediately while the first INSERT stayed blocked in PostgreSQL.
    let escaped = timeout(Duration::from_millis(250), async {
        loop {
            if checkpoint(&engine.pool, started.id).await != cp {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(escaped.is_err(), "checkpoint passed an uncommitted page");
    assert!(
        sync_runs::staged_items(&engine.pool, started.id)
            .await
            .unwrap()
            .is_empty()
    );
    if fail_sql {
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT pg_cancel_backend($1)")
                .bind(waiting_pid)
                .fetch_one(&engine.pool)
                .await
                .unwrap()
        );
        // Terminal cleanup may wait for the uncommitted fixture row too.
        // First observe that PostgreSQL has processed the cancellation, then
        // release that fixture before awaiting the engine's terminal status.
        timeout(Duration::from_secs(5), async {
            loop {
                let still_waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1 AND $2 = ANY(pg_blocking_pids(pid)) AND query LIKE 'INSERT INTO sync_run_items%')")
                    .bind(waiting_pid).bind(blocker_pid).fetch_one(&engine.pool).await.unwrap();
                if !still_waiting { break; }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.unwrap();
        blocker.rollback().await.unwrap();
        assert!(
            timeout(Duration::from_secs(5), running)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert_eq!(
            sync_runs::get(&engine.pool, started.id)
                .await
                .unwrap()
                .unwrap()
                .status()
                .unwrap(),
            SyncRunStatus::AbortedError
        );
    } else {
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());
        blocker.rollback().await.unwrap();
    }
    driver.list_gates.lock().unwrap().clear();
    driver.clear_calls();
    if !fail_sql {
        timeout(Duration::from_secs(5), async {
            loop {
                vane_sync::reconcile_startup(
                    &engine.pool,
                    &engine.locks,
                    "checkpoint interruption test",
                )
                .await
                .unwrap();
                if sync_runs::get(&engine.pool, started.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .status()
                    .unwrap()
                    == SyncRunStatus::PausedCooldown
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(checkpoint(&engine.pool, started.id).await, cp);
    }
    for row in rows(&engine.pool, t.id()).await {
        assert_eq!((row.status(), row.missing_scans()), (FileStatus::Active, 0));
    }
    let report = run(&engine, &t).await;
    assert_eq!(report.status, SyncRunStatus::Completed);
    if !fail_sql {
        assert!(report.resumed);
        assert_eq!(report.run_id, started.id);
        let mut calls = driver.calls();
        calls.sort();
        assert_eq!(calls, vec![("1", 0), ("2", 0)]);
    }
    assert!(
        !driver.calls().iter().any(|(id, _)| *id == "3"),
        "excluded cursor must commit without HTTP"
    );
    assert_eq!(fs::read(dir.path().join("A/a.strm")).unwrap(), before_a);
    assert_eq!(fs::read(dir.path().join("B/b.strm")).unwrap(), before_b);
    assert!(dir.path().join("Extras/extra.strm").exists());
    for row in rows(&engine.pool, t.id()).await {
        assert_eq!((row.status(), row.missing_scans()), (FileStatus::Active, 0));
    }
}

#[tokio::test]
#[ignore]
async fn concurrent_checkpoint_interruption_replays_both_workers() {
    interrupted_page(0, false).await;
    interrupted_page(1, false).await;
}

#[tokio::test]
#[ignore]
async fn concurrent_checkpoint_failed_commit_preserves_files() {
    interrupted_page(0, true).await;
}
