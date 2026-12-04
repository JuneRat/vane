use super::*;
use vane_core::ids::SyncRunId;
use vane_db::repos::events;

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
        let (_, t) = task(&pool).await;
        let done = old_run(&pool, t.id(), SyncRunStatus::Completed, 3).await;
        let resumed = old_run(&pool, t.id(), SyncRunStatus::PausedCooldown, 3).await;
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
