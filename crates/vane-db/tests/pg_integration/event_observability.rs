use super::*;
use vane_core::enums::EventIssue;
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
        assert_eq!(events::mark_coverage_gaps(&pool).await.unwrap(), 0);
        let source = events::source(&pool, a.id()).await.unwrap().unwrap();
        events::poll_failed(&pool, a.id(), source.generation, EventIssue::Unavailable).await.unwrap();
        sqlx::query("UPDATE account_event_sources SET coverage_checked_at=NOW()-INTERVAL '25 hours' WHERE account_id=$1")
            .bind(a.id().as_uuid()).execute(&pool).await.unwrap();
        events::set_enabled(&pool, a.id(), false).await.unwrap();
        assert_eq!(events::mark_coverage_gaps(&pool).await.unwrap(), 1);
        assert_eq!(events::mark_coverage_gaps(&pool).await.unwrap(), 0);
        let claim = alerts::claim(&pool, AlertKind::EventCoverageGap).await.unwrap().unwrap();
        events::acknowledge_gap(&pool, a.id()).await.unwrap();
        alerts::acknowledge(&pool, AlertKind::EventCoverageGap, &claim).await.unwrap();
        assert_eq!(events::mark_coverage_gaps(&pool).await.unwrap(), 0, "acknowledgment must not re-alert on every scheduler tick");
        events::set_enabled(&pool, a.id(), true).await.unwrap();
        let source = events::source(&pool, a.id()).await.unwrap().unwrap();
        sqlx::query("UPDATE account_event_sources SET coverage_checked_at=NOW()-INTERVAL '25 hours' WHERE account_id=$1")
            .bind(a.id().as_uuid()).execute(&pool).await.unwrap();
        events::commit_partial(&pool, a.id(), source.generation, &serde_json::json!([]), &[]).await.unwrap();
        assert!(events::source(&pool, a.id()).await.unwrap().unwrap().coverage_gap);
        assert!(alerts::claim(&pool, AlertKind::EventCoverageGap).await.unwrap().is_some());
        events::commit_snapshot(&pool, a.id(), source.generation, &serde_json::json!([]), &[]).await.unwrap();
        assert!(events::source(&pool, a.id()).await.unwrap().unwrap().coverage_gap, "recovered polling cannot erase an historical gap");
        events::acknowledge_gap(&pool, a.id()).await.unwrap();
        assert_eq!(events::mark_coverage_gaps(&pool).await.unwrap(), 0);
    }).await;
}

#[tokio::test]
#[ignore]
async fn observability_upgrade_preserves_old_sources_and_initializes_coverage_clock() {
    if database_url().is_none() {
        return;
    }
    with_scratch_database(|pool| async move {
        sqlx::migrate::Migrator {
            migrations: std::borrow::Cow::Owned(vane_db::MIGRATOR.iter().filter(|m| m.version < 14).cloned().collect()),
            ignore_missing: false, locking: true, no_tx: false,
        }.run(&pool).await.unwrap();
        let a = legacy_account(&pool, &key()).await;
        let b = legacy_account(&pool, &key()).await;
        for (id, complete) in [(a.id(), true), (b.id(), false)] {
            sqlx::query("INSERT INTO account_event_sources(account_id,cookie_enc,created_at,last_success_at) VALUES($1,$2,NOW()-INTERVAL '48 hours',CASE WHEN $3 THEN NOW()-INTERVAL '25 hours' ELSE NULL END)")
                .bind(id.as_uuid()).bind(b"preserved-envelope".as_slice()).bind(complete).execute(&pool).await.unwrap();
        }
        migrate(&pool).await.unwrap();
        migrate(&pool).await.unwrap();
        assert_eq!(events::mark_coverage_gaps(&pool).await.unwrap(), 2);
        for id in [a.id(), b.id()] {
            let s = events::source(&pool, id).await.unwrap().unwrap();
            assert_eq!(s.cookie_enc, b"preserved-envelope");
            assert_eq!(s.generation, 1);
            assert!(s.enabled && s.coverage_gap);
        }
    }).await;
}
