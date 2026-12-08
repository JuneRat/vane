use super::*;
use vane_core::ids::SyncRunId;
use vane_db::repos::{console, events};

async fn task(pool: &PgPool) -> (Account, SyncTask) {
    let a = account(pool, &key()).await;
    let t = task_for(&a, &format!("/media/retention-{}", tag()));
    sync_tasks::insert(pool, &t).await.unwrap();
    (a, t)
}
async fn old_run(pool: &PgPool, task: TaskId, status: SyncRunStatus, age: i32) -> SyncRunId {
    let run = sync_runs::start(pool, task, SyncRunMode::Event, 0, 0)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE sync_runs SET status=$2,finished_at=NOW()-make_interval(days=>$3) WHERE id=$1",
    )
    .bind(run.id.as_uuid())
    .bind(status.as_str())
    .bind(age)
    .execute(pool)
    .await
    .unwrap();
    run.id
}
async fn totals(pool: &PgPool, t: TaskId) -> (String, String, String) {
    let (_, total) = events::metrics(pool, None, Some(t)).await.unwrap();
    (
        total.batches,
        total.directory_requests,
        total.merged_reconciliations,
    )
}

#[tokio::test]
#[ignore]
async fn console_event_totals_match_details_before_and_after_retention() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        migrate(&pool).await.unwrap();
        let primary = account(&pool, &key()).await;
        let other = account(&pool, &key()).await;
        let no_history = account(&pool, &key()).await;
        let no_tasks = account(&pool, &key()).await;
        let mut tasks = Vec::new();
        for (owner, root_id, name) in [
            (&primary, "1", "Movies"),
            (&primary, "2", "Shows"),
            (&other, "3", "Other"),
            (&no_history, "4", "Empty"),
        ] {
            let task = SyncTask::create(
                &format!("console-retention-{}", tag()),
                owner.id(),
                FileId::new(root_id).unwrap(),
                &format!("/{name}"),
                &format!("/media/{}-{name}", tag()),
                &[],
                240,
            )
            .unwrap();
            sync_tasks::insert(&pool, &task).await.unwrap();
            tasks.push(task);
        }
        let mut runs = Vec::new();
        for (task, status, requests, merged) in [
            (&tasks[0], SyncRunStatus::Completed, "9007199254740993", 2),
            (&tasks[0], SyncRunStatus::AbortedError, "7", 999),
            (&tasks[1], SyncRunStatus::Completed, "11", 3),
            (&tasks[2], SyncRunStatus::Completed, "13", 5),
        ] {
            let run = old_run(&pool, task.id(), status, 90).await;
            let stats = serde_json::json!({"directory_requests": requests, "event_merged": merged});
            // Repeating the same progress must not double-count lifetime totals.
            for _ in 0..2 {
                sync_runs::merge_stats(&pool, run, &stats).await.unwrap();
            }
            runs.push(run);
        }
        // Multiple queue rows must not multiply the per-task lifetime counters.
        for (task, file_id, pending, review) in [
            (&tasks[0], "101", true, false),
            (&tasks[1], "102", true, true),
            (&tasks[1], "103", false, true),
        ] {
            sqlx::query("INSERT INTO task_event_jobs(task_id,file_id,hint,pending,needs_review) VALUES($1,$2,'{}',$3,$4)")
                .bind(task.id().as_uuid()).bind(file_id).bind(pending).bind(review)
                .execute(&pool).await.unwrap();
        }
        let mut before = None;
        for prune in [false, true] {
            if prune {
                assert_eq!(sync_runs::prune_history(&pool, 30, 0).await.unwrap(), 4);
                assert_eq!(sync_runs::prune_history(&pool, 30, 0).await.unwrap(), 0);
                for run in &runs {
                    assert!(sync_runs::get(&pool, *run).await.unwrap().is_none());
                }
            }
            let snapshot = console::account_events(&pool).await.unwrap();
            assert_eq!(snapshot.len(), 4);
            for (owner, expected) in [
                (&primary, ("3", "9007199254741011", "5")),
                (&other, ("1", "13", "5")),
                (&no_history, ("0", "0", "0")),
                (&no_tasks, ("0", "0", "0")),
            ] {
                let metrics = &snapshot[&owner.id().as_uuid()]["metrics"];
                let (_, details) = events::metrics(&pool, Some(owner.id()), None).await.unwrap();
                for (field, detail, value) in [
                    ("batches", details.batches, expected.0),
                    ("directory_requests", details.directory_requests, expected.1),
                    ("merged_reconciliations", details.merged_reconciliations, expected.2),
                ] {
                    assert_eq!(detail, value);
                    assert_eq!(metrics[field].as_str(), Some(value), "{field}, pruned={prune}");
                }
            }
            let primary_metrics = &snapshot[&primary.id().as_uuid()]["metrics"];
            assert_eq!(primary_metrics["pending"], "2");
            assert_eq!(primary_metrics["needs_review"], "2");
            assert!(primary_metrics["oldest_pending_at"].is_string());
            for owner in [&no_history, &no_tasks] {
                let metrics = &snapshot[&owner.id().as_uuid()]["metrics"];
                assert_eq!(metrics["pending"], "0");
                assert_eq!(metrics["needs_review"], "0");
                assert!(metrics["oldest_pending_at"].is_null());
            }
            if let Some(before) = &before {
                assert_eq!(&snapshot, before, "history pruning must not change the snapshot");
            } else {
                before = Some(snapshot);
            }
        }
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn retention_preserves_active_paused_and_referenced_audits_and_lifetime_totals() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        migrate(&pool).await.unwrap();
        let (a,t) = task(&pool).await;
        let removable = old_run(&pool,t.id(),SyncRunStatus::Completed,90).await;
        let reviewed = old_run(&pool,t.id(),SyncRunStatus::Completed,90).await;
        let in_flight = old_run(&pool,t.id(),SyncRunStatus::Completed,90).await;
        let pending = old_run(&pool,t.id(),SyncRunStatus::Completed,90).await;
        let deletion = old_run(&pool,t.id(),SyncRunStatus::DeleteFrozen,90).await;
        let active = old_run(&pool,t.id(),SyncRunStatus::Running,90).await;
        let paused = old_run(&pool,t.id(),SyncRunStatus::PausedCooldown,90).await;
        let recent = old_run(&pool,t.id(),SyncRunStatus::Cancelled,0).await;
        for (i,run) in [reviewed,in_flight,pending].into_iter().enumerate() {
            sqlx::query("INSERT INTO task_event_jobs(task_id,file_id,hint,last_run_id,pending,needs_review,run_generation) VALUES($1,$2,'{}',$3,$4,$5,$6)")
                .bind(t.id().as_uuid()).bind(i.to_string()).bind(run.as_uuid())
                .bind(i==2).bind(i==0).bind((i==1).then_some(1i64)).execute(&pool).await.unwrap();
        }
        // Resolved deletion audits remain references under the original RESTRICT contract.
        let file = writing_file(&t,&a,"90",Some("retention"),"keep.strm");
        media_files::insert(&pool,&file).await.unwrap();
        sqlx::query("INSERT INTO pending_deletes(task_id,sync_run_id,sync_run_seq,media_file_id,expected_row_version,file_id,file_category,local_root_snapshot,local_rel_path,resolution) VALUES($1,$2,1,$3,1,'90',$4,$5,'keep.strm',$6)")
            .bind(t.id().as_uuid()).bind(deletion.as_uuid()).bind(file.id().as_uuid())
            .bind(FileCategory::Video.as_str()).bind(t.local_root().as_str())
            .bind(PendingDeleteResolution::RejectedDiscarded.as_str()).execute(&pool).await.unwrap();
        sync_runs::merge_stats(&pool,removable,&serde_json::json!({"directory_requests":7,"event_merged":3})).await.unwrap();
        let before = totals(&pool,t.id()).await;
        assert_eq!(before,("8".into(),"7".into(),"3".into()));
        assert_eq!(sync_runs::prune_history(&pool,0,0).await.unwrap(),0);
        assert_eq!(sync_runs::prune_history(&pool,30,0).await.unwrap(),1);
        assert!(sync_runs::get(&pool,removable).await.unwrap().is_none());
        for id in [reviewed,in_flight,pending,deletion,active,paused,recent] {
            assert!(sync_runs::get(&pool,id).await.unwrap().is_some());
        }
        assert_eq!(totals(&pool,t.id()).await,before);
        assert!(sync_runs::prune_history(&pool,36501,0).await.is_err());
        assert!(sync_runs::prune_history(&pool,0,10_000_001).await.is_err());
    }).await;
}

#[tokio::test]
#[ignore]
async fn retention_count_is_per_task_and_either_limit_expires_terminal_history() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        migrate(&pool).await.unwrap();
        let (_, a) = task(&pool).await;
        let (_, b) = task(&pool).await;
        let mut newest = vec![];
        for t in [&a, &b] {
            for age in [10, 5, 0] {
                newest.push(old_run(&pool, t.id(), SyncRunStatus::Completed, age).await);
            }
        }
        assert_eq!(sync_runs::prune_history(&pool, 0, 2).await.unwrap(), 2);
        for (i, id) in newest.iter().enumerate() {
            assert_eq!(
                sync_runs::get(&pool, *id).await.unwrap().is_some(),
                i % 3 != 0
            );
        }
        // The age limit still applies inside the count allowance.
        assert_eq!(sync_runs::prune_history(&pool, 3, 2).await.unwrap(), 2);
        assert_eq!(sync_runs::prune_history(&pool, 3, 2).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn retention_limits_each_cleanup_to_one_thousand_rows() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        migrate(&pool).await.unwrap();
        let (_,t)=task(&pool).await;
        sqlx::query("INSERT INTO sync_runs(task_id,run_seq,mode,status,finished_at) SELECT $1,n,$2,$3,NOW()-INTERVAL '90 days' FROM generate_series(1,1005) n")
            .bind(t.id().as_uuid()).bind(SyncRunMode::Incremental.as_str()).bind(SyncRunStatus::Completed.as_str()).execute(&pool).await.unwrap();
        assert_eq!(sync_runs::prune_history(&pool,30,0).await.unwrap(),1000);
        assert_eq!(sync_runs::prune_history(&pool,30,0).await.unwrap(),5);
        assert_eq!(sync_runs::prune_history(&pool,30,0).await.unwrap(),0);
    }).await;
}

#[tokio::test]
#[ignore]
async fn retention_event_counters_commit_positive_deltas_and_backfill_once() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        let previous = sqlx::migrate::Migrator {
            migrations: std::borrow::Cow::Owned(
                vane_db::pool::MIGRATOR.iter().take(12).cloned().collect(),
            ),
            ignore_missing: false,
            locking: true,
            no_tx: false,
        };
        previous.run(&pool).await.unwrap();
        let a = legacy_account(&pool, &key()).await;
        let t = task_for(&a, &format!("/media/retention-{}", tag()));
        // Current task repositories also read lifecycle columns added in 0027.
        sqlx::query("INSERT INTO sync_tasks(id,name,account_id,remote_root_id,remote_root_path,local_root) VALUES($1,$2,$3,$4,$5,$6)")
            .bind(t.id().as_uuid()).bind(t.name()).bind(a.id().as_uuid())
            .bind(t.remote_root_id().as_str()).bind(t.remote_root_path().as_str())
            .bind(t.local_root().as_str()).execute(&pool).await.unwrap();
        // The legacy run schema predates requested_target_id. Seed its original
        // columns directly; current repositories require the fully migrated schema.
        let mut legacy_runs = Vec::new();
        for (seq,status) in [(1,SyncRunStatus::Completed),(2,SyncRunStatus::PausedCooldown)] {
            let id: Uuid = sqlx::query_scalar("INSERT INTO sync_runs(task_id,run_seq,mode,status,finished_at) VALUES($1,$2,$3,$4,NOW()-INTERVAL '3 days') RETURNING id")
                .bind(t.id().as_uuid()).bind(seq as i64).bind(SyncRunMode::Event.as_str()).bind(status.as_str())
                .fetch_one(&pool).await.unwrap();
            legacy_runs.push(SyncRunId::from_uuid(id));
        }
        sqlx::query("UPDATE sync_tasks SET last_run_seq=2 WHERE id=$1")
            .bind(t.id().as_uuid()).execute(&pool).await.unwrap();
        let done = legacy_runs[0];
        let resumed = legacy_runs[1];
        sync_runs::merge_stats(
            &pool,
            done,
            &serde_json::json!({"directory_requests":"9007199254740993","event_merged":2}),
        )
        .await
        .unwrap();
        sync_runs::merge_stats(
            &pool,
            resumed,
            &serde_json::json!({"directory_requests":4,"event_merged":99}),
        )
        .await
        .unwrap();
        migrate(&pool).await.unwrap();
        assert_eq!(
            totals(&pool, t.id()).await,
            ("2".into(), "9007199254740997".into(), "2".into())
        );
        sync_runs::set_status(&pool, resumed, SyncRunStatus::Running, None)
            .await
            .unwrap();
        sync_runs::merge_stats(
            &pool,
            resumed,
            &serde_json::json!({"directory_requests":7,"event_merged":1}),
        )
        .await
        .unwrap();
        sync_runs::set_status(&pool, resumed, SyncRunStatus::Completed, None)
            .await
            .unwrap();
        // Repeated progress writes, terminalization and a repeated migration are idempotent.
        sync_runs::merge_stats(
            &pool,
            resumed,
            &serde_json::json!({"directory_requests":7,"event_merged":1}),
        )
        .await
        .unwrap();
        sync_runs::set_status(&pool, resumed, SyncRunStatus::Completed, None)
            .await
            .unwrap();
        migrate(&pool).await.unwrap();
        assert_eq!(
            totals(&pool, t.id()).await,
            ("2".into(), "9007199254741000".into(), "3".into())
        );
        let full = sync_runs::start(&pool, t.id(), SyncRunMode::Full, 0, 0)
            .await
            .unwrap();
        sync_runs::merge_stats(
            &pool,
            full.id,
            &serde_json::json!({"directory_requests":999,"event_merged":999}),
        )
        .await
        .unwrap();
        assert_eq!(
            totals(&pool, t.id()).await,
            ("2".into(), "9007199254741000".into(), "3".into())
        );
        assert_eq!(sync_runs::prune_history(&pool, 1, 0).await.unwrap(), 1);
        assert_eq!(
            totals(&pool, t.id()).await,
            ("2".into(), "9007199254741000".into(), "3".into())
        );
    })
    .await;
}
