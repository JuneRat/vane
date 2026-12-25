use super::*;
use vane_library::enums::EventIssue;

use vane_db::repos::{
    alerts::{self, AlertKind},
    events,
};

#[tokio::test]
#[ignore]
async fn event_alerts_claim_once_retry_fence_acknowledgment_and_recheck_conditions() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        migrate(&pool).await.unwrap();
        let a = account(&pool, &key()).await;
        let t = task_for(&a, "/media/event-alerts");
        sync_tasks::insert(&pool, &t).await.unwrap();
        events::save_cookie(&pool, a.id(), b"test-envelope").await.unwrap();
        let source = events::source(&pool, a.id()).await.unwrap().unwrap();
        events::poll_failed(&pool, a.id(), source.generation, EventIssue::Auth).await.unwrap();
        assert!(!events::source(&pool, a.id()).await.unwrap().unwrap().enabled);
        assert!(alerts::claim(&pool, AlertKind::ReauthRequired).await.unwrap().is_none(), "event Cookie failure must not invalidate OAuth");
        sqlx::query("UPDATE account_event_sources SET coverage_gap=TRUE WHERE account_id=$1")
            .bind(a.id().as_uuid()).execute(&pool).await.unwrap();
        for (file, pending, review) in [("1",false,true),("2",false,true),("3",true,false),("4",false,false)] {
            sqlx::query("INSERT INTO task_event_jobs(task_id,file_id,hint,pending,needs_review) VALUES($1,$2,'{}',$3,$4)")
                .bind(t.id().as_uuid()).bind(file).bind(pending).bind(review).execute(&pool).await.unwrap();
        }
        for (kind, table, id_col, col, id) in [
            (AlertKind::EventAuthRequired, "account_event_sources", "account_id", "auth_alert_after", a.id().as_uuid()),
            (AlertKind::EventCoverageGap, "account_event_sources", "account_id", "coverage_alert_after", a.id().as_uuid()),
            (AlertKind::EventNeedsReview, "sync_tasks", "id", "event_review_alert_after", t.id().as_uuid()),
        ] {
            let (left, right) = tokio::join!(alerts::claim(&pool, kind), alerts::claim(&pool, kind));
            let claims: Vec<_> = [left.unwrap(), right.unwrap()].into_iter().flatten().collect();
            assert_eq!(claims.len(), 1, "{kind:?} concurrent delivery must have one lease");
            let first = &claims[0];
            assert_eq!(first.id, id);
            assert_eq!(first.pending_count, (kind == AlertKind::EventNeedsReview).then_some(2));
            assert!(first.expires_at.is_none());
            sqlx::query(&format!("UPDATE {table} SET {col}=NOW()-INTERVAL '1 second' WHERE {id_col}=$1"))
                .bind(id).execute(&pool).await.unwrap();
            let retry = alerts::claim(&pool, kind).await.unwrap().unwrap();
            alerts::acknowledge(&pool, kind, first).await.unwrap();
            let sql = format!("SELECT {col} FROM {table} WHERE {id_col}=$1");
            let due: OffsetDateTime = sqlx::query_scalar(&sql).bind(id).fetch_one(&pool).await.unwrap();
            assert_eq!(due, retry.claimed_until, "stale receipt cannot overwrite a newer lease");
            alerts::acknowledge(&pool, kind, &retry).await.unwrap();
            let due: OffsetDateTime = sqlx::query_scalar(&sql).bind(id).fetch_one(&pool).await.unwrap();
            assert!(due > OffsetDateTime::now_utc() + time::Duration::hours(23));
            assert!(alerts::claim(&pool, kind).await.unwrap().is_none());
        }
        // Rotation and explicit review invalidate older delivery acknowledgments.
        events::save_cookie(&pool, a.id(), b"rotated-envelope").await.unwrap();
        events::acknowledge_gap(&pool, a.id()).await.unwrap();
        sqlx::query("UPDATE task_event_jobs SET needs_review=FALSE WHERE task_id=$1")
            .bind(t.id().as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE sync_tasks SET event_review_alert_after=NULL WHERE id=$1")
            .bind(t.id().as_uuid()).execute(&pool).await.unwrap();
        for kind in [AlertKind::EventAuthRequired, AlertKind::EventCoverageGap, AlertKind::EventNeedsReview] {
            assert!(alerts::claim(&pool, kind).await.unwrap().is_none(), "{kind:?} resolved condition must not alert");
        }
        let source = events::source(&pool, a.id()).await.unwrap().unwrap();
        events::poll_failed(&pool, a.id(), source.generation - 1, EventIssue::Auth).await.unwrap();
        assert!(alerts::claim(&pool, AlertKind::EventAuthRequired).await.unwrap().is_none());
        events::poll_failed(&pool, a.id(), source.generation, EventIssue::Auth).await.unwrap();
        let claim = alerts::claim(&pool, AlertKind::EventAuthRequired).await.unwrap().unwrap();
        events::save_cookie(&pool, a.id(), b"new-cookie").await.unwrap();
        alerts::acknowledge(&pool, AlertKind::EventAuthRequired, &claim).await.unwrap();
        let source = events::source(&pool, a.id()).await.unwrap().unwrap();
        events::poll_failed(&pool, a.id(), source.generation, EventIssue::Auth).await.unwrap();
        assert!(alerts::claim(&pool, AlertKind::EventAuthRequired).await.unwrap().is_some());
    }).await;
}

#[tokio::test]
#[ignore]
async fn coverage_detection_survives_failed_disabled_and_first_time_sources_and_acknowledgment() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        migrate(&pool).await.unwrap();
        let a = account(&pool, &key()).await;
        events::save_cookie(&pool, a.id(), b"test-envelope").await.unwrap();
        events::prepare_poll(&pool).await.unwrap();
        assert!(!events::source(&pool, a.id()).await.unwrap().unwrap().coverage_gap);
        let source = events::source(&pool, a.id()).await.unwrap().unwrap();
        events::poll_failed(&pool, a.id(), source.generation, EventIssue::Unavailable).await.unwrap();
        sqlx::query("UPDATE account_event_sources SET coverage_checked_at=NOW()-INTERVAL '25 hours' WHERE account_id=$1")
            .bind(a.id().as_uuid()).execute(&pool).await.unwrap();
        events::set_enabled(&pool, a.id(), false).await.unwrap();
        assert!(events::prepare_poll(&pool).await.unwrap().is_empty());
        assert!(events::source(&pool, a.id()).await.unwrap().unwrap().coverage_gap);
        events::prepare_poll(&pool).await.unwrap();
        let claim = alerts::claim(&pool, AlertKind::EventCoverageGap).await.unwrap().unwrap();
        events::acknowledge_gap(&pool, a.id()).await.unwrap();
        alerts::acknowledge(&pool, AlertKind::EventCoverageGap, &claim).await.unwrap();
        events::prepare_poll(&pool).await.unwrap();
        assert!(events::source(&pool, a.id()).await.unwrap().unwrap().coverage_gap, "disabled sources still have an open gap");
        events::set_enabled(&pool, a.id(), true).await.unwrap();
        let source = events::source(&pool, a.id()).await.unwrap().unwrap();
        sqlx::query("UPDATE account_event_sources SET coverage_checked_at=NOW()-INTERVAL '25 hours' WHERE account_id=$1")
            .bind(a.id().as_uuid()).execute(&pool).await.unwrap();
        events::commit_partial(&pool, a.id(), source.generation, &serde_json::json!([]), &[]).await.unwrap();
        assert!(events::source(&pool, a.id()).await.unwrap().unwrap().coverage_gap);
        assert!(events::source(&pool,a.id()).await.unwrap().unwrap().gap_end.is_none());
        events::commit_snapshot(&pool, a.id(), source.generation, &serde_json::json!([]), &[]).await.unwrap();
        assert!(events::source(&pool, a.id()).await.unwrap().unwrap().coverage_gap, "recovered polling cannot erase an historical gap");
        events::acknowledge_gap(&pool, a.id()).await.unwrap();
        events::prepare_poll(&pool).await.unwrap();
        assert!(!events::source(&pool, a.id()).await.unwrap().unwrap().coverage_gap);
    }).await;
}

#[tokio::test]
#[ignore]
async fn repeated_event_snapshot_keeps_toast_data_and_advances_poll_time() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        migrate(&pool).await.unwrap();
        let a = account(&pool, &key()).await;
        events::save_cookie(&pool, a.id(), b"test-envelope").await.unwrap();
        let rows:Vec<_>=(0..300).map(|_|uuid::Uuid::now_v7().to_string()).collect();
        let snapshot=serde_json::json!(rows);
        let chunks=||sqlx::query_scalar::<_,String>("SELECT pg_column_toast_chunk_id(snapshot)::text FROM account_event_sources WHERE account_id=$1")
            .bind(a.id().as_uuid()).fetch_one(&pool);
        let supported:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_proc WHERE proname='pg_column_toast_chunk_id')").fetch_one(&pool).await.unwrap();
        events::commit_snapshot(&pool,a.id(),1,&snapshot,&[]).await.unwrap();
        let first=events::source(&pool,a.id()).await.unwrap().unwrap();
        let initial=if supported {Some(chunks().await.unwrap())} else {None};
        events::commit_partial(&pool,a.id(),1,&serde_json::json!(["partial"]),&[]).await.unwrap();
        events::commit_snapshot(&pool,a.id(),1,&snapshot,&[]).await.unwrap();
        let last=events::source(&pool,a.id()).await.unwrap().unwrap();
        assert!(last.last_success_at>first.last_success_at);
        assert_eq!(last.snapshot,snapshot);
        assert_eq!(last.partial_snapshot,serde_json::json!([]));
        assert!(last.issue_code.is_none());
        if let Some(id)=initial {assert_eq!(chunks().await.unwrap(),id);}
    }).await;
}

#[tokio::test]
#[ignore]
async fn idle_poll_delays_and_admission_checks() {
    use events::Observation::*;
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        migrate(&pool).await.unwrap();
        let id = account(&pool, &key()).await.id();
        events::save_cookie(&pool, id, b"test-envelope")
            .await
            .unwrap();
        assert_eq!(
            events::prepare_poll(&pool).await.unwrap(),
            vec![id.as_uuid()]
        );
        let ctx = events::poll_context(&pool, id).await.unwrap().unwrap();
        assert!(!ctx.inbox_pending && !ctx.has_work);
        let generation = ctx.source.generation;
        assert!(
            events::request_driver(&pool, id, generation)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            events::request_driver(&pool, id, generation + 1)
                .await
                .unwrap()
                .is_none()
        );
        for (state, seconds) in [(Complete, 60), (Quiet, 120), (Idle, 300), (Partial, 60)] {
            assert!(
                events::commit_observation(
                    &pool,
                    id,
                    generation,
                    &ctx.source.snapshot,
                    &[],
                    state,
                    &[]
                )
                .await
                .unwrap()
            );
            let s = events::source(&pool, id).await.unwrap().unwrap();
            assert_eq!(
                (s.next_poll_at - s.last_poll_at.unwrap()).whole_seconds(),
                seconds
            );
        }
        let gap = events::source(&pool, id).await.unwrap().unwrap();
        assert!(gap.coverage_gap && gap.gap_start == gap.last_success_at && gap.gap_end.is_none());
        assert!(!events::acknowledge_gap(&pool, id).await.unwrap());
        events::save_cookie(&pool, id, b"replacement")
            .await
            .unwrap();
        let renewed = events::source(&pool, id).await.unwrap().unwrap();
        assert!(renewed.coverage_gap && renewed.gap_start == gap.gap_start);
        events::commit_snapshot(&pool, id, renewed.generation, &ctx.source.snapshot, &[])
            .await
            .unwrap();
        let complete = events::source(&pool, id).await.unwrap().unwrap();
        assert!(
            complete.coverage_gap
                && complete.gap_start == gap.gap_start
                && complete.gap_end.is_some()
        );
        let generation = renewed.generation;
        vane_db::repos::accounts::set_sync_cooldown(
            &pool,
            id,
            Some(time::OffsetDateTime::now_utc() + time::Duration::minutes(1)),
        )
        .await
        .unwrap();
        assert!(
            events::request_driver(&pool, id, generation)
                .await
                .unwrap()
                .is_none()
        );
        assert!(events::poll_context(&pool, id).await.unwrap().is_none());
    })
    .await;
}
