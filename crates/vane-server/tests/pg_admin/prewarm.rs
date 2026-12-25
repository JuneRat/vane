use super::*;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use vane_db::repos::{media_files, prewarm};
use vane_media::prewarm::{
    CommandError, ManualRequest, PrewarmCommandStore, PrewarmWorkStore, WorkMode,
};
use vane_server::prewarm as worker;
#[path = "prewarm_jobs.rs"]
mod jobs_cases;

async fn due(pool: &PgPool, id: TaskId) {
    sqlx::query("UPDATE task_prewarm SET next_run_at=NOW()-interval '1 second',auto_next_at=NULL WHERE task_id=$1")
        .bind(id.as_uuid())
        .execute(pool)
        .await
        .unwrap();
}
async fn setup_task(fx: &Fixture) -> (TaskId, String) {
    let app = &fx.app;
    let account = fx.insert_account(&format!("prewarm-{}", fx.tag)).await;
    let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
    let uri = format!("/api/v1/sync-tasks/{id}/prewarm");
    (task, uri)
}

async fn setup(fx: &Fixture) -> (TaskId, String) {
    let (task, uri) = setup_task(fx).await;
    let app = &fx.app;
    set_listing(
        &fx.storage,
        vec![sfile("7001", "A.mkv", 100 * 1024 * 1024, "pca")],
    );
    // Prewarm tests seed media through the engine; manual-request retention has separate coverage.
    app.engine
        .run_scoped_full(task, "", vane_library_adapter::RunOptions::default())
        .await
        .unwrap();
    wait_runs(&app.pool, task, 1).await;
    (task, uri)
}
async fn settings(app: &Arc<vane_server::App>, uri: &str, max: u32) {
    let (code, body) = admin_call(
        app.clone(),
        "PUT",
        uri,
        Some(TOKEN),
        Some(json!({"enabled":true,"cron_expr":"* * * * * *","interval_secs":10,"max_items":max})),
    )
    .await;
    assert_eq!(code, 200, "{body}");
}
async fn bind(app: &Arc<vane_server::App>, task: TaskId, up: &MockServer, kind: &str) {
    let (code,server)=admin_call(app.clone(),"POST","/api/v1/media-servers",Some(TOKEN),Some(json!({"name":format!("{kind}-{}",uuid::Uuid::now_v7()),"server_kind":kind,"upstream_url":up.uri(),"api_key":"prewarm-secret","route_host":format!("{}.test",uuid::Uuid::now_v7())}))).await;
    assert_eq!(code, 201, "{server}");
    let (code, body) = admin_call(
        app.clone(),
        "PUT",
        &format!("/api/v1/sync-tasks/{task}/servers"),
        Some(TOKEN),
        Some(json!([{"media_server_id":server["id"],"library_id":"lib1"}])),
    )
    .await;
    assert_eq!(code, 200, "{body}");
}
fn item(root: &str, ready: bool) -> Value {
    json!({"Id":"item1","Path":format!("{root}/lib/A.strm"),"MediaSources":[{"Id":"source1","RunTimeTicks":600000000,"Path":std::fs::read_to_string(format!("{root}/lib/A.strm")).unwrap(),"MediaStreams":if ready {json!([{"Type":"Video","Codec":"h264","Width":640,"Height":360},{"Type":"Audio","Codec":"aac","Channels":2,"SampleRate":48000}])} else {json!([])}}]})
}
async fn fake_server(
    up: &MockServer,
    root: String,
    prefix: &str,
    delay: Duration,
) -> Arc<AtomicBool> {
    let warmed = Arc::new(AtomicBool::new(false));
    let flag = warmed.clone();
    let kind = if prefix == "/emby" {
        vane_media::ServerKind::Emby
    } else {
        vane_media::ServerKind::Jellyfin
    };
    let (auth_name, auth_value) = vane_media::http::auth_header(kind, "prewarm-secret").unwrap();
    Mock::given(method("GET"))
        .and(path(format!("{prefix}/Items")))
        .and(wiremock::matchers::header(auth_name, auth_value.as_str()))
        .respond_with(move |req: &wiremock::Request| {
            let query = req
                .url
                .query_pairs()
                .collect::<std::collections::HashMap<_, _>>();
            let idx = query
                .get("StartIndex")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(2);
            let data = match idx {
                0 => item(&root, true),
                1 => {
                    let mut v = item(&root, false);
                    v["Path"] = json!("/unmanaged/A.strm");
                    v
                }
                2 => item(&root, flag.load(Ordering::SeqCst)),
                _ => return ResponseTemplate::new(200).set_body_json(json!({"Items":[]})),
            };
            ResponseTemplate::new(200).set_body_json(json!({"Items":[data]}))
        })
        .mount(up)
        .await;
    let flag = warmed.clone();
    Mock::given(method("POST"))
        .and(path(format!("{prefix}/Items/item1/PlaybackInfo")))
        .and(wiremock::matchers::header(auth_name, auth_value.as_str()))
        .and(wiremock::matchers::body_json(
            json!({"MediaSourceId":"source1"}),
        ))
        .respond_with(move |_: &wiremock::Request| {
            flag.store(true, Ordering::SeqCst);
            ResponseTemplate::new(200)
                .set_body_json(json!({"MediaSources":[]}))
                .set_delay(delay)
        })
        .mount(up)
        .await;
    warmed
}

#[tokio::test]
#[ignore]
async fn prewarm_settings_are_validated_and_stale_generation_cannot_write() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, uri) = setup_task(&fx).await;
        let app = &fx.app;
        let (code, body) = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(code, 200);
        assert_eq!(body["config"]["enabled"], false);
        assert!(body["next_run_at"].is_null());
        assert_eq!(
            admin_call(app.clone(), "PUT", &uri, None, Some(json!({})))
                .await
                .0,
            401
        );
        let (code, _) = admin_call(
            app.clone(),
            "PUT",
            &uri,
            Some(TOKEN),
            Some(json!({"cron_expr":"bad"})),
        )
        .await;
        assert_eq!(code, 400);
        assert!(prewarm::get(&pool, task).await.unwrap().unwrap().auto_new);
        let configured_after = time::OffsetDateTime::now_utc();
        settings(app, &uri, 2).await;
        let old = prewarm::get(&pool, task).await.unwrap().unwrap();
        // A one-second cron may already be due by the time SQL returns.
        // The schedule must follow configuration, not the later observation.
        assert!(old.next_run_at.unwrap() > configured_after);
        assert_eq!(old.policy().unwrap().cron_expr(), "* * * * * *");
        let (code, _) = admin_call(
            app.clone(),
            "PUT",
            &uri,
            Some(TOKEN),
            Some(json!({"enabled":false})),
        )
        .await;
        assert_eq!(code, 200);
        assert!(
            !prewarm::save(&pool, &old, None, &worker::Progress::default())
                .await
                .unwrap()
        );
        assert!(!prewarm::get(&pool, task).await.unwrap().unwrap().enabled);
        delete_fixture_row(&pool, task).await.unwrap();
        assert!(prewarm::get(&pool, task).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_policy_replacement_rolls_back_generation_state_and_queue_on_cancel_failure() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, uri) = setup(&fx).await;
        let app = &fx.app;
        let up = MockServer::start().await;
        bind(app, task, &up, "JELLYFIN").await;
        let (code, body) = admin_call(app.clone(), "PUT", &uri, Some(TOKEN), Some(json!({"enabled":true,"auto_new":true}))).await;
        assert_eq!(code, 200, "{body}");
        let file = media_files::list_live(&pool, task).await.unwrap()[0].id();
        prewarm::enqueue_new(&pool, task, file.as_uuid()).await.unwrap();
        assert_eq!(prewarm::target_count(&pool, task).await.unwrap(), 1);
        sqlx::query("UPDATE prewarm_targets SET ready_at=NOW() WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        let old_target = prewarm::next_target(&pool,task).await.unwrap().unwrap();
        let old = prewarm::get(&pool, task).await.unwrap().unwrap();
        let before: Value = sqlx::query_scalar("SELECT to_jsonb(p) FROM task_prewarm p WHERE task_id=$1")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        sqlx::query("CREATE FUNCTION reject_prewarm_cancel() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected prewarm cancellation failure'; END $$")
            .execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER reject_prewarm_cancel BEFORE DELETE ON prewarm_targets FOR EACH ROW EXECUTE FUNCTION reject_prewarm_cancel()")
            .execute(&pool).await.unwrap();
        let (code, _) = admin_call(app.clone(), "PUT", &uri, Some(TOKEN), Some(json!({"enabled":false,"auto_new":false,"interval_secs":20}))).await;
        assert_eq!(code, 500);
        let after: Value = sqlx::query_scalar("SELECT to_jsonb(p) FROM task_prewarm p WHERE task_id=$1")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(after,before,"a failed queue cancellation must roll back the entire replacement");
        assert_eq!(prewarm::target_count(&pool,task).await.unwrap(),1);
        assert!(prewarm::save(&pool,&old,old.next_run_at,&worker::Progress::default()).await.unwrap());
        sqlx::query("DROP TRIGGER reject_prewarm_cancel ON prewarm_targets").execute(&pool).await.unwrap();
        let paced = time::OffsetDateTime::now_utc()+time::Duration::seconds(60);
        prewarm::pace(&pool,&old,paced,true).await.unwrap();
        let (code, body) = admin_call(app.clone(),"PUT",&uri,Some(TOKEN),Some(json!({"auto_new":true}))).await;
        assert_eq!(code,200,"{body}");
        let current = prewarm::get(&pool,task).await.unwrap().unwrap();
        assert_ne!(current.generation,old.generation);
        assert!(current.auto_new);
        assert!(!current.enabled && !current.manual_requested);
        assert_eq!(current.state,json!({}));
        // PostgreSQL stores microseconds; compare the fetched persisted value.
        assert!(current.auto_next_at.unwrap() > time::OffsetDateTime::now_utc());
        assert_eq!(prewarm::target_count(&pool,task).await.unwrap(),0,"enabling automatic work does not enqueue old files");
        assert!(!prewarm::save(&pool,&old,old.next_run_at,&worker::Progress::default()).await.unwrap());
        // Reuse the same file/server key in a fresh generation. Old completion
        // and retry writes must not consume or defer this new intent.
        prewarm::enqueue_new(&pool, task, file.as_uuid())
            .await
            .unwrap();
        let store = vane_db::PgPrewarmStore::new(pool.clone(),app.key.clone());
        let old_run = vane_media::prewarm::RunSnapshot::new(old.snapshot().unwrap(),old.auto_new,old.next_run_at);
        let target = vane_media::prewarm::Target::new(task,file,vane_core::ids::MediaServerId::from_uuid(old_target.media_server_id),old_target.discovery_offset as u32,old_target.attempts as u32).unwrap();
        assert!(store.mode(&old_run).await.unwrap().is_none());
        assert!(!store.save(&old_run,time::OffsetDateTime::now_utc(),&worker::Progress::default()).await.unwrap());
        assert!(!store.pace(&old_run,time::OffsetDateTime::now_utc(),WorkMode::Automatic).await.unwrap());
        assert!(!store.settle(&old_run,&target,vane_media::prewarm::TargetDisposition::Finish).await.unwrap());
        assert!(!store.defer_refresh(&old_run).await.unwrap());
        assert!(
            !prewarm::defer_target(&pool, &old, &old_target, 42, true)
                .await
                .unwrap()
        );
        assert!(
            !prewarm::finish_target(&pool, &old, &old_target)
                .await
                .unwrap()
        );
        assert_eq!(prewarm::target_count(&pool, task).await.unwrap(), 1);
        let (offset, attempts): (i32, i32) = sqlx::query_as(
            "SELECT discovery_offset,attempts FROM prewarm_targets WHERE task_id=$1",
        )
        .bind(task.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((offset, attempts), (0, 0));
        assert!(prewarm::defer_target(&pool, &current, &old_target, 1, false).await.unwrap());
        sqlx::query("UPDATE prewarm_targets SET attempts=2147483647 WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert!(prewarm::defer_target(&pool, &current, &old_target, 1, true).await.unwrap());
        let attempts:i32=sqlx::query_scalar("SELECT attempts FROM prewarm_targets WHERE task_id=$1")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(attempts,i32::MAX,"discovery retries saturate without wrapping or discarding intent");
        assert!(
            prewarm::finish_target(&pool, &current, &old_target)
                .await
                .unwrap()
        );
        delete_fixture_row(&pool,task).await.unwrap();
    }).await;
}

#[tokio::test]
#[ignore]
async fn prewarm_recovery_rejects_invalid_policy_and_progress_before_media_requests() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, uri) = setup(&fx).await;
        let app = &fx.app;
        let up = MockServer::start().await;
        bind(app, task, &up, "JELLYFIN").await;
        settings(app, &uri, 2).await;
        sqlx::query("UPDATE task_prewarm SET cron_expr='CORRUPT-POLICY-SECRET' WHERE task_id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        due(&pool, task).await;
        let error = worker::step(app, task).await.unwrap_err().to_string();
        assert!(!error.contains("SECRET"));
        sqlx::query("UPDATE task_prewarm SET cron_expr='* * * * * *' WHERE task_id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let raw = json!({"status":"RUNNING","started_at":"2020-01-01T00:00:00Z","checked":1,"warmed":2,"message":"CORRUPT-STATE-SECRET"});
        sqlx::query("UPDATE task_prewarm SET state=$2 WHERE task_id=$1")
            .bind(task.as_uuid())
            .bind(raw)
            .execute(&pool)
            .await
            .unwrap();
        due(&pool, task).await;
        let error = worker::step(app, task).await.unwrap_err().to_string();
        assert!(!error.contains("SECRET"));
        assert!(up.received_requests().await.unwrap().is_empty());
        delete_fixture_row(&pool, task).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_both_dialects_skip_complete_and_foreign_resume_and_serialize() {
    event_cases::with_event_database(|pool| async move {
        for (kind, prefix) in [("JELLYFIN", ""), ("EMBY", "/emby")] {
            let fx = fixture(&pool).await;
            let (task, uri) = setup(&fx).await;
            let app = &fx.app;
            let up = MockServer::start().await;
            bind(app, task, &up, kind).await;
            let warmed = fake_server(&up, fx.root(), prefix, Duration::from_millis(150)).await;
            settings(app, &uri, 2).await;
            let nfo = std::path::PathBuf::from(format!("{}/lib/A.nfo", fx.root()));
            std::fs::write(&nfo, "existing NFO").unwrap();
            let modified = nfo.metadata().unwrap().modified().unwrap();
            for _ in 0..2 {
                due(&pool, task).await;
                worker::step(app, task).await.unwrap();
            }
            let r = prewarm::get(&pool, task).await.unwrap().unwrap();
            assert_eq!(r.state["status"], "PARTIAL");
            assert_eq!(r.state["offset"], 2);
            assert_eq!(r.state["skipped"], 2);
            assert!(!warmed.load(Ordering::SeqCst));
            due(&pool, task).await;
            let (a, b) = tokio::join!(worker::step(app, task), worker::step(app, task));
            a.unwrap();
            b.unwrap();
            let r = prewarm::get(&pool, task).await.unwrap().unwrap();
            assert_eq!(r.state["warmed"], 1);
            assert!(
                r.next_run_at.unwrap() - time::OffsetDateTime::now_utc()
                    > time::Duration::seconds(8),
                "short cron cannot bypass probe spacing"
            );
            assert_eq!(r.state["offset"], 3);
            assert!(r.next_run_at.unwrap() > time::OffsetDateTime::now_utc());
            assert_eq!(std::fs::read_to_string(&nfo).unwrap(), "existing NFO");
            assert_eq!(nfo.metadata().unwrap().modified().unwrap(), modified);
            assert_eq!(
                up.received_requests()
                    .await
                    .unwrap()
                    .iter()
                    .filter(|r| r.method == "POST")
                    .count(),
                1
            );
            assert_eq!(
                app.governor.window_counts(
                    sync_tasks::get(&pool, task)
                        .await
                        .unwrap()
                        .unwrap()
                        .account_id()
                ),
                (0, 0),
                "preflight did not charge a fake driver call"
            );
            due(&pool, task).await;
            worker::step(app, task).await.unwrap();
            assert_eq!(
                prewarm::get(&pool, task).await.unwrap().unwrap().state["status"],
                "COMPLETED"
            );
            delete_fixture_row(&pool, task).await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_waits_for_p0_and_bounds_remote_failures_without_secret_output() {
    use vane_core::enums::QuotaClass;
    event_cases::with_event_database(|pool| async move {
        let clock = vane_cloud::quota::ManualClock::shared();
        let fx = fixture_with_clock(&pool, clock.clone()).await;
        let (task, uri) = setup(&fx).await;
        let app = &fx.app;
        let up = MockServer::start().await;
        bind(app, task, &up, "JELLYFIN").await;
        settings(app, &uri, 100).await;
        let account = sync_tasks::get(&pool, task)
            .await
            .unwrap()
            .unwrap()
            .account_id();
        app.governor
            .try_acquire(
                account,
                vane_library_adapter::Channel::Downurl,
                QuotaClass::Playback,
            )
            .unwrap();
        due(&pool, task).await;
        worker::step(app, task).await.unwrap();
        assert!(up.received_requests().await.unwrap().is_empty());
        assert_eq!(
            prewarm::get(&pool, task).await.unwrap().unwrap().state["status"],
            "WAITING"
        );
        clock.advance(app.governor.config().p0_active_window);
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(500).set_body_string("prewarm-secret"))
            .mount(&up)
            .await;
        for _ in 0..3 {
            due(&pool, task).await;
            worker::step(app, task).await.unwrap();
        }
        let r = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert_eq!(r.state["status"], "ERROR");
        assert_eq!(r.state["failed"], 1);
        assert!(!r.state.to_string().contains("prewarm-secret"));
        assert!(r.next_run_at.unwrap() > time::OffsetDateTime::now_utc());
        delete_fixture_row(&pool, task).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_cancellation_releases_lock_and_disabling_fences_inflight_result() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, uri) = setup(&fx).await;
        let app = &fx.app;
        let up = MockServer::start().await;
        bind(app, task, &up, "JELLYFIN").await;
        settings(app, &uri, 100).await;
        let warmed = fake_server(&up, fx.root(), "", Duration::from_secs(10)).await;
        sqlx::query("UPDATE task_prewarm SET state=$2,next_run_at=NOW() WHERE task_id=$1").bind(task.as_uuid()).bind(json!({"offset":2,"status":"RUNNING","server_id":media_servers::bindings_for_task(&pool,task).await.unwrap()[0].media_server_id,"started_at":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap()})).execute(&pool).await.unwrap();
        let a = app.clone();
        let handle =
            tokio::spawn(async move { worker::step(&a, task).await });
        assert!(
            until(
                || async { warmed.load(Ordering::SeqCst) },
                Duration::from_secs(3)
            )
            .await
        );
        handle.abort();
        let _ = handle.await;
        assert!(
            until(
                || async {
                    match PgAdvisoryLockGuard::try_acquire(&pool, LockDomain::Prewarm, task.as_uuid())
                        .await
                        .unwrap()
                    {
                        Some(g) => {
                            g.unlock().await.unwrap();
                            true
                        }
                        None => false}
                },
                Duration::from_secs(3)
            )
            .await
        );
        // Recovery reads the persisted cursor; the server already completed its
        // probe, so no second PlaybackInfo is necessary after the worker dies.
        due(&pool, task).await;
        worker::step(app, task)
            .await
            .unwrap();
        assert_eq!(
            up.received_requests()
                .await
                .unwrap()
                .iter()
                .filter(|r| r.method == "POST")
                .count(),
            1
        );
        let old = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert_eq!(old.state["offset"], 3);
        admin_call(
            app.clone(),
            "PUT",
            &uri,
            Some(TOKEN),
            Some(json!({"enabled":false})),
        )
        .await;
        assert!(
            !prewarm::save(&pool, &old, old.next_run_at, &worker::Progress::default())
                .await
                .unwrap()
        );
        due(&pool, task).await;
        worker::step(app, task)
            .await
            .unwrap();
        assert_eq!(
            up.received_requests()
                .await
                .unwrap()
                .iter()
                .filter(|r| r.method == "POST")
                .count(),
            1
        );
        delete_fixture_row(&pool, task).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_stops_followup_requests_when_disabled_or_reconfigured_during_probe() {
    event_cases::with_event_database(|pool| async move {
        for change in ["prewarm", "task", "generation", "version"] {
            let fx = fixture(&pool).await;
            let (task, uri) = setup(&fx).await;
            let app = &fx.app;
            let up = MockServer::start().await;
            bind(app, task, &up, "JELLYFIN").await;
            settings(app, &uri, 100).await;
            let warmed = fake_server(&up, fx.root(), "", Duration::from_secs(1)).await;
            let server =
                media_servers::bindings_for_task(&pool, task).await.unwrap()[0].media_server_id;
            sqlx::query("UPDATE task_prewarm SET state=$2,next_run_at=NOW() WHERE task_id=$1")
                .bind(task.as_uuid())
                .bind(json!({"offset":2,"status":"RUNNING","server_id":server,"started_at":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap()}))
                .execute(&pool)
                .await
                .unwrap();
            let a = app.clone();
            let handle = tokio::spawn(async move { worker::step(&a, task).await });
            assert!(
                until(
                    || async { warmed.load(Ordering::SeqCst) },
                    Duration::from_secs(3)
                )
                .await
            );
            if change == "generation" {
                settings(app, &uri, 10).await;
            } else if change == "version" {
                sqlx::query("UPDATE media_files SET row_version=row_version+1 WHERE task_id=$1 AND file_category='VIDEO'")
                    .bind(task.as_uuid()).execute(&pool).await.unwrap();
            } else {
                let (method, target) = if change == "task" {
                    ("PATCH", format!("/api/v1/sync-tasks/{task}"))
                } else {
                    ("PUT", uri.clone())
                };
                let (code, body) = admin_call(
                    app.clone(),
                    method,
                    &target,
                    Some(TOKEN),
                    Some(json!({"enabled":false})),
                )
                .await;
                assert_eq!(code, 200, "{body}");
            }
            handle.await.unwrap().unwrap();
            let requests = up.received_requests().await.unwrap();
            assert_eq!(requests.iter().filter(|r| r.method == "POST").count(), 1);
            assert_eq!(
                requests.iter().filter(|r| r.method == "GET").count(),
                1,
                "{change}: the retired probe must not issue a follow-up GET"
            );
            let state = worker::view(&pool, task).await.unwrap().state;
            assert_eq!(
                state.warmed(),
                0,
                "{change}: the retired probe must not report success"
            );
            delete_fixture_row(&pool, task).await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn manual_prewarm_is_durable_serialized_and_preserves_disabled_schedule() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, uri) = setup(&fx).await;
        let app = &fx.app;
        let run_uri = format!("{uri}/run");
        assert_eq!(
            admin_call(app.clone(), "POST", &run_uri, None, None)
                .await
                .0,
            401
        );
        assert_eq!(
            admin_call(app.clone(), "POST", &run_uri, Some(TOKEN), None)
                .await
                .0,
            409
        );
        let up = MockServer::start().await;
        bind(app, task, &up, "JELLYFIN").await;
        fake_server(&up, fx.root(), "", Duration::ZERO).await;
        // Simulate an existing installation without a policy row.
        sqlx::query("DELETE FROM task_prewarm WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert!(!worker::view(&pool,task).await.unwrap().config.auto_new);
        let (first, second) = tokio::join!(
            admin_call(app.clone(), "POST", &run_uri, Some(TOKEN), None),
            admin_call(app.clone(), "POST", &run_uri, Some(TOKEN), None)
        );
        let mut codes = [first.0, second.0];
        codes.sort();
        assert_eq!(codes, [202, 409]);
        let record = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert!(record.manual_requested);
        assert!(!record.enabled);
        assert!(prewarm::due(&pool).await.unwrap().contains(&task));
        // Independent worker instances consume the same durable flag and cursor.
        worker::step(app, task).await.unwrap();
        let record = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert_eq!(record.state["checked"], 1);
        assert_eq!(
            admin_call(app.clone(), "POST", &run_uri, Some(TOKEN), None)
                .await
                .0,
            409
        );
        for _ in 0..3 {
            due(&pool, task).await;
            worker::step(app, task)
                .await
                .unwrap();
        }
        let record = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert_eq!(record.state["status"], "COMPLETED");
        assert!(!record.enabled);
        assert!(!record.manual_requested);
        assert!(record.next_run_at.is_none());
        assert!(!prewarm::due(&pool).await.unwrap().contains(&task));
        // Queue again, then save settings: generation fences the stale worker.
        assert_eq!(
            admin_call(app.clone(), "POST", &run_uri, Some(TOKEN), None)
                .await
                .0,
            202
        );
        let old = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert!(
            old.next_run_at.unwrap() > time::OffsetDateTime::now_utc() + time::Duration::seconds(50),
            "manual repeats preserve the probe interval"
        );
        let requests = up.received_requests().await.unwrap().len();
        worker::step(app, task).await.unwrap();
        assert_eq!(up.received_requests().await.unwrap().len(), requests);
        admin_call(
            app.clone(),
            "PUT",
            &uri,
            Some(TOKEN),
            Some(json!({"enabled":false})),
        )
        .await;
        assert!(
            !prewarm::save(&pool, &old, old.next_run_at, &worker::Progress::default())
                .await
                .unwrap()
        );
        let record = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert!(!record.manual_requested);
        // A manual batch also leaves an enabled recurring schedule enabled.
        settings(app, &uri, 1).await;
        assert_eq!(
            admin_call(app.clone(), "POST", &run_uri, Some(TOKEN), None)
                .await
                .0,
            202
        );
        worker::step(app, task).await.unwrap();
        let record = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert_eq!(record.state["status"], "PARTIAL");
        assert!(record.enabled);
        assert!(!record.manual_requested);
        assert!(record.next_run_at.is_some());
        // A queued manual batch keeps the current partial cursor and remains
        // decodable before the worker starts its next batch.
        let offset = record.state["offset"].clone();
        let server = record.state["server_id"].clone();
        assert_eq!(
            admin_call(app.clone(), "POST", &run_uri, Some(TOKEN), None)
                .await
                .0,
            202
        );
        let queued = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert!(queued.manual_requested && queued.enabled);
        assert_eq!(queued.state["status"], "IDLE");
        assert_eq!(queued.state["offset"], offset);
        assert_eq!(queued.state["server_id"], server);
        serde_json::from_value::<worker::Progress>(queued.state).unwrap();
        due(&pool, task).await;
        worker::step(app, task).await.unwrap();
        assert!(!prewarm::get(&pool, task).await.unwrap().unwrap().manual_requested);
        // An error cannot be hammered by repeatedly pressing Run now.
        sqlx::query("UPDATE task_prewarm SET state=jsonb_build_object('status','ERROR','started_at',NOW(),'finished_at',NOW()) WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert_eq!(
            admin_call(app.clone(), "POST", &run_uri, Some(TOKEN), None)
                .await
                .0,
            202
        );
        let record = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert!(
            record.next_run_at.unwrap()
                > time::OffsetDateTime::now_utc() + time::Duration::seconds(290)
        );
        let task_uri = format!("/api/v1/sync-tasks/{task}");
        assert_eq!(
            admin_call(
                app.clone(),
                "PATCH",
                &task_uri,
                Some(TOKEN),
                Some(json!({"enabled":false}))
            )
            .await
            .0,
            200
        );
        assert_eq!(
            admin_call(app.clone(), "POST", &run_uri, Some(TOKEN), None)
                .await
                .0,
            409
        );
        delete_fixture_row(&pool, task).await.unwrap();
    })
    .await;
}

mod admission {
    use vane_core::ids::MediaServerId;
    use vane_media::{
        MediaServer,
        control::{ControlError, MediaControl, MediaPermit, VideoQuery},
        metadata::Page,
    };

    // Pause inside admit, after the service has taken its binding or ownership snapshot.
    pub struct Gate<'a> {
        pub client: &'a dyn MediaControl,
        pub playing: std::sync::atomic::AtomicBool,
        pub skip_read: std::sync::atomic::AtomicBool,
        pub waiting: tokio::sync::Notify,
        pub resume: tokio::sync::Notify,
    }

    #[async_trait::async_trait]
    impl MediaControl for Gate<'_> {
        async fn admit(&self, server: MediaServerId) -> Result<MediaPermit, ControlError> {
            if !self
                .skip_read
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                self.waiting.notify_one();
                self.resume.notified().await;
            }
            self.client.admit(server).await
        }

        async fn videos(
            &self,
            permit: &MediaPermit,
            server: &MediaServer,
            query: &VideoQuery,
        ) -> Result<Page, ControlError> {
            self.client.videos(permit, server, query).await
        }

        async fn item(
            &self,
            _: &MediaPermit,
            _: &MediaServer,
            _: &str,
        ) -> Result<Page, ControlError> {
            panic!("unexpected confirmation request")
        }

        async fn probe(
            &self,
            _: &MediaPermit,
            _: &MediaServer,
            _: &str,
            _: &str,
        ) -> Result<(), ControlError> {
            panic!("unexpected probe")
        }

        async fn refresh(
            &self,
            _: &MediaPermit,
            _: &MediaServer,
            _: Option<&str>,
        ) -> Result<time::OffsetDateTime, ControlError> {
            panic!("unexpected refresh")
        }
    }

    #[async_trait::async_trait]
    impl vane_media::prewarm::PrewarmEnvironment for Gate<'_> {
        async fn resources(
            &self,
            _: vane_core::ids::AccountId,
            _: Option<&vane_core::ids::PlayKey>,
        ) -> Result<vane_media::prewarm::ResourceState, vane_media::prewarm::EnvironmentError>
        {
            Ok(vane_media::prewarm::ResourceState::Ready)
        }

        fn playing(
            &self,
            _: vane_core::ids::MediaServerId,
            _: &str,
            _: &vane_core::strm::PlayRef,
        ) -> bool {
            self.playing.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn play_ref(
            &self,
            source: &vane_media::metadata::Source,
        ) -> Option<vane_core::strm::PlayRef> {
            vane_core::strm::parse_p_path(source.path()?.strip_prefix("http://vane.lan:19798")?)
                .ok()
        }

        fn schedule_refresh(&self, _: vane_core::ids::TaskId) {}
    }
}

#[tokio::test]
#[ignore]
async fn prewarm_rechecks_configuration_after_waiting_for_read_or_probe_admission() {
    event_cases::with_event_database(|pool| async move {
        for phase in ["read", "probe", "automatic"] {
            let changes: &[&str] = if phase == "read" {
                &["prewarm", "binding", "server"]
            } else if phase == "automatic" {
                &["version", "replacement", "playback"]
            } else {
                &["generation", "binding", "server", "category", "version", "path", "replacement","playback"]
            };
            for &change in changes {
                let fx = fixture(&pool).await;
                let (task, uri) = setup(&fx).await;
                let app = &fx.app;
                let up = MockServer::start().await;
                bind(app, task, &up, "JELLYFIN").await;
                settings(app, &uri, 100).await;
                if phase=="automatic" {
                    let (code,body)=admin_call(app.clone(),"PUT",&uri,Some(TOKEN),Some(json!({"auto_new":true,"max_items":100}))).await;
                    assert_eq!(code,200,"{body}");
                    let file=media_files::list_live(&pool,task).await.unwrap()[0].id();
                    prewarm::enqueue_new(&pool,task,file.as_uuid()).await.unwrap();
                    sqlx::query("UPDATE prewarm_targets SET ready_at=NOW() WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
                }
                let server = vane_core::ids::MediaServerId::from_uuid(
                    media_servers::bindings_for_task(&pool, task).await.unwrap()[0].media_server_id,
                );
                sqlx::query("UPDATE task_prewarm SET state=$2,next_run_at=NOW() WHERE task_id=$1")
                    .bind(task.as_uuid())
                    .bind(json!({"offset":2,"status":"RUNNING","server_id":server.as_uuid(),"started_at":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap()}))
                    .execute(&pool)
                    .await
                    .unwrap();
                Mock::given(method("GET"))
                    .and(path("/Items"))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .set_body_json(json!({"Items":[item(&fx.root(),false)]})),
                    )
                    .expect(if phase == "read" { 0 } else { 1 })
                    .mount(&up)
                    .await;
                let gate = admission::Gate {
                    playing: AtomicBool::new(false),
                    client: app.media_control.as_ref(),
                    skip_read: AtomicBool::new(phase != "read"),
                    waiting: Default::default(),
                    resume: Default::default(),
                };
                let store = vane_db::PgPrewarmStore::new(pool.clone(), app.key.clone());
                let registry = vane_db::PgMediaRegistry::new(pool.clone(), app.key.clone());
                let service = vane_media::prewarm::PrewarmService::new(
                    &store, &registry, &gate, &gate,
                );
                let work = async {
                    if phase == "automatic" { service.automatic(task).await }
                    else { service.scheduled(task).await }
                };
                tokio::pin!(work);
                tokio::select! {
                    result = &mut work => panic!("{phase}/{change} finished before admission: {result:?}"),
                    _ = gate.waiting.notified() => (),
                    _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("{phase}/{change} admission timeout"),
                };
                match change {
                    "playback" => gate.playing.store(true, Ordering::SeqCst),
                    "generation" => settings(app, &uri, 10).await,
                    "prewarm" => {
                        let (code,body)=admin_call(app.clone(),"PUT",&uri,Some(TOKEN),Some(json!({"enabled":false}))).await;
                        assert_eq!(code,200,"{body}");
                    }
                    "binding" => {
                        let (code, body) = admin_call(
                            app.clone(),
                            "PUT",
                            &format!("/api/v1/sync-tasks/{task}/servers"),
                            Some(TOKEN),
                            Some(json!([])),
                        )
                        .await;
                        assert_eq!(code, 200, "{body}");
                    }
                    "category" => {
                        sqlx::query("UPDATE media_files SET file_category='SUBTITLE' WHERE task_id=$1 AND file_category='VIDEO'")
                            .bind(task.as_uuid()).execute(&pool).await.unwrap();
                    }
                    "version" => {
                        sqlx::query("UPDATE media_files SET row_version=row_version+1 WHERE task_id=$1 AND file_category='VIDEO'")
                            .bind(task.as_uuid()).execute(&pool).await.unwrap();
                    }
                    "path" | "replacement" => {
                        sqlx::query("UPDATE media_files SET local_rel_path='B.strm',row_version=row_version+1 WHERE task_id=$1 AND file_category='VIDEO'")
                            .bind(task.as_uuid()).execute(&pool).await.unwrap();
                        if change=="replacement" {
                            sqlx::query("INSERT INTO media_files(id,task_id,account_id,driver_kind,file_id,play_key,file_category,remote_rel_path,local_rel_path,size_bytes,status,row_version,last_seen_at) SELECT gen_random_uuid(),task_id,account_id,driver_kind,'7002',play_key,file_category,'C.mkv','A.strm',size_bytes,status,1,last_seen_at FROM media_files WHERE task_id=$1 AND file_category='VIDEO'")
                                .bind(task.as_uuid()).execute(&pool).await.unwrap();
                        }
                    }
                    _ => {
                        let (code, body) = admin_call(
                            app.clone(),
                            "PATCH",
                            &format!("/api/v1/media-servers/{server}"),
                            Some(TOKEN),
                            Some(json!({"enabled":false})),
                        )
                        .await;
                        assert_eq!(code, 200, "{body}");
                    }
                }
                gate.resume.notify_one();
                tokio::time::timeout(Duration::from_secs(3), work)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    up.received_requests().await.unwrap().len(),
                    usize::from(phase != "read"),
                    "{phase}/{change}"
                );
                assert_eq!(worker::view(&pool, task).await.unwrap().state.warmed(), 0);
                delete_fixture_row(&pool, task).await.unwrap();
            }
        }
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn manual_prewarm_requalifies_current_resources_and_rejects_changed_snapshots() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, uri) = setup(&fx).await;
        let app = &fx.app;
        let up = MockServer::start().await;
        bind(app, task, &up, "JELLYFIN").await;
        let store = vane_db::PgPrewarmStore::new(pool.clone(),app.key.clone());
        let absent = ManualRequest::new(task,store.snapshot(task).await.unwrap(),time::OffsetDateTime::now_utc()).unwrap();
        settings(app,&uri,10).await;
        assert_eq!(store.enqueue_manual(&absent).await,Err(CommandError::Changed));
        let request = ManualRequest::new(task,store.snapshot(task).await.unwrap(),time::OffsetDateTime::now_utc()).unwrap();
        let before: Value = sqlx::query_scalar("SELECT to_jsonb(p) FROM task_prewarm p WHERE task_id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        let account = sync_tasks::get(&pool,task).await.unwrap().unwrap().account_id();
        let server = media_servers::bindings_for_task(&pool,task).await.unwrap()[0].media_server_id;
        for (change, expected) in [
            ("task",CommandError::DisabledTask), ("account",CommandError::InactiveAccount),
            ("server",CommandError::NoBinding), ("binding",CommandError::NoBinding),
        ] {
            let mut tx=pool.begin().await.unwrap();
            match change {
                "task" => { sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1").bind(task.as_uuid()).execute(&mut *tx).await.unwrap(); }
                "account" => { sqlx::query("UPDATE accounts SET status='DISABLED' WHERE id=$1").bind(account.as_uuid()).execute(&mut *tx).await.unwrap(); }
                "server" => { sqlx::query("UPDATE media_servers SET enabled=false WHERE id=$1").bind(server).execute(&mut *tx).await.unwrap(); }
                _ => { sqlx::query("DELETE FROM task_media_servers WHERE task_id=$1").bind(task.as_uuid()).execute(&mut *tx).await.unwrap(); }
            }
            let pool2=pool.clone(); let key=app.key.clone(); let r=request.clone();
            let handle=tokio::spawn(async move { vane_db::PgPrewarmStore::new(pool2,key).enqueue_manual(&r).await });
            assert!(until(|| async {
                sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND (query LIKE 'SELECT account_id,enabled FROM sync_tasks%' OR query LIKE 'SELECT status FROM accounts%' OR query LIKE 'SELECT s.*,b.library_id%'))")
                    .fetch_one(&pool).await.unwrap()
            },Duration::from_secs(3)).await,"{change}: admission should wait for current qualification");
            assert!(!handle.is_finished());
            tx.commit().await.unwrap();
            assert_eq!(tokio::time::timeout(Duration::from_secs(3),handle).await.unwrap().unwrap(),Err(expected),"{change}");
            let after: Value = sqlx::query_scalar("SELECT to_jsonb(p) FROM task_prewarm p WHERE task_id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
            assert_eq!(after,before,"{change}: rejection cannot mutate intent, generation or progress");
            match change {
                "task" => { sqlx::query("UPDATE sync_tasks SET enabled=true WHERE id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap(); }
                "account" => { sqlx::query("UPDATE accounts SET status='ACTIVE' WHERE id=$1").bind(account.as_uuid()).execute(&pool).await.unwrap(); }
                "server" => { sqlx::query("UPDATE media_servers SET enabled=true WHERE id=$1").bind(server).execute(&pool).await.unwrap(); }
                _ => { sqlx::query("INSERT INTO task_media_servers(task_id,media_server_id,library_id) VALUES ($1,$2,'lib1')").bind(task.as_uuid()).bind(server).execute(&pool).await.unwrap(); }
            }
        }
        // A damaged binding does not make a manual request eligible.
        sqlx::query("UPDATE task_media_servers SET library_id='../bad' WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert_eq!(store.enqueue_manual(&request).await,Err(CommandError::NoBinding));
        sqlx::query("UPDATE task_media_servers SET library_id='lib1' WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        // Progress/pacing can change within a generation: compare the checked
        // snapshot, not just the configuration generation.
        sqlx::query("UPDATE task_prewarm SET auto_next_at=NOW()+interval '10 minutes' WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert_eq!(store.enqueue_manual(&request).await,Err(CommandError::Changed));
        let request = ManualRequest::new(task,store.snapshot(task).await.unwrap(),time::OffsetDateTime::now_utc()).unwrap();
        sqlx::query("UPDATE task_prewarm SET state=$2 WHERE task_id=$1").bind(task.as_uuid()).bind(json!({"status":"RUNNING","offset":2})).execute(&pool).await.unwrap();
        assert_eq!(store.enqueue_manual(&request).await,Err(CommandError::InvalidState));
        assert_eq!(admin_call(app.clone(),"POST",&format!("{uri}/run"),Some(TOKEN),None).await.0,500,"invalid persisted progress remains a storage invariant error and cannot be replaced by a manual batch");
        sqlx::query("UPDATE task_prewarm SET state='{}' WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        let request = ManualRequest::new(task,store.snapshot(task).await.unwrap(),time::OffsetDateTime::now_utc()).unwrap();
        settings(app,&uri,20).await;
        assert_eq!(store.enqueue_manual(&request).await,Err(CommandError::Changed));
        assert!(up.received_requests().await.unwrap().is_empty());
        delete_fixture_row(&pool,task).await.unwrap();
        assert_eq!(store.enqueue_manual(&request).await,Err(CommandError::MissingTask));
    }).await;
}

#[tokio::test]
#[ignore]
async fn manual_prewarm_store_serializes_first_configuration_without_an_advisory_lock() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, uri) = setup_task(&fx).await;
        let up = MockServer::start().await;
        bind(&fx.app, task, &up, "JELLYFIN").await;
        let store = vane_db::PgPrewarmStore::new(pool.clone(), fx.app.key.clone());
        // The first-configuration race only exists on legacy tasks without a policy.
        sqlx::query("DELETE FROM task_prewarm WHERE task_id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let request = ManualRequest::new(task, None, time::OffsetDateTime::now_utc()).unwrap();
        let (a, b) = tokio::join!(
            store.enqueue_manual(&request),
            store.enqueue_manual(&request)
        );
        assert!(matches!(
            (a, b),
            (Ok(()), Err(CommandError::Changed)) | (Err(CommandError::Changed), Ok(()))
        ));
        let record = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert!(record.manual_requested && !record.enabled);
        assert_eq!(
            worker::view(&pool, task)
                .await
                .unwrap()
                .config
                .interval_secs,
            60
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("{uri}/run"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            409
        );
        delete_fixture_row(&pool, task).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_poll_selects_eligible_work_before_the_limit() {
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await;
        let (base,uri)=setup(&fx).await;
        let up=MockServer::start().await;
        bind(&fx.app,base,&up,"JELLYFIN").await;
        settings(&fx.app,&uri,10).await;
        let server=media_servers::bindings_for_task(&pool,base).await.unwrap()[0].media_server_id;
        let mut tasks=Vec::new();
        for i in 0..18 {
            let task=TaskId::generate();
            sqlx::query("INSERT INTO sync_tasks(id,name,account_id,remote_root_id,remote_root_path,local_root) SELECT $1,$2,account_id,$3,'/',$4 FROM sync_tasks WHERE id=$5")
                .bind(task.as_uuid()).bind(format!("poll-{task}")).bind((8000+i).to_string())
                .bind(format!("{}/poll-{i}",fx.root())).bind(base.as_uuid()).execute(&pool).await.unwrap();
            prewarm::configure(&pool,task,&vane_media::prewarm::PrewarmPolicy::new(true,"* * * * * *".into(),10,10).unwrap(),true,Some(time::OffsetDateTime::now_utc()-time::Duration::hours(1))).await.unwrap();
            if i<16 {
                sqlx::query("UPDATE task_prewarm SET auto_next_at=NOW()+interval '1 hour' WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
            } else {
                sqlx::query("UPDATE task_prewarm SET next_run_at=NOW()-interval '1 second' WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
            }
            let file=uuid::Uuid::now_v7();
            sqlx::query("INSERT INTO media_files(id,task_id,account_id,driver_kind,file_id,play_key,file_category,remote_rel_path,local_rel_path,size_bytes,status,row_version,last_seen_at) SELECT $1,$2,account_id,driver_kind,file_id,play_key,file_category,remote_rel_path,local_rel_path,size_bytes,status,row_version,last_seen_at FROM media_files WHERE task_id=$3 AND file_category='VIDEO' LIMIT 1")
                .bind(file).bind(task.as_uuid()).bind(base.as_uuid()).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO prewarm_targets(task_id,media_file_id,media_server_id,ready_at,next_attempt_at) VALUES ($1,$2,$3,CASE WHEN $4 THEN NOW()+interval '1 hour' ELSE NOW()-interval '1 second' END,NOW()-interval '1 hour')")
                .bind(task.as_uuid()).bind(file).bind(server).bind(i<16).execute(&pool).await.unwrap();
            tasks.push(task);
        }
        let selected=prewarm::due(&pool).await.unwrap();
        assert!(selected.len()<=3);
        assert!(tasks[..16].iter().all(|task|!selected.contains(task)));
        assert!(tasks[16..].iter().all(|task|selected.contains(task)));
        let store=vane_db::PgPrewarmStore::new(pool.clone(),fx.app.key.clone());
        let selected=store.candidates(16,&[]).await.unwrap();
        assert!(tasks[..16].iter().all(|task|!selected.contains(task)));
        assert!(tasks[16..].iter().all(|task|selected.contains(task)));
        // Remove pacing to isolate the discovery deadline filter.
        sqlx::query("UPDATE task_prewarm SET auto_next_at=NULL").execute(&pool).await.unwrap();
        let mut excluded=tasks[..16].to_vec(); excluded.push(base);
        assert_eq!(store.candidates(1,&excluded).await.unwrap(),vec![tasks[16]]);
        assert_eq!(store.mode(&store.load(tasks[0]).await.unwrap().unwrap()).await.unwrap(),Some(WorkMode::Scheduled));
        sqlx::query("UPDATE prewarm_targets SET ready_at=NOW()-interval '2 hours',next_attempt_at=NOW()-interval '2 hours' WHERE task_id=$1").bind(tasks[16].as_uuid()).execute(&pool).await.unwrap();
        assert_eq!(store.mode(&store.load(tasks[16]).await.unwrap().unwrap()).await.unwrap(),Some(WorkMode::Automatic));
        // Shared pacing is part of the effective deadline, not just a due filter.
        sqlx::query("UPDATE task_prewarm SET auto_next_at=NOW()-interval '5 minutes' WHERE task_id=$1")
            .bind(tasks[16].as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE task_prewarm SET auto_next_at=NOW()-interval '10 minutes' WHERE task_id=$1")
            .bind(tasks[17].as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE prewarm_targets SET ready_at=NOW()-interval '3 hours',next_attempt_at=NOW()-interval '3 hours' WHERE task_id=$1")
            .bind(tasks[16].as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE prewarm_targets SET ready_at=NOW()-interval '2 hours',next_attempt_at=NOW()-interval '2 hours' WHERE task_id=$1")
            .bind(tasks[17].as_uuid()).execute(&pool).await.unwrap();
        assert_eq!(store.candidates(1,&excluded).await.unwrap(),vec![tasks[17]],"the oldest original intent cannot override the effective pacing deadline");
        sqlx::query("UPDATE task_prewarm SET auto_next_at=NULL WHERE task_id=ANY($1)")
            .bind(vec![tasks[16].as_uuid(),tasks[17].as_uuid()]).execute(&pool).await.unwrap();
        assert_eq!(prewarm::target_tasks(&pool).await.unwrap(),tasks[16..]);
        sqlx::query("UPDATE prewarm_targets SET ready_at=NULL WHERE task_id=$1").bind(tasks[0].as_uuid()).execute(&pool).await.unwrap();
        let selected=prewarm::target_tasks(&pool).await.unwrap();
        assert!(selected.contains(&tasks[0]),"waiting refresh remains eligible");
        prewarm::defer_refresh(&pool,tasks[0]).await.unwrap();
        assert_eq!(prewarm::target_tasks(&pool).await.unwrap(),tasks[16..]);
        let selected=prewarm::due(&pool).await.unwrap();
        assert_eq!(selected.len(),16,"polling remains bounded after qualification");
        for task in tasks { delete_fixture_row(&pool,task).await.unwrap(); }
        delete_fixture_row(&pool,base).await.unwrap();
    }).await;
}

#[tokio::test]
#[ignore]
async fn prewarm_default_full_scan_waits_for_refresh_retries_only_exhausted_and_skips_unchanged() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, uri) = setup_task(&fx).await;
        let up = MockServer::start().await;
        bind(&fx.app, task, &up, "JELLYFIN").await;
        let view = worker::view(&pool, task).await.unwrap();
        assert!(view.config.auto_new && !view.config.enabled);
        set_listing(
            &fx.storage,
            vec![sfile("7001", "A.mkv", 100 * 1024 * 1024, "pca")],
        );
        fx.app
            .engine
            .run_scoped_full(task, "", vane_library_adapter::RunOptions::default())
            .await
            .unwrap();
        let server =
            media_servers::bindings_for_task(&pool, task).await.unwrap()[0].media_server_id;
        assert_eq!(prewarm::queue_counts(&pool, task).await.unwrap(), (1, 0));
        assert!(prewarm::next_target(&pool, task).await.unwrap().is_none());
        assert!(sqlx::query_scalar::<_,bool>("SELECT due_at-first_pending_at=interval '45 seconds' FROM media_refresh_intents WHERE task_id=$1")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
        prewarm::refreshed(&pool, task, server, time::OffsetDateTime::now_utc())
            .await
            .unwrap();
        assert!(prewarm::next_target(&pool, task).await.unwrap().is_none());
        assert!(sqlx::query_scalar::<_,bool>("SELECT ready_at-next_attempt_at=interval '30 seconds' FROM prewarm_targets WHERE task_id=$1")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
        sqlx::query("UPDATE prewarm_targets SET ready_at=NOW(),attempts=5 WHERE task_id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        // No fixture yet. Discovery fails and the exhausted target must survive.
        assert!(worker::targeted_step(&fx.app, task).await.is_err());
        assert_eq!(prewarm::queue_counts(&pool, task).await.unwrap(), (0, 1));
        assert!(prewarm::next_target(&pool, task).await.unwrap().is_none());
        let retry = format!("{uri}/retry");
        assert_eq!(
            admin_call(fx.app.clone(), "POST", &retry, None, None)
                .await
                .0,
            401
        );
        for expected in [1, 0] {
            let (code, result) =
                admin_call(fx.app.clone(), "POST", &retry, Some(TOKEN), None).await;
            assert_eq!(code, 200);
            assert_eq!(result["queued"], expected);
        }
        let root = fx.root();
        let warmed = Arc::new(AtomicBool::new(false));
        let ready = warmed.clone();
        Mock::given(method("GET"))
            .and(path("/Items"))
            .respond_with(move |_: &wiremock::Request| {
                let mut row = item(&root, true);
                if !ready.load(Ordering::SeqCst) {
                    row["MediaSources"][0]["RunTimeTicks"] = json!(0);
                }
                ResponseTemplate::new(200).set_body_json(json!({"Items":[row]}))
            })
            .mount(&up)
            .await;
        Mock::given(method("POST"))
            .and(path("/Items/item1/PlaybackInfo"))
            .respond_with(move |_: &wiremock::Request| {
                warmed.store(true, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(json!({}))
            })
            .expect(1)
            .mount(&up)
            .await;
        worker::targeted_step(&fx.app, task).await.unwrap();
        let view = worker::view(&pool, task).await.unwrap();
        assert_eq!(
            (
                view.automatic_pending,
                view.automatic_failed,
                view.automatic_warmed
            ),
            (0, 0, 1)
        );
        fx.app
            .engine
            .run_scoped_full(task, "", vane_library_adapter::RunOptions::default())
            .await
            .unwrap();
        assert_eq!(prewarm::target_count(&pool, task).await.unwrap(), 0);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("{uri}/run"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            202
        );
        assert_eq!(worker::view(&pool, task).await.unwrap().automatic_warmed, 1);
        fx.app.shutdown(Duration::ZERO).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_explicit_opt_out_applies_before_first_scan() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = fx.insert_account(&format!("opt-out-{}", fx.tag)).await;
        let (task, _) = create_task_with_options(
            &fx.app,
            account,
            format!("{}/lib", fx.root()),
            json!({"prewarm":{"auto_new":false}}),
        )
        .await;
        let up = MockServer::start().await;
        bind(&fx.app, task, &up, "EMBY").await;
        set_listing(
            &fx.storage,
            vec![sfile("7001", "A.mkv", 100 * 1024 * 1024, "pca")],
        );
        fx.app
            .engine
            .run_scoped_full(task, "", vane_library_adapter::RunOptions::default())
            .await
            .unwrap();
        assert!(!worker::view(&pool, task).await.unwrap().config.auto_new);
        assert_eq!(prewarm::target_count(&pool, task).await.unwrap(), 0);
        fx.app.shutdown(Duration::ZERO).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_backfill_visits_all_batches_once_without_enabling_schedule() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, uri) = setup(&fx).await;
        let app = &fx.app;
        let up = MockServer::start().await;
        bind(app, task, &up, "JELLYFIN").await;
        let warmed = fake_server(&up, fx.root(), "", Duration::ZERO).await;
        let (code, _) = admin_call(
            app.clone(),
            "PUT",
            &uri,
            Some(TOKEN),
            Some(json!({"auto_new":true,"interval_secs":10,"max_items":1})),
        )
        .await;
        assert_eq!(code, 200);
        let (code, _) = admin_call(
            app.clone(),
            "POST",
            &format!("{uri}/run?all=true"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 202);
        for _ in 0..4 {
            due(&pool, task).await;
            worker::step(app, task).await.unwrap();
        }
        let r = prewarm::get(&pool, task).await.unwrap().unwrap();
        assert_eq!(
            r.state["backfill"],
            json!({"checked":3,"warmed":1,"skipped":2,"failed":0})
        );
        assert_eq!(r.state["status"], "COMPLETED");
        assert!(warmed.load(Ordering::SeqCst));
        assert!(!r.manual_requested && !r.enabled);
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_activity_search_joins_inventory_without_persisting_titles() {
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::prelude::*;
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let dir = tempfile::tempdir().unwrap();
        let journal = app.logs.start_archive(dir.path(), pool.clone()).await;
        let (task, uri) = setup(&fx)
            .with_subscriber(tracing_subscriber::registry().with(app.logs.layer()))
            .await;
        let up = MockServer::start().await;
        bind(app, task, &up, "JELLYFIN").await;
        fake_server(&up, fx.root(), "", Duration::ZERO).await;
        settings(app, &uri, 5).await;
        for _ in 0..3 {
            due(&pool, task).await;
            worker::step(app, task)
                .with_subscriber(tracing_subscriber::registry().with(app.logs.layer()))
                .await
                .unwrap();
        }
        let (code, view) = admin_call(
            app.clone(),
            "GET",
            "/api/v1/logs?category=prewarm&q=A",
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200);
        assert!(
            view["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["title"] == "A" && row["message"] == "prewarm confirmed"),
            "{view}"
        );
        let (code, view) = admin_call(
            app.clone(),
            "GET",
            "/api/v1/logs?category=library",
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200);
        assert!(
            view["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["title"] == "A" && row["message"] == "managed video ready"),
            "{view}"
        );
        use tower::ServiceExt;
        fx.storage.default_download(
            "https://cdn.example/movie.mkv?signature=link-secret",
            Some(7200),
        );
        let link = std::fs::read_to_string(format!("{}/lib/A.strm", fx.root())).unwrap();
        let uri = link.trim().parse::<http::Uri>().unwrap();
        for _ in 0..2 {
            let req = http::Request::builder()
                .uri(uri.path())
                .header("user-agent", "VidHub/private")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .body(axum::body::Body::empty())
                .unwrap();
            let res = app
                .proxy
                .p_router()
                .oneshot(req)
                .with_subscriber(tracing_subscriber::registry().with(app.logs.layer()))
                .await
                .unwrap();
            assert_eq!(res.status(), 302);
        }
        assert!(
            until(
                || async {
                    let (_, view) = admin_call(
                        app.clone(),
                        "GET",
                        "/api/v1/logs?category=playback",
                        Some(TOKEN),
                        None,
                    )
                    .await;
                    view["items"].as_array().unwrap().iter().any(|r| {
                        r["title"] == "A"
                            && r["fields"]["player"] == "VidHub"
                            && r["fields"]["cache"] == "link_hit"
                    })
                },
                Duration::from_secs(3)
            )
            .await
        );
        journal.finish().await;
        let disk = std::fs::read_to_string(dir.path().join("vane-activity-v1.json")).unwrap();
        assert!(
            !disk.contains("link-secret")
                && !disk.contains("private")
                && !disk.contains("A.mkv")
                && !disk.contains("pca")
                && !disk.contains("\"title\"")
        );
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn prewarm_shares_discovery_pages_and_skips_complete_items_without_probing() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task,uri) = setup_task(&fx).await;
        let up = MockServer::start().await;
        bind(&fx.app, task, &up, "JELLYFIN").await;
        set_listing(&fx.storage, vec![
            sfile("7001","A.mkv",100*1024*1024,"pca"),
            sfile("7002","B.mkv",100*1024*1024,"pcb"),
        ]);
        fx.app.engine.run_scoped_full(task,"",vane_library_adapter::RunOptions::default()).await.unwrap();
        sqlx::query("UPDATE task_prewarm SET max_items=2 WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE prewarm_targets SET ready_at=NOW() WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        let root=fx.root();
        Mock::given(method("GET")).and(path("/Items")).respond_with(move |req:&wiremock::Request|{
            let q=req.url.query_pairs().collect::<std::collections::HashMap<_,_>>();
            assert_eq!(q["Limit"],"2");
            let rows=match q["StartIndex"].as_ref(){
                "0"=>json!([{"Id":"outside1","Path":"/other/1"},{"Id":"outside2","Path":"/other/2"}]),
                "2"=>{
                    let mut b=item(&root,true);
                    b["Id"]=json!("item2");
                    b["Path"]=json!(format!("{root}/lib/B.strm"));
                    b["MediaSources"][0]["Path"]=json!(std::fs::read_to_string(format!("{root}/lib/B.strm")).unwrap());
                    json!([item(&root,true),b])
                }
                _=>panic!("unexpected page"),
            };
            ResponseTemplate::new(200).set_body_json(json!({"Items":rows}))
        }).mount(&up).await;
        worker::targeted_step(&fx.app,task).await.unwrap();
        let advanced:i64=sqlx::query_scalar("SELECT count(*) FROM prewarm_targets WHERE task_id=$1 AND discovery_offset=2 AND attempts=0 AND next_attempt_at<NOW()+interval '5 seconds'").bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(advanced,2);
        sqlx::query("UPDATE prewarm_targets SET next_attempt_at=NOW() WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        worker::targeted_step(&fx.app,task).await.unwrap();
        let view=worker::view(&pool,task).await.unwrap();
        assert_eq!((view.automatic_pending,view.automatic_skipped),(0,2));
        assert_eq!(up.received_requests().await.unwrap().len(),2);
        settings(&fx.app,&uri,2).await;
        due(&pool,task).await;
        worker::step(&fx.app,task).await.unwrap();
        let row=prewarm::get(&pool,task).await.unwrap().unwrap();
        assert_eq!(row.state["skipped"],2);
        assert_eq!(row.state["offset"],2);
        assert_eq!(up.received_requests().await.unwrap().len(),3);
    }).await;
}

#[tokio::test]
#[ignore]
async fn prewarm_replacement_requires_current_source_and_accepted_refresh() {
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await;
        vane_server::media::suspend_for_test(&fx.app).await;
        let (task,_)=setup(&fx).await;
        let up=MockServer::start().await;
        bind(&fx.app,task,&up,"EMBY").await;
        let old=item(&fx.root(),true);
        let scan=|key| {
            set_listing(&fx.storage,vec![sfile("7001","A.mkv",100*1024*1024,key)]);
            fx.app.engine.run_scoped_full(task,"",vane_library_adapter::RunOptions::default())
        };
        scan("pcnew").await.unwrap();
        let store=vane_db::PgPrewarmStore::new(pool.clone(),fx.app.key.clone());
        let run=store.load(task).await.unwrap().unwrap();
        let version:i64=sqlx::query_scalar("SELECT source_version FROM prewarm_targets WHERE task_id=$1 AND ready_at IS NULL").bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        assert!(!store.defer_refresh(&run).await.unwrap(),"existing refresh covers the new source");
        assert!(sqlx::query_scalar::<_,bool>("SELECT due_at-first_pending_at=interval '5 seconds' FROM media_refresh_intents WHERE task_id=$1")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
        let id:uuid::Uuid=sqlx::query_scalar("UPDATE media_refresh_intents SET due_at=NOW() WHERE task_id=$1 RETURNING id").bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        Mock::given(method("POST")).and(path("/emby/Items/lib1/Refresh")).respond_with(ResponseTemplate::new(204)).expect(1).mount(&up).await;
        let refresh=vane_media::refresh::work::RefreshId::new(id).unwrap();
        vane_server::media::step(&fx.app,refresh).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT ready_at-next_attempt_at=interval '5 seconds' AND next_attempt_at<=NOW() FROM prewarm_targets WHERE task_id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
        assert!(store.next_target(task).await.unwrap().is_none());
        sqlx::query("UPDATE prewarm_targets SET ready_at=now() WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        let first=store.next_target(task).await.unwrap().unwrap();
        assert_eq!(first.source_version(),Some(version));
        Mock::given(method("GET")).and(path("/emby/Items")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items":[old]}))).expect(2).mount(&up).await;
        worker::targeted_step(&fx.app,task).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT attempts=0 AND next_attempt_at=ready_at+interval '25 seconds' FROM prewarm_targets WHERE task_id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
        assert!(store.next_target(task).await.unwrap().is_none());
        // The normal discovery deadline is fixed even across subsequent worker passes.
        sqlx::query("UPDATE prewarm_targets SET ready_at=now()-interval '25 seconds',next_attempt_at=now() WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        worker::targeted_step(&fx.app,task).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT attempts=1 AND next_attempt_at>now()+interval '4 minutes' FROM prewarm_targets WHERE task_id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
        assert_eq!(up.received_requests().await.unwrap().len(),3,"never probe stale address");
        up.verify().await;
        up.reset().await;
        sqlx::query("UPDATE prewarm_targets SET attempts=6,discovery_offset=50,next_attempt_at='infinity' WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        scan("pcnext").await.unwrap();
        assert!(!store.settle(&run,&first,vane_media::prewarm::TargetDisposition::Warmed).await.unwrap());
        assert!(sqlx::query_scalar::<_,bool>("SELECT source_version>$2 AND attempts=0 AND discovery_offset=0 AND ready_at IS NULL AND isfinite(next_attempt_at) FROM prewarm_targets WHERE task_id=$1").bind(task.as_uuid()).bind(version).fetch_one(&pool).await.unwrap());
        let server=media_servers::bindings_for_task(&pool,task).await.unwrap()[0].media_server_id;
        prewarm::refreshed(&pool,task,server,time::OffsetDateTime::UNIX_EPOCH).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT ready_at IS NULL FROM prewarm_targets WHERE task_id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
        prewarm::refreshed(&pool,task,server,time::OffsetDateTime::now_utc()).await.unwrap();
        sqlx::query("UPDATE prewarm_targets SET ready_at=now() WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        let warmed=fake_server(&up,fx.root(),"/emby",Duration::ZERO).await;
        worker::targeted_step(&fx.app,task).await.unwrap();
        assert!(warmed.load(Ordering::SeqCst),"complete metadata alone cannot settle a replacement");
        assert_eq!(up.received_requests().await.unwrap().len(),3);
        assert_eq!(prewarm::queue_counts(&pool,task).await.unwrap(),(0,0));
        scan("pcnext").await.unwrap();
        assert_eq!(prewarm::queue_counts(&pool,task).await.unwrap(),(0,0));
    }).await;
}

#[tokio::test]
#[ignore]
async fn mixed_batch_shares_refresh_but_only_replacements_check_early() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        vane_server::media::suspend_for_test(&fx.app).await;
        let (task, _) = setup(&fx).await;
        let up = MockServer::start().await;
        bind(&fx.app, task, &up, "EMBY").await;
        for key in ["pcnew", "pcnext"] {
            set_listing(&fx.storage, vec![
                sfile("7001", "A.mkv", 100*1024*1024, key),
                sfile("7002", "B.mkv", 100*1024*1024, "pcb"),
            ]);
            fx.app.engine.run_scoped_full(task, "", vane_library_adapter::RunOptions::default()).await.unwrap();
        }
        let ids:Vec<uuid::Uuid> = sqlx::query_scalar("UPDATE media_refresh_intents SET due_at=NOW()
            WHERE task_id=$1 AND due_at<=NOW()+interval '5 seconds' RETURNING id")
            .bind(task.as_uuid()).fetch_all(&pool).await.unwrap();
        assert_eq!(ids.len(), 1);
        Mock::given(method("POST")).and(path("/emby/Items/lib1/Refresh"))
            .respond_with(ResponseTemplate::new(204)).expect(1).mount(&up).await;
        vane_server::media::step(&fx.app, vane_media::refresh::work::RefreshId::new(ids[0]).unwrap()).await.unwrap();
        let delays:Vec<i32> = sqlx::query_scalar("SELECT extract(epoch FROM ready_at-next_attempt_at)::int
            FROM prewarm_targets WHERE task_id=$1 ORDER BY source_version NULLS LAST")
            .bind(task.as_uuid()).fetch_all(&pool).await.unwrap();
        assert_eq!(delays, [5,30]);
        sqlx::query("UPDATE prewarm_targets SET ready_at=now() WHERE task_id=$1 AND source_version IS NOT NULL")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        Mock::given(method("GET")).and(path("/emby/Items"))
            .respond_with(ResponseTemplate::new(500)).mount(&up).await;
        assert!(worker::targeted_step(&fx.app,task).await.is_err());
        assert!(sqlx::query_scalar::<_,bool>("SELECT attempts=1 AND next_attempt_at>now()+interval '4 minutes'
            FROM prewarm_targets WHERE task_id=$1 AND source_version IS NOT NULL")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
