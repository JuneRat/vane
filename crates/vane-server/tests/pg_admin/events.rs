use super::*;
use vane_core::crypto::RowAad;
use vane_db::repos::events;
use vane_drivers::drive115::web::WebCookie;
use vane_library::enums::EventIssue;
use vane_server::{App, events::EventService};

pub(super) use crate::common::with_database as with_event_database;

async fn wait_background_runs(app: &Arc<App>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let ids: Vec<uuid::Uuid>=sqlx::query_scalar("SELECT id FROM library_requests WHERE source='event_batch' AND status IN ('waiting','running')").fetch_all(&app.pool).await.unwrap();
            for id in &ids { vane_server::library::dispatch_for_test(app,*id).await.unwrap(); }
            if ids.is_empty() && app.runs.active()==0 { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore]
async fn slow_event_poll_does_not_delay_another_accounts_observation() {
    with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_flow_for(wire, "42"))).await;
        let slow = create_account(&fx.app, "slow-poll").await;
        let fast = fx.insert_account("fast-poll").await;
        for (account, cookie, delay) in [
            (slow, "UID=42_A1; CID=slow; SEID=s; KID=k", Duration::from_secs(5)),
            (fast, "UID=42_A1; CID=fast; SEID=s; KID=k", Duration::ZERO),
        ] {
            let encrypted = fx.app.key.seal(cookie.as_bytes(), &RowAad::EventCookie(account)).unwrap();
            events::save_cookie(&pool, account, &encrypted).await.unwrap();
            Mock::given(path("/android/behavior/detail"))
                .and(wiremock::matchers::header(
                    "cookie",
                    WebCookie::new(cookie).unwrap().secret().expose(),
                ))
                .respond_with(ResponseTemplate::new(200)
                    .set_delay(delay)
                    .set_body_json(serde_json::json!({"state":true,"data":{"list":[]}})))
                .expect(1)
                .mount(&wire).await;
        }
        // Ensure a serial worker would start with the slow source.
        sqlx::query("UPDATE account_event_sources SET next_poll_at=NOW()-INTERVAL '1 minute' WHERE account_id=$1")
            .bind(slow.as_uuid()).execute(&pool).await.unwrap();
        let app = fx.app.clone();
        let tick = tokio::spawn(async move { app.events.tick(&app).await });
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if events::source(&pool, fast).await.unwrap().unwrap().last_success_at.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert!(events::source(&pool, slow).await.unwrap().unwrap().last_success_at.is_none());
        tick.await.unwrap().unwrap();
        wire.verify().await;
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn slow_event_sync_runs_in_background_and_releases_the_account_lock() {
    with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_flow_for(wire, "42"))).await;
        vane_server::library::suspend_for_test(&fx.app).await;
        let account = create_account(&fx.app, "slow-sync").await;
        sqlx::query("UPDATE accounts SET quota_config=quota_config || $2 WHERE id=$1")
            .bind(account.as_uuid())
            .bind(serde_json::json!({"list_qps":100.0}))
            .execute(&pool)
            .await
            .unwrap();
        let (task, _) = create_task(&fx.app, account, format!("{}/slow-sync", fx.root()), None).await;
        let cookie = fx.app.key.seal(b"UID=42_A1; CID=c; SEID=s; KID=k", &RowAad::EventCookie(account)).unwrap();
        events::save_cookie(&pool, account, &cookie).await.unwrap();
        let stamp = time::OffsetDateTime::now_utc().unix_timestamp();
        Mock::given(path("/android/behavior/detail"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":true,"data":{"list":[{"id":"101","type":24,"file_id":"101","parent_id":"0","file_category":1,"file_name":"Slow.mkv","update_time":stamp}]}})))
            .expect(1).mount(&wire).await;
        Mock::given(path("/files/get_info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":true,"data":[{"fid":"101","cid":"0","n":"Slow.mkv"}]})))
            .expect(1).mount(&wire).await;
        set_listing(&fx.storage, vec![sfile("101", "Slow.mkv", 700 * 1024 * 1024, "slow-pick")]);
        fx.app.events.tick(&fx.app).await.unwrap();
        sqlx::query("UPDATE task_event_jobs SET observed_at=NOW()-INTERVAL '16 seconds' WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        let first = fx.app.engine.capacity.try_acquire().unwrap();
        let second = fx.app.engine.capacity.try_acquire().unwrap();
        fx.app.events.tick(&fx.app).await.unwrap();
        assert_eq!(events::counts(&pool, account).await.unwrap(), (1, 0));
        assert!(sync_runs::list_for_task(&pool, task, 10).await.unwrap().is_empty());
        let pending: (bool, bool, Option<String>) = sqlx::query_as("SELECT pending,needs_review,issue_code FROM task_event_jobs WHERE task_id=$1")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(pending, (true, false, None));
        let request: uuid::Uuid=sqlx::query_scalar("SELECT id FROM library_requests WHERE task_id=$1 AND source='event_batch'").bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        vane_server::library::dispatch_for_test(&fx.app,request).await.unwrap();
        drop(first);
        drop(second);
        sqlx::query("UPDATE task_event_jobs SET next_attempt_at=NOW() WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        set_listing_delay(&fx.storage, Duration::from_secs(3));
        tokio::time::timeout(Duration::from_secs(1), fx.app.events.tick(&fx.app)).await.unwrap().unwrap();
        vane_server::library::dispatch_for_test(&fx.app,request).await.unwrap();
        assert_eq!(fx.app.runs.active(), 1);
        let guard = fx.app.locks.try_acquire(LockDomain::AccountEvents, account.as_uuid()).await.unwrap().unwrap();
        guard.unlock().await.unwrap();
        let runs = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, SyncRunStatus::Running.as_str());
        // Another observation pass must neither wait for nor duplicate the batch.
        tokio::time::timeout(Duration::from_secs(1), fx.app.events.tick(&fx.app)).await.unwrap().unwrap();
        wait_background_runs(&fx.app).await;
        let runs = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, SyncRunStatus::Completed.as_str());
        assert_eq!(events::counts(&pool, account).await.unwrap(), (0, 0));
        wire.verify().await;
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn manual_full_requires_explicit_directory_and_rejects_automatic_root_routes() {
    with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = create_account(&fx.app, &format!("scope-{}", fx.tag)).await;
        let (task, id) = create_task(&fx.app, account, format!("{}/scope", fx.root()), None).await;
        let uri = format!("/api/v1/sync-tasks/{id}/run");
        for body in [
            None,
            Some(serde_json::json!({"mode":"FULL"})),
            Some(serde_json::json!({"mode":"FULL","directory":""})),
            Some(serde_json::json!({"directory":"../outside"})),
            Some(serde_json::json!({"mode":"EVENT","directory":"/"})),
        ] {
            assert_eq!(
                admin_call(fx.app.clone(), "POST", &uri, Some(TOKEN), body)
                    .await
                    .0,
                400
            );
        }
        assert!(
            sync_runs::list_for_task(&pool, task, 5)
                .await
                .unwrap()
                .is_empty()
        );
        let (code, body) = admin_call(
            fx.app.clone(),
            "POST",
            &uri,
            Some(TOKEN),
            Some(serde_json::json!({"mode":"FULL","directory":"/"})),
        )
        .await;
        assert_eq!(code, 202, "{body}");
        wait_runs(&pool, task, 1).await;
        let r = sync_runs::list_for_task(&pool, task, 1)
            .await
            .unwrap()
            .remove(0);
        assert_eq!(r.scope_path.as_deref(), Some(""));
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn event_authorization_checks_account_identity_encrypts_and_never_exposes_cookie() {
    with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_flow_for(wire, "42"))).await;
        let app = &fx.app;
        let account = create_account(app, &format!("events-{}", fx.tag)).await;
        Mock::given(path("/open/user/info"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"state":1,"data":{"user_id":"42"}})),
            )
            .mount(&wire)
            .await;
        Mock::given(path("/android/behavior/detail"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"state":true,"data":{"list":[]}})),
            )
            .mount(&wire)
            .await;
        let uri = format!("/api/v1/accounts/{account}/events");
        let raw = "UID=42_A1; CID=private-c; SEID=private-s; KID=private-k";
        assert_eq!(
            admin_call(
                app.clone(),
                "PUT",
                &uri,
                None,
                Some(serde_json::json!({"cookie":raw}))
            )
            .await
            .0,
            401
        );
        let (code, body) = admin_call(
            app.clone(),
            "PUT",
            &uri,
            Some(TOKEN),
            Some(serde_json::json!({"cookie":raw.replace("42_A1","43_A1")})),
        )
        .await;
        assert_eq!(code, 400, "{body}");
        assert!(events::source(&pool, account).await.unwrap().is_none());
        let (code, body) = admin_call(
            app.clone(),
            "PUT",
            &uri,
            Some(TOKEN),
            Some(serde_json::json!({"cookie":raw})),
        )
        .await;
        assert_eq!(code, 200, "{body}");
        assert!(!body.to_string().contains("private"));
        let stored = events::source(&pool, account).await.unwrap().unwrap();
        assert!(!stored.cookie_enc.windows(7).any(|w| w == b"private"));
        assert!(
            app.key
                .open(&stored.cookie_enc, &RowAad::Account(account))
                .is_err()
        );
        assert!(
            app.key
                .open(&stored.cookie_enc, &RowAad::EventCookie(account))
                .is_ok()
        );
        app.events.tick(app).await.unwrap();
        let stored = events::source(&pool, account).await.unwrap().unwrap();
        assert!(stored.last_success_at.is_some());
        events::poll_failed(&pool, account, stored.generation, EventIssue::Auth)
            .await
            .unwrap();
        let (code, status) = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(code, 200);
        assert_eq!(status["enabled"], false);
        assert_eq!(status["issue_code"], "AUTH_REQUIRED");
        assert!(!status.to_string().contains("private"));
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn event_window_expiry_skips_only_confirmed_rolloff() {
    use serde_json::json;
    with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_flow_for(wire, "42"))).await;
        let account = create_account(&fx.app, "rolloff").await;
        let (task, _) = create_task(&fx.app, account, format!("{}/rolloff", fx.root()), None).await;
        let encrypted = fx.app.key.seal(b"UID=42_A1; CID=fixture; SEID=s; KID=k", &RowAad::EventCookie(account)).unwrap();
        events::save_cookie(&pool, account, &encrypted).await.unwrap();
        Mock::given(path("/android/behavior/detail"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"data":{"list":[]}})))
            .expect(2)
            .mount(&wire).await;
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let deleted = |id: &str, updated: String| json!({"id":id,"kind":22,"file_id":id,
            "is_dir":false,"name":"sidecar.nfo","parent_id":"0","updated":updated});
        let expired = deleted("100",(now-86500).to_string());
        let previous = json!([deleted("101",(now-300).to_string()),expired,deleted("102","unknown".into())]);
        for gap in [false,true] {
            sqlx::query("UPDATE account_event_sources SET next_poll_at=now(),last_success_at=now()-interval '3 minutes',snapshot=$1,coverage_gap=$2 WHERE account_id=$3")
                .bind(&previous).bind(gap).bind(account.as_uuid()).execute(&pool).await.unwrap();
            fx.app.events.tick(&fx.app).await.unwrap();
            let mut jobs:Vec<_>=events::jobs(&pool,task).await.unwrap().into_iter().map(|j|j.file_id).collect();
            jobs.sort();
            if gap {
                assert_eq!(jobs,["100","101","102"]);
            } else {
                assert_eq!(jobs,["101","102"]);
            }
            let source=events::source(&pool,account).await.unwrap().unwrap();
            assert_eq!(source.snapshot,json!([]));
            assert_eq!(source.coverage_gap,gap);
        }
        wire.verify().await;
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_worker_ingests_and_renames_from_current_state_without_full_scanning() {
    with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_flow_for(wire, "42"))).await;
        let account = create_account(&fx.app, &format!("worker-{}", fx.tag)).await;
        let (task, _) = create_task(&fx.app, account, format!("{}/worker", fx.root()), None).await;
        let cookie = b"UID=42_A1; CID=private-c; SEID=private-s; KID=private-k";
        let encrypted = fx
            .app
            .key
            .seal(cookie, &RowAad::EventCookie(account))
            .unwrap();
        events::save_cookie(&pool, account, &encrypted)
            .await
            .unwrap();
        let stamp = time::OffsetDateTime::now_utc().unix_timestamp();
        for name in ["Old.mkv", "New.mkv"] {
            wire.reset().await;
            Mock::given(path("/android/behavior/detail")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":true,"data":{"list":[{"id":"9223372036854775800","type":24,"file_id":"101","parent_id":"0","file_category":1,"file_name":name,"update_time":stamp}]}}))).mount(&wire).await;
            Mock::given(path("/files/get_info"))
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"state":true,"data":[{"fid":"101","cid":"0","n":name}]}),
                ))
                .mount(&wire)
                .await;
            set_listing(
                &fx.storage,
                vec![sfile("101", name, 700 * 1024 * 1024, "event-pick")],
            );
            sqlx::query("UPDATE account_event_sources SET next_poll_at=NOW() WHERE account_id=$1")
                .bind(account.as_uuid())
                .execute(&pool)
                .await
                .unwrap();
            fx.app.events.tick(&fx.app).await.unwrap();
            assert_eq!(events::counts(&pool, account).await.unwrap(), (1, 0));
            sqlx::query(
                "UPDATE task_event_jobs SET observed_at=NOW()-INTERVAL '16 seconds' WHERE task_id=$1",
            )
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
            fx.app.events.tick(&fx.app).await.unwrap();
            wait_background_runs(&fx.app).await;
            let row = vane_db::repos::media_files::get_by_file_id(&pool, task, "101")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.remote_rel_path(), name);
            assert_eq!(events::counts(&pool, account).await.unwrap(), (0, 0));
        }
        // A successful re-list of the known root must not enqueue a second
        // immediate directory reconciliation or grant deletion coverage.
        assert!(!sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT FROM library_coverage WHERE task_id=$1 AND event_hint)")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
        let runs = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().all(|r| r.mode == "EVENT"));
        assert!(fx.storage.flat_calls.lock().unwrap().is_empty());
        // An unchanged snapshot does not enqueue another run.
        sqlx::query("UPDATE account_event_sources SET next_poll_at=NOW() WHERE account_id=$1")
            .bind(account.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        fx.app.events.tick(&fx.app).await.unwrap();
        assert_eq!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .len(),
            2
        );
        events::set_enabled(&pool, account, false).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn scheduler_polls_and_admits_a_new_batch_before_the_next_maintenance_tick() {
    with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_flow_for(wire, "42"))).await;
        let account = create_account(&fx.app, "deadline").await;
        let (task, _) =
            create_task(&fx.app, account, format!("{}/deadline", fx.root()), None).await;
        let cookie = fx
            .app
            .key
            .seal(
                b"UID=42_A1; CID=c; SEID=s; KID=k",
                &RowAad::EventCookie(account),
            )
            .unwrap();
        events::save_cookie(&pool, account, &cookie).await.unwrap();
        let stamp = time::OffsetDateTime::now_utc().unix_timestamp();
        Mock::given(path("/android/behavior/detail"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "state":true,"data":{"list":[{"id":"101","type":2,"file_id":"101","parent_id":"0",
                "file_category":1,"file_name":"Film.mkv","update_time":stamp}]}
            })))
            .expect(1)
            .mount(&wire)
            .await;
        Mock::given(path("/files/get_info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "state":true,"data":[{"fid":"101","cid":"0","n":"Film.mkv"}]
            })))
            .expect(1)
            .mount(&wire)
            .await;
        set_listing(
            &fx.storage,
            vec![sfile("101", "Film.mkv", 700 * 1024 * 1024, "film-pick")],
        );
        sqlx::query("UPDATE account_event_sources SET next_poll_at=now()+interval '1 second'")
            .execute(&pool)
            .await
            .unwrap();
        let (stop, rx) = tokio::sync::watch::channel(false);
        let handle = vane_server::Scheduler::spawn(fx.app.clone(), Default::default(), rx);
        let elapsed = tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                if let Some(seconds) = sqlx::query_scalar::<_, f64>(
                    "SELECT extract(epoch from (q.created_at-j.observed_at))::float8
                    FROM task_event_jobs j JOIN library_requests q ON q.task_id=j.task_id
                    WHERE j.task_id=$1 AND q.source='event_batch'",
                )
                .bind(task.as_uuid())
                .fetch_optional(&pool)
                .await
                .unwrap()
                {
                    break seconds;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await;
        stop.send(true).unwrap();
        handle.await.unwrap();
        assert!(elapsed.unwrap() >= 15.0);
        wait_background_runs(&fx.app).await;
        assert_eq!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .len(),
            1
        );
        vane_db::repos::recovery::pause(&pool).await.unwrap();
        assert!(!events::schedule(&pool).await.unwrap().0);
        wire.verify().await;
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn event_worker_batches_sibling_files_and_exposes_scoped_metrics() {
    with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_flow_for(wire, "42"))).await;
        let account = create_account(&fx.app, &format!("batch-{}", fx.tag)).await;
        let (task, _) = create_task(&fx.app, account, format!("{}/batch", fx.root()), None).await;
        let cookie = fx
            .app
            .key
            .seal(
                b"UID=42_A1; CID=private-c; SEID=private-s; KID=private-k",
                &RowAad::EventCookie(account),
            )
            .unwrap();
        events::save_cookie(&pool, account, &cookie).await.unwrap();
        let stamp = time::OffsetDateTime::now_utc().unix_timestamp();
        let ids = ["101", "102", "103"];
        let hints: Vec<_> = ids.iter().map(|id|serde_json::json!({"id":id,"type":24,"file_id":id,"parent_id":"0","file_category":1,"file_name":format!("{id}.mkv"),"update_time":stamp})).collect();
        Mock::given(path("/android/behavior/detail"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"state":true,"data":{"list":hints}})),
            )
            .mount(&wire)
            .await;
        for id in ids {
            Mock::given(path("/files/get_info")).and(wiremock::matchers::query_param("file_id",id))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":true,"data":[{"fid":id,"cid":"0","n":format!("{id}.mkv")}]}))).expect(1).mount(&wire).await;
        }
        set_listing(
            &fx.storage,
            ids.iter()
                .map(|id| sfile(id, &format!("{id}.mkv"), 700 * 1024 * 1024, "batch-pick"))
                .collect(),
        );
        fx.app.events.tick(&fx.app).await.unwrap();
        assert!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .is_empty()
        );
        let uri = format!("/api/v1/sync-tasks/{task}/events");
        let (_, queued) = admin_call(fx.app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(queued["metrics"]["pending"], "3");
        assert!(queued["metrics"]["oldest_pending_at"].is_string());
        // A continuously changing directory still has a maximum merge window.
        sqlx::query("UPDATE task_event_jobs SET pending_since=NOW()-interval '115 seconds' WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert!(events::schedule(&pool).await.unwrap().1.unwrap() <= Duration::from_secs(5));
        sqlx::query("UPDATE task_event_jobs SET next_attempt_at=NOW()+interval '40 seconds' WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert!(events::schedule(&pool).await.unwrap().1.unwrap() > Duration::from_secs(30));
        assert!(events::due_jobs(&pool,account).await.unwrap().is_empty());
        sqlx::query(
            "UPDATE task_event_jobs SET pending_since=NOW()-INTERVAL '16 seconds',observed_at=NOW()-INTERVAL '16 seconds',next_attempt_at=NOW() WHERE task_id=$1",
        )
        .bind(task.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let priority=vane_server::organizer_execution::hold_priority_for_test(&fx.app,account);
        fx.app.events.tick(&fx.app).await.unwrap();
        assert_eq!(events::counts(&pool,account).await.unwrap(),(3,0));
        assert!(!wire.received_requests().await.unwrap().iter().any(|r|r.url.path()=="/files/get_info"));
        assert!(sync_runs::list_for_task(&pool, task, 10).await.unwrap().is_empty());
        drop(priority);
        fx.app.events.tick(&fx.app).await.unwrap();
        wait_background_runs(&fx.app).await;
        let runs = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].mode, "EVENT");
        assert_eq!(runs[0].stats["event_hints"], 3);
        assert_eq!(runs[0].stats["event_merged"], 2);
        assert_eq!(runs[0].stats["directory_requests"], 1);
        assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), 1);
        assert_eq!(events::counts(&pool, account).await.unwrap(), (0, 0));
        let associations: Vec<uuid::Uuid> =
            sqlx::query_scalar("SELECT last_run_id FROM task_event_jobs WHERE task_id=$1")
                .bind(task.as_uuid())
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(associations, vec![runs[0].id; 3]);
        for endpoint in [&uri, &format!("/api/v1/accounts/{account}/events")] {
            let (code, body) = admin_call(fx.app.clone(), "GET", endpoint, Some(TOKEN), None).await;
            assert_eq!(code, 200);
            let m = &body["metrics"];
            assert_eq!(m["pending"], "0");
            assert!(m["oldest_pending_at"].is_null());
            assert_eq!(m["directory_requests"], "1");
            assert_eq!(m["merged_reconciliations"], "2");
            assert_eq!(m["batches"], "1");
            assert_eq!(m["quiet_seconds"], 15);
            assert_eq!(m["max_wait_seconds"], 120);
        }
        let sibling = vane_library::entity::SyncTask::create(
            &format!("sibling-{}", fx.tag),
            account,
            vane_core::ids::FileId::new("1").unwrap(),
            "/sibling",
            &format!("{}/sibling", fx.root()),
            &[],
            240,
        )
        .unwrap();
        sync_tasks::insert(&pool, &sibling).await.unwrap();
        let (_, body) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/sync-tasks/{}/events", sibling.id()),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(body["metrics"]["directory_requests"], "0");
        let other = fx.insert_account(&format!("other-{}", fx.tag)).await;
        let (_, body) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/accounts/{other}/events"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(body["metrics"]["batches"], "0");
        // Large cumulative counters keep their full precision over the JSON boundary.
        sqlx::query("UPDATE sync_runs SET stats=stats||$2::jsonb WHERE id=$1")
            .bind(runs[0].id)
            .bind(serde_json::json!({"directory_requests":9007199254740993_u64}))
            .execute(&pool)
            .await
            .unwrap();
        let (_, body) = admin_call(fx.app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(body["metrics"]["directory_requests"], "9007199254740993");
        assert!(fx.storage.flat_calls.lock().unwrap().is_empty());
        events::set_enabled(&pool, account, false).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn restarted_event_service_settles_an_explicitly_resumed_legacy_batch() {
    with_event_database(|pool| async move {
        let (fx, _wire) = fixture_with(&pool, |wire| Box::pin(mount_flow_for(wire, "42"))).await;
        let account = create_account(&fx.app, &format!("reap-{}", fx.tag)).await;
        let (task, _) = create_task(&fx.app, account, format!("{}/reap", fx.root()), None).await;
        let cookie = fx
            .app
            .key
            .seal(
                b"UID=42_A1; CID=private-c; SEID=private-s; KID=private-k",
                &RowAad::EventCookie(account),
            )
            .unwrap();
        events::save_cookie(&pool, account, &cookie).await.unwrap();
        events::commit_snapshot(
            &pool,
            account,
            1,
            &serde_json::json!([]),
            &[(
                "101".into(),
                serde_json::json!({"file_id":"101","parent_id":"0","is_dir":false}),
            )],
        )
        .await
        .unwrap();
        let job = events::jobs(&pool, task).await.unwrap().remove(0);
        let reserved = fx
            .app
            .engine
            .reserve_event_fixture(
                task,
                vane_library::events::EventBatch::single(vane_library::events::EventRequest {
                    directory_id: "0".into(),
                    recursive: false}),
            )
            .await
            .unwrap();
        let run_id = reserved.run_id().unwrap();
        events::attach_batch(
            &pool,
            run_id.as_uuid(),
            &[events::BatchLink {
                job_id: job.id,
                generation: job.generation,
                directory_id: "0".into(),
                requires_review: false,
                known: false}],
        )
        .await
        .unwrap();
        drop(reserved); // Simulate process loss after durable admission.
        vane_library_adapter::reconcile_startup(&pool, &vane_db::PgLockManager::new(&pool), "test restart")
            .await
            .unwrap();
        let out = fx
            .app
            .engine
            .run_task(
                task,
                vane_library_adapter::RunOptions {
                    mode: SyncRunMode::Incremental,
                    ..vane_library_adapter::RunOptions::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(out.report().run_id, run_id);
        assert_eq!(out.report().status, SyncRunStatus::Completed);
        assert_eq!(events::counts(&pool, account).await.unwrap(), (1, 0));
        // No new polling/current-object HTTP is due: a fresh worker uses only saved results.
        sqlx::query(
            "UPDATE account_event_sources SET next_poll_at=NOW()+INTERVAL '1 hour' WHERE account_id=$1",
        )
        .bind(account.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let restarted = EventService::default();
        restarted.tick(&fx.app).await.unwrap();
        assert_eq!(events::counts(&pool, account).await.unwrap(), (0, 0));
        assert_eq!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .len(),
            1
        );
        events::set_enabled(&pool, account, false).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn event_qr_poll_reads_memory_concurrently_while_upstream_is_slow() {
    with_event_database(|pool| async move {
        let (fx,wire)=fixture_with(&pool,|w|Box::pin(mount_flow_for(w, "42"))).await;
        let account=create_account(&fx.app,&format!("qr-{}",fx.tag)).await;
        wire.reset().await;
        Mock::given(path("/api/1.0/web/1.0/token/")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":1,"data":{"uid":"opaque","time":123,"sign":"private-sign","qrcode":"login-content"}}))).mount(&wire).await;
        Mock::given(path("/get/status/")).respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)).set_body_json(serde_json::json!({"state":1,"data":{"status":1}}))).mount(&wire).await;
        let start=format!("/api/v1/accounts/{account}/events/qr");
        let (code,body)=admin_call(fx.app.clone(),"POST",&start,Some(TOKEN),None).await;assert_eq!(code,200,"{body}");
        let poll=format!("{start}/{}",body["session_id"].as_str().unwrap());
        let (a,b)=tokio::time::timeout(Duration::from_secs(1),async {tokio::join!(admin_call(fx.app.clone(),"POST",&poll,Some(TOKEN),None),admin_call(fx.app.clone(),"POST",&poll,Some(TOKEN),None))}).await.unwrap();
        assert_eq!(a.0,200);assert_eq!(b.0,200);assert_eq!(a.1["status"],"pending");
        assert!(!a.1.to_string().contains("private-sign"));
        fx.app.runs.drain(Duration::from_millis(20)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_cookie_validation_does_not_hold_account_lock_across_http() {
    with_event_database(|pool|async move {
        let (fx,wire)=fixture_with(&pool,|w|Box::pin(mount_flow_for(w, "42"))).await;
        let account=create_account(&fx.app,&format!("unlocked-{}",fx.tag)).await;
        Mock::given(path("/open/user/info")).respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(500)).set_body_json(serde_json::json!({"state":1,"data":{"user_id":"42"}}))).mount(&wire).await;
        Mock::given(path("/android/behavior/detail")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":true,"data":{"list":[]}}))).mount(&wire).await;
        let app=fx.app.clone();let write=tokio::spawn(async move {admin_call(app,"PUT",&format!("/api/v1/accounts/{account}/events"),Some(TOKEN),Some(serde_json::json!({"cookie":"UID=42_A1; CID=private-c; SEID=private-s; KID=private-k"}))).await});
        assert!(until(||async {wire.received_requests().await.unwrap().iter().filter(|r|r.url.path()=="/open/user/info").count() >= 2},Duration::from_secs(2)).await);
        let guard=PgAdvisoryLockGuard::try_acquire(&pool,LockDomain::AccountEvents,account.as_uuid()).await.unwrap().expect("probe must not hold event lock");
        guard.unlock().await.unwrap();assert_eq!(write.await.unwrap().0,200);
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_qr_failure_exposes_safe_identity_reason_and_new_session_clears_it() {
    with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_flow_for(w, "42"))).await;
        let account = create_account(&fx.app, &format!("qr-error-{}", fx.tag)).await;
        wire.reset().await;
        Mock::given(path("/api/1.0/web/1.0/token/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":1,"data":{"uid":"opaque","time":123,"sign":"private-sign","qrcode":"login-content"}})))
            .mount(&wire).await;
        Mock::given(path("/get/status/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":1,"data":{"status":2}})))
            .mount(&wire).await;
        Mock::given(path("/app/1.0/alipaymini/1.0/login/qrcode/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":1,"data":{"cookie":{"UID":"43_A1","CID":"private-c","SEID":"private-s","KID":"private-k"}}})))
            .mount(&wire).await;
        Mock::given(path("/open/user/info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":1,"data":{"user_id":"42"}})))
            .mount(&wire).await;
        let start = format!("/api/v1/accounts/{account}/events/qr");
        let (code, body) = admin_call(fx.app.clone(), "POST", &start, Some(TOKEN), None).await;
        assert_eq!(code, 200, "{body}");
        let poll = format!("{start}/{}", body["session_id"].as_str().unwrap());
        assert!(until(|| async {
            admin_call(fx.app.clone(), "POST", &poll, Some(TOKEN), None).await.1["status"] == "failed"
        }, Duration::from_secs(3)).await);
        let (code, failed) = admin_call(fx.app.clone(), "POST", &poll, Some(TOKEN), None).await;
        assert_eq!(code, 200);
        assert_eq!(failed["error"], "扫码账号与当前 OpenAPI 账号不一致");
        assert!(!failed.to_string().contains("private"));
        assert!(!failed.to_string().contains("43_A1"));
        assert!(events::source(&pool, account).await.unwrap().is_none());
        // A replacement QR session starts clean, even after a terminal failure.
        Mock::given(path("/get/status/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":1,"data":{"status":0}})))
            .with_priority(1).mount(&wire).await;
        let (_, next) = admin_call(fx.app.clone(), "POST", &start, Some(TOKEN), None).await;
        let next_poll = format!("{start}/{}", next["session_id"].as_str().unwrap());
        let (_, pending) = admin_call(fx.app.clone(), "POST", &next_poll, Some(TOKEN), None).await;
        assert_eq!(pending["status"], "pending");
        assert!(pending["error"].is_null());
        assert_eq!(admin_call(fx.app.clone(), "POST", &poll, Some(TOKEN), None).await.0, 404);
        wire.reset().await;
        Mock::given(path("/api/1.0/web/1.0/token/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":1,"data":{"uid":"opaque","time":123,"sign":"private-sign","qrcode":"login-content"}})))
            .mount(&wire).await;
        Mock::given(path("/get/status/")).respond_with(ResponseTemplate::new(429)).expect(1).mount(&wire).await;
        let (_, limited) = admin_call(fx.app.clone(), "POST", &start, Some(TOKEN), None).await;
        let poll = format!("{start}/{}", limited["session_id"].as_str().unwrap());
        assert!(until(|| async {
            let (_, view) = admin_call(fx.app.clone(), "POST", &poll, Some(TOKEN), None).await;
            view["status"] == "failed" && view["error"] == "事件接口暂时限流，请稍后重新扫码"
        }, Duration::from_secs(2)).await);
        fx.app.runs.drain(Duration::from_millis(20)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn settled_review_preserves_evidence_without_blocking_later_events() {
    use vane_db::repos::library_requests as requests;
    use vane_library::{
        Issue, State,
        events::{Batch, Member, Store},
    };
    with_event_database(|pool| async move {
        let (fx, _wire) = fixture_with(&pool, |w| Box::pin(mount_flow_for(w, "42"))).await;
        let account = create_account(&fx.app, &format!("review-{}", fx.tag)).await;
        let (task, _) = create_task(&fx.app, account, format!("{}/review", fx.root()), None).await;
        events::save_cookie(&pool, account, b"fixture")
            .await
            .unwrap();
        let (binding, _) = requests::binding(
            &pool,
            task.as_uuid(),
            vane_server::library::revision_for_test(&fx.app),
        )
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO cloud_dirs(task_id,dir_id,remote_rel_path,last_seen_run_seq)
            VALUES($1,'10','Movie',0) ON CONFLICT DO NOTHING",
        )
        .bind(task.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let store = requests::PgStore(pool.clone());
        for (index, file) in ["101", "101", "102"].into_iter().enumerate() {
            let hint = serde_json::json!({"file_id":file,"parent_id":"0","is_dir":false});
            events::commit_snapshot(
                &pool,
                account,
                1,
                &serde_json::json!([hint]),
                &[(file.into(), hint)],
            )
            .await
            .unwrap();
            sqlx::query("UPDATE task_event_jobs SET observed_at=now()-interval '20 seconds'")
                .execute(&pool)
                .await
                .unwrap();
            let jobs = events::due_jobs(&pool, account).await.unwrap();
            if index == 1 {
                assert_eq!(events::counts(&pool, account).await.unwrap(), (0, 1));
                assert!(jobs.is_empty());
                continue;
            }
            assert_eq!(jobs.len(), 1);
            let j = &jobs[0];
            let m = Member::new(
                j.id,
                j.generation,
                file.into(),
                "10".into(),
                false,
                file == "101",
                false,
            )
            .unwrap();
            let request = store
                .accept_events(&binding, &Batch::new(1, vec![m]).unwrap())
                .await
                .unwrap();
            assert!(events::due_jobs(&pool, account).await.unwrap().is_empty());
            if file == "101" {
                requests::update(
                    &pool,
                    request.id(),
                    State::NeedsReview,
                    Some(Issue::Incomplete),
                )
                .await
                .unwrap();
            }
        }
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT event_hint FROM library_coverage WHERE task_id=$1 AND directory_id='10'"
            )
            .bind(task.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap()
        );
        assert_eq!(events::counts(&pool, account).await.unwrap(), (1, 1));
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM library_requests WHERE status='needs_review'"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            1
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
