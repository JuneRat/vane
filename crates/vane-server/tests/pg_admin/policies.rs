use super::*;
use serde_json::{Value, json};
use vane_core::{operator::PolicyKind, playback_policy::PlaybackAction};
use vane_db::repos::{route_config, settings};

const POLICIES: &str = "/api/v1/settings/policies";

async fn revision(pool: &PgPool) -> u64 {
    let mut conn = pool.acquire().await.unwrap();
    route_config::revision_in_tx(&mut conn).await.unwrap()
}

async fn read(app: &Arc<vane_server::App>) -> Value {
    let (status, value) = admin_call(app.clone(), "GET", POLICIES, Some(TOKEN), None).await;
    assert_eq!(status, 200, "{value}");
    value
}

async fn save(app: &Arc<vane_server::App>, kind: &str, version: Value, value: Value) -> Value {
    let (status, saved) = admin_call(
        app.clone(),
        "PUT",
        &format!("{POLICIES}/{kind}"),
        Some(TOKEN),
        Some(json!({"expected_version":version,"value":value})),
    )
    .await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved[kind]["source"], "database");
    saved
}

#[tokio::test]
#[ignore]
async fn policy_groups_have_independent_versions_and_explicit_reset_semantics() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let initial = read(&fx.app).await;
        for kind in PolicyKind::ALL {
            assert_eq!(initial[kind.as_str()]["source"], "startup");
            assert!(initial[kind.as_str()]["version"].is_null());
        }
        let saved = save(
            &fx.app,
            "playback_rules",
            Value::Null,
            json!([{"action":"origin","user_agents":["legacy"]}]),
        )
        .await;
        assert_eq!(
            fx.app
                .proxy
                .cfg()
                .playback_rules
                .action("", "Legacy/1", None, None),
            PlaybackAction::Origin
        );
        let version = saved["playback_rules"]["version"].clone();
        let rewrites = save(
            &fx.app,
            "direct_link_rewrites",
            Value::Null,
            json!([{"from_host":"CDN.EXAMPLE","to_base":"https://relay.example/base/"}]),
        )
        .await;
        assert_eq!(rewrites["playback_rules"]["version"], version);
        assert_eq!(
            fx.app
                .proxy
                .cfg()
                .direct_link_rewrites
                .rewrite("https://cdn.example/file%2Fname?sign=%2f+X")
                .unwrap(),
            "https://relay.example/base/file%2Fname?sign=%2f+X"
        );
        let empty = save(&fx.app, "playback_rules", version.clone(), json!([])).await;
        assert!(
            empty["playback_rules"]["value"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_ne!(empty["playback_rules"]["version"], version);
        let stale = admin_call(
            fx.app.clone(),
            "DELETE",
            &format!("{POLICIES}/playback_rules"),
            Some(TOKEN),
            Some(json!({"expected_version":version})),
        )
        .await;
        assert_eq!(stale.0, 409);
        assert_eq!(stale.1["error"]["code"], "settings_changed");
        let (status, reset) = admin_call(
            fx.app.clone(),
            "DELETE",
            &format!("{POLICIES}/playback_rules"),
            Some(TOKEN),
            Some(json!({"expected_version":empty["playback_rules"]["version"]})),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(reset["playback_rules"]["source"], "startup");
        assert!(reset["playback_rules"]["version"].is_null());
        assert_eq!(reset["effect"]["core_applied"], true);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn concurrent_policy_writes_reject_one_stale_editor_without_lost_updates() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let uri = format!("{POLICIES}/retention");
        let first = admin_call(
            fx.app.clone(),
            "PUT",
            &uri,
            Some(TOKEN),
            Some(json!({"expected_version":null,"value":{"days":1,"count":0}})),
        );
        let second = admin_call(
            fx.app.clone(),
            "PUT",
            &uri,
            Some(TOKEN),
            Some(json!({"expected_version":null,"value":{"days":2,"count":0}})),
        );
        let (first, second) = tokio::join!(first, second);
        assert!((first.0 == 200 && second.0 == 409) || (first.0 == 409 && second.0 == 200));
        let desired = read(&fx.app).await;
        assert_eq!(
            desired["retention"]["value"]["days"],
            if first.0 == 200 { 1 } else { 2 }
        );
        assert_eq!(desired["effect"]["core_applied"], true);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn notification_secrets_are_encrypted_retained_cleared_and_bound_to_the_row() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let saved = save(&fx.app, "notifications", Value::Null, json!({
            "enabled":false,"format":"telegram","url":"https://notify.example/bot-PRIVATE?key=SECRET","recipient":"private-chat","notify_sync_completed":true,"notify_organizer_completed":true
        })).await;
        assert_eq!(saved["notifications"]["value"]["notify_sync_completed"], true);
        assert_eq!(saved["notifications"]["value"]["notify_organizer_completed"], true);
        let response = saved.to_string();
        for secret in ["PRIVATE", "SECRET", "private-chat", "notify.example"] { assert!(!response.contains(secret)); }
        let (id, encrypted): (uuid::Uuid, String) = sqlx::query_as("SELECT id,value FROM application_settings WHERE key='notifications'").fetch_one(&pool).await.unwrap();
        assert!(encrypted.starts_with("sealed:1:"));
        assert!(!encrypted.contains("SECRET"));
        let decoded = vane_server::operator::decode_notification(id, &encrypted, &fx.app.key).unwrap();
        assert_eq!(decoded.recipient().unwrap().expose(), "private-chat");
        assert!(decoded.notify_sync_completed());
        assert!(decoded.notify_organizer_completed());
        let kept = save(&fx.app, "notifications", saved["notifications"]["version"].clone(),
            json!({"enabled":false,"format":"telegram"})).await;
        assert_eq!(kept["notifications"]["value"]["url_configured"], true);
        assert_eq!(kept["notifications"]["value"]["recipient_configured"], true);
        assert_eq!(kept["notifications"]["value"]["notify_sync_completed"], false);
        assert_eq!(kept["notifications"]["value"]["notify_organizer_completed"], false);
        let cleared = save(&fx.app, "notifications", kept["notifications"]["version"].clone(),
            json!({"enabled":false,"format":"webhook","url":null,"recipient":null})).await;
        assert_eq!(cleared["notifications"]["value"]["url_configured"], false);
        assert_eq!(cleared["notifications"]["value"]["recipient_configured"], false);
        let invalid = admin_call(fx.app.clone(), "PUT", &format!("{POLICIES}/notifications"), Some(TOKEN),
            Some(json!({"expected_version":cleared["notifications"]["version"],"value":{"enabled":true,"format":"telegram"}}))).await;
        assert_eq!(invalid.0, 400);
        let old_revision = fx.app.proxy.snapshot().config_revision;
        sqlx::query("UPDATE application_settings SET id=$1 WHERE key='notifications'")
            .bind(uuid::Uuid::now_v7()).execute(&pool).await.unwrap();
        assert!(fx.app.reload_servers().await.is_err());
        assert_eq!(fx.app.proxy.snapshot().config_revision, old_revision);
        let invalid = admin_call(fx.app.clone(), "GET", POLICIES, Some(TOKEN), None).await;
        assert_eq!(invalid.0, 500);
        assert!(!invalid.1.to_string().contains("SECRET"));
        sqlx::query("DELETE FROM application_settings WHERE key='notifications'").execute(&pool).await.unwrap();
        fx.app.reload_servers().await.unwrap();
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn startup_reload_preserves_overrides_and_reset_uses_the_latest_fallback() {
    event_cases::with_event_database(|pool| async move {
        let wire = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path(), pool.connect_options().to_url_lossy().as_str());
        env.set("VANE_SYNC_RUNS_RETENTION_DAYS", "10");
        env.set(
            "VANE_PLAYBACK_RULES",
            r#"[{"action":"origin","clients":["old"]}]"#,
        );
        let app = bootstrap_app(
            env.clone(),
            Arc::new(Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 1000).unwrap()),
            MockDriver::shared(),
        )
        .await;
        let saved = save(&app, "retention", Value::Null, json!({"days":20,"count":3})).await;
        let rules = save(&app, "playback_rules", Value::Null, json!([])).await;
        env.set("VANE_SYNC_RUNS_RETENTION_DAYS", "30");
        env.set(
            "VANE_PLAYBACK_RULES",
            r#"[{"action":"origin","clients":["new"]}]"#,
        );
        app.reload_config().unwrap();
        assert_eq!(app.cfg().sync_runs_retention_days, 20);
        assert!(app.proxy.cfg().playback_rules.rules().is_empty());
        for (kind, version) in [
            ("retention", saved["retention"]["version"].clone()),
            ("playback_rules", rules["playback_rules"]["version"].clone()),
        ] {
            assert_eq!(
                admin_call(
                    app.clone(),
                    "DELETE",
                    &format!("{POLICIES}/{kind}"),
                    Some(TOKEN),
                    Some(json!({"expected_version":version}))
                )
                .await
                .0,
                200
            );
        }
        assert_eq!(app.cfg().sync_runs_retention_days, 30);
        assert_eq!(app.cfg().sync_runs_retention_count, 0);
        assert_eq!(
            app.proxy.cfg().playback_rules.action("new", "", None, None),
            PlaybackAction::Origin
        );
        app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn committed_policy_converges_without_the_saving_request_and_survives_restart() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let id = uuid::Uuid::now_v7();
        assert!(
            settings::set_policy(
                &pool,
                PolicyKind::Retention,
                None,
                Some((id, r#"{"days":9,"count":7}"#.into()))
            )
            .await
            .unwrap()
        );
        assert!(
            until(
                || async { fx.app.cfg().sync_runs_retention_days == 9 },
                Duration::from_secs(35)
            )
            .await
        );
        assert_eq!(
            fx.app.proxy.snapshot().config_revision,
            revision(&pool).await
        );
        let cfg = (*fx.app.operator.startup()).clone();
        let open115 = fx.app.open115.clone();
        let root = fx._dir.path().to_path_buf();
        fx.app.shutdown(Duration::from_secs(1)).await;
        drop(fx.app);
        let app = vane_server::App::bootstrap_with(
            cfg,
            vane_server::ReloadSource {
                cli: Default::default(),
                env: Box::new(test_env(
                    &root,
                    pool.connect_options().to_url_lossy().as_str(),
                )),
                default_paths: vec![],
            },
            vane_server::BootstrapDeps {
                open115,
                storage_overrides: vec![],
                web115: None,
                combined_auth: None,
                browser_sessions: None,
            },
        )
        .await
        .unwrap();
        let restored = read(&app).await;
        assert_eq!(restored["retention"]["version"], id.to_string());
        assert_eq!(app.cfg().sync_runs_retention_count, 7);
        assert_eq!(restored["effect"]["core_applied"], true);
        app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn policy_api_rejects_anonymous_invalid_and_missing_version_writes() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        for (method, uri, body) in [
            ("GET", POLICIES.to_owned(), None),
            ("PUT", format!("{POLICIES}/retention"), Some(json!({"expected_version":null,"value":{"days":1,"count":1}}))),
            ("POST", "/api/v1/settings/notifications/test".into(), Some(json!({"expected_version":null}))),
        ] { assert_eq!(admin_call(fx.app.clone(), method, &uri, None, body).await.0, 401); }
        let before = revision(&pool).await;
        for (kind, value) in [
            ("retention", json!({"days":36501,"count":0})),
            ("retention", json!({"days":1,"count":10000001})),
            ("retention", json!({"days":1,"count":0,"unknown":"PRIVATE"})),
            ("playback_rules", json!([{"action":"origin","source_cidrs":["PRIVATE"]}])),
            ("direct_link_rewrites", json!([{"from_host":"cdn.example","to_base":"https://user:PRIVATE@relay.example/"}])),
            ("notifications", json!({"enabled":true,"format":"webhook","url":"https://user:PRIVATE@notify.example/"})),
        ] {
            let (code, error) = admin_call(fx.app.clone(), "PUT", &format!("{POLICIES}/{kind}"), Some(TOKEN), Some(json!({"expected_version":null,"value":value}))).await;
            assert_eq!(code, 400);
            assert!(!error.to_string().contains("PRIVATE"));
        }
        assert_eq!(admin_call(fx.app.clone(), "PUT", &format!("{POLICIES}/retention"), Some(TOKEN), Some(json!({"value":{"days":1,"count":1}}))).await.0, 400);
        assert_eq!(revision(&pool).await, before);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn manual_notification_test_checks_saved_version_and_rate_limits_without_secrets() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let receiver = MockServer::start().await;
        Mock::given(method("POST")).and(path("/private-receiver"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(150)).set_body_json(json!({"ok":true}))).expect(1).mount(&receiver).await;
        let saved = save(&fx.app, "notifications", Value::Null, json!({"enabled":true,"format":"telegram","url":format!("{}/private-receiver", receiver.uri()),"recipient":"private-chat"})).await;
        let uri = "/api/v1/settings/notifications/test";
        assert_eq!(admin_call(fx.app.clone(), "POST", uri, Some(TOKEN), Some(json!({"expected_version":null}))).await.0, 409);
        let body = json!({"expected_version":saved["notifications"]["version"]});
        let (first, second) = tokio::join!(
            admin_call(fx.app.clone(), "POST", uri, Some(TOKEN), Some(body.clone())),
            admin_call(fx.app.clone(), "POST", uri, Some(TOKEN), Some(body)),
        );
        let ((status, result), rejected) = if first.0 == 200 {(first, second)} else {(second, first)};
        assert_eq!(rejected.0, 429);
        assert_eq!(rejected.1["error"]["code"], "notification_test_busy");
        assert_eq!(status, 200);
        assert_eq!(result["success"], true);
        assert_eq!(result["settings_version"], saved["notifications"]["version"]);
        assert!(result["tested_at"].is_string());
        assert!(!result.to_string().contains("private-receiver") && !result.to_string().contains("private-chat"));
        assert_eq!(admin_call(fx.app.clone(), "POST", uri, Some(TOKEN), Some(json!({"expected_version":saved["notifications"]["version"]}))).await.0, 429);
        receiver.verify().await;
        let requests = receiver.received_requests().await.unwrap();
        let payload: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(payload["chat_id"], "private-chat");
        assert!(payload["text"].as_str().unwrap().contains("通知测试"));
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn saved_retention_reaches_the_real_scheduler_without_deleting_unfinished_runs() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = create_account(&fx.app, "history-policy").await;
        let (task, _) = create_task(&fx.app, account, format!("{}/history", fx.root()), None).await;
        sqlx::query(
            "INSERT INTO sync_runs(task_id,run_seq,mode,status,finished_at) VALUES
            ($1,1,'INCREMENTAL','COMPLETED',now()-interval '2 days'),
            ($1,2,'INCREMENTAL','COMPLETED',now()),
            ($1,3,'INCREMENTAL','RUNNING',NULL)",
        )
        .bind(task.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let scheduler = Scheduler::new(fx.app.clone(), SchedulerConfig::default());
        scheduler.tick().await;
        assert_eq!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .len(),
            3
        );
        save(
            &fx.app,
            "retention",
            Value::Null,
            json!({"days":1,"count":0}),
        )
        .await;
        scheduler.tick().await;
        let retained = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
        assert_eq!(retained.len(), 2);
        assert!(
            retained
                .iter()
                .any(|row| row.status().unwrap() == SyncRunStatus::Running)
        );
        assert!(!retained.iter().any(|row| row.run_seq == 1));
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn resource_policy_validates_cas_reload_resize_and_restart() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let first = fx.app.engine.capacity.try_acquire().unwrap();
        let second = fx.app.engine.capacity.try_acquire().unwrap();
        let mut value =
            serde_json::to_value(vane_core::resources::ResourcePolicy::default()).unwrap();
        value["sync_running"] = json!(1);
        value["cloud_playback_in_flight"] = json!(5);
        value["organizer_waiting"] = json!(0);
        let before = revision(&pool).await;
        let saved = save(&fx.app, "resources", Value::Null, value.clone()).await;
        assert!(saved["resources"]["value"].get("cloud_qps").is_none());
        assert!(saved["cloud_usage"]["background_active"].is_u64());
        assert!(saved["cloud_usage"]["playback_waiting"].is_u64());
        assert!(saved["refresh_pending"].is_u64());
        assert!(revision(&pool).await > before);
        assert_eq!(saved["resource_usage"]["sync"]["running"], 2);
        assert_eq!(saved["resource_usage"]["sync"]["limit"], 1);
        drop(first);
        assert!(fx.app.engine.capacity.try_acquire().is_err());
        drop(second);
        assert!(fx.app.engine.capacity.try_acquire().is_ok());
        assert_eq!(fx.app.cfg().resources.params().cloud_playback_in_flight, 5);
        let committed = revision(&pool).await;
        let active = fx.app.cfg().resources;
        let (status, _) = admin_call(
            fx.app.clone(), "PUT", &format!("{POLICIES}/resources"), Some(TOKEN),
            Some(json!({"expected_version":saved["resources"]["version"],"value":{"cloud_qps":8}})),
        ).await;
        assert_eq!(status, 400);
        assert_eq!(revision(&pool).await, committed);
        let (status, body) = admin_call(
            fx.app.clone(),
            "PUT",
            &format!("{POLICIES}/resources"),
            Some(TOKEN),
            Some(json!({"expected_version":saved["resources"]["version"],"value":{"organizer_running":0}})),
        ).await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(revision(&pool).await, committed);
        assert_eq!(fx.app.cfg().resources, active);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "PUT",
                &format!("{POLICIES}/resources"),
                Some(TOKEN),
                Some(json!({"expected_version":null,"value":value}))
            )
            .await
            .0,
            409
        );
        fx.env
            .set("VANE_RESOURCES", r#"{"cloud_playback_in_flight":1,"sync_running":3}"#);
        fx.app.reload_config().unwrap();
        assert_eq!(fx.app.cfg().resources.params().cloud_playback_in_flight, 5);
        assert_eq!(fx.app.cfg().resources.params().sync_running, 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
        drop(fx.app);
        let restarted = bootstrap_app(
            fx.env.clone(),
            Arc::new(Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 1000).unwrap()),
            fx.storage.clone(),
        )
        .await;
        assert_eq!(restarted.cfg().resources.params().sync_running, 1);
        assert_eq!(restarted.cfg().resources.params().cloud_playback_in_flight, 5);
        assert_eq!(restarted.engine.capacity.snapshot().running, 0);
        assert_eq!(
            admin_call(
                restarted.clone(),
                "DELETE",
                &format!("{POLICIES}/resources"),
                Some(TOKEN),
                Some(json!({"expected_version":saved["resources"]["version"]}))
            )
            .await
            .0,
            200
        );
        assert_eq!(
            restarted.cfg().resources.params(),
            vane_core::resources::ResourceParams {
                cloud_playback_in_flight: 1,
                sync_running: 3,
                ..Default::default()
            }
        );
        restarted.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
