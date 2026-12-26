use super::*;
use serde_json::json;
use vane_core::isolation::ResolverMode;

#[tokio::test]
#[ignore]
async fn global_app_id_is_optional_persistent_and_used_by_new_qr_sessions() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let app = &fx.app;
        let uri = "/api/v1/settings/115";
        vane_db::repos::settings::set_open115_app_id(&pool, None)
            .await
            .unwrap();
        for method in ["GET", "PUT", "DELETE"] {
            assert_eq!(
                admin_call(
                    app.clone(),
                    method,
                    uri,
                    None,
                    Some(json!({"app_id":"123"}))
                )
                .await
                .0,
                401
            );
        }
        let (_, settings) = admin_call(app.clone(), "GET", uri, Some(TOKEN), None).await;
        assert_eq!(settings["source"], "unconfigured");
        assert!(settings["app_id"].is_null());
        assert!(settings.get("startup_app_id").is_none());
        assert_eq!(
            admin_call(
                app.clone(),
                "POST",
                "/api/v1/accounts/115/device-code",
                Some(TOKEN),
                Some(json!({"account_name":"test"}))
            )
            .await
            .0,
            409
        );
        assert_eq!(
            admin_call(
                app.clone(),
                "POST",
                "/api/v1/accounts/115/combined-auth",
                Some(TOKEN),
                Some(json!({"account_name":"test"}))
            )
            .await
            .0,
            409
        );
        assert!(wire.received_requests().await.unwrap().is_empty());
        for id in ["0", "-1", "18446744073709551616", "1e3"] {
            assert_eq!(
                admin_call(
                    app.clone(),
                    "PUT",
                    uri,
                    Some(TOKEN),
                    Some(json!({"app_id":id}))
                )
                .await
                .0,
                400
            );
        }
        assert_eq!(
            admin_call(
                app.clone(),
                "PUT",
                uri,
                Some(TOKEN),
                Some(json!({"app_id":123}))
            )
            .await
            .0,
            422
        );
        assert_eq!(
            admin_call(
                app.clone(),
                "PUT",
                uri,
                Some(TOKEN),
                Some(json!({"app_id":"123","unknown":true}))
            )
            .await
            .0,
            422
        );
        let (code, saved) = admin_call(
            app.clone(),
            "PUT",
            uri,
            Some(TOKEN),
            Some(json!({"app_id":"18446744073709551615"})),
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(saved["app_id"], "18446744073709551615");
        assert_eq!(saved["source"], "database");
        create_account(app, "global-app-id-test").await;
        let requests = wire.received_requests().await.unwrap();
        assert!(
            requests
                .iter()
                .any(|r| r.url.path() == "/open/authDeviceCode"
                    && String::from_utf8_lossy(&r.body).contains("client_id=18446744073709551615"))
        );
        let cfg = (*app.cfg()).clone();
        let open115 = app.open115.clone();
        app.shutdown(Duration::from_secs(1)).await;
        drop(fx.app); // Release the old core's exclusive recovery-directory lease.
        // New composition root and pool, same migrated DB: the setting survives.
        let restarted = vane_server::App::bootstrap_with(
            cfg,
            vane_server::ReloadSource {
                cli: Default::default(),
                env: Box::new(test_env(
                    fx._dir.path(),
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
        let (_, saved) = admin_call(restarted.clone(), "GET", uri, Some(TOKEN), None).await;
        assert_eq!(saved["app_id"], "18446744073709551615");
        assert!(saved.get("startup_app_id").is_none());
        let (_, reset) = admin_call(restarted.clone(), "DELETE", uri, Some(TOKEN), None).await;
        assert!(reset["app_id"].is_null());
        assert_eq!(reset["source"], "unconfigured");
        wire.reset().await;
        for endpoint in ["device-code", "combined-auth"] {
            let (status, error) = admin_call(
                restarted.clone(),
                "POST",
                &format!("/api/v1/accounts/115/{endpoint}"),
                Some(TOKEN),
                Some(json!({"account_name":"after-clear"})),
            )
            .await;
            assert_eq!(status, 409);
            assert_eq!(error["error"]["code"], "app_id_required");
        }
        assert!(wire.received_requests().await.unwrap().is_empty());
        restarted.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn account_profiles_are_authenticated_coalesced_cached_and_invalidated_by_reauthorization() {
    event_cases::with_event_database(|pool| async move {
        let wire = MockServer::start().await;
        mount_instant_flow(&wire).await;
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path(), pool.connect_options().to_url_lossy().as_str());
        let cfg = vane_core::config::StaticConfig::load_with(&Default::default(), &env, &[]).unwrap();
        let app = vane_server::App::bootstrap_with(cfg, vane_server::ReloadSource { cli: Default::default(), env: Box::new(env), default_paths: vec![] }, vane_server::BootstrapDeps {
            open115: Arc::new(Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 1000).unwrap()), storage_overrides: vec![], web115: None, combined_auth: None, browser_sessions: None,
        }).await.unwrap();
        Mock::given(method("GET")).and(path("/open/user/info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"data":{"user_id":"9223372036854775807"}})))
            .up_to_n_times(1).mount(&wire).await;
        let id = create_account(&app, "profile-alias").await;
        let uri = format!("/api/v1/accounts/{id}/profile");
        Mock::given(method("GET")).and(path("/open/user/info"))
            .and(wiremock::matchers::header("authorization", "Bearer AT-NEW"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(150)).set_body_json(json!({"state":true,"code":0,"data":{"user_id":"9223372036854775807","user_name":"真实昵称","vip_info":{"expire":0,"level_name":"原石会员"},"rt_space_info":{"all_use":{"size":0}}}})))
            .expect(1).mount(&wire).await;
        for method in ["GET", "POST"] {
            assert_eq!(admin_call(app.clone(), method, &uri, None, None).await.0, 401);
        }
        let (left, right) = tokio::join!(admin_call(app.clone(), "GET", &uri, Some(TOKEN), None), admin_call(app.clone(), "GET", &uri, Some(TOKEN), None));
        assert_eq!(left.0, 200);
        assert_eq!(left, right);
        assert_eq!(left.1["user"]["nickname"], "真实昵称");
        assert_eq!(left.1["user"]["user_id"], "9223372036854775807");
        assert_eq!(left.1["user"]["is_vip"], false);
        assert_eq!(left.1["user"]["used_bytes"], "0");
        assert!(left.1["user"]["total_bytes"].is_null());
        assert_eq!(admin_call(app.clone(), "POST", &uri, Some(TOKEN), None).await, left);
        wire.verify().await;
        wire.reset().await;
        // A new token version must not display the old identity, even on failure.
        sqlx::query("UPDATE accounts SET token_version = token_version + 1 WHERE id=$1").bind(id.as_uuid()).execute(&pool).await.unwrap();
        Mock::given(method("GET")).and(path("/open/user/info"))
            .respond_with(ResponseTemplate::new(400).set_body_string("SECRET-UPSTREAM-BODY"))
            .expect(1).mount(&wire).await;
        let failed = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(failed.0, 200);
        assert!(failed.1["user"].is_null());
        assert!(failed.1["error"].is_string());
        assert!(!failed.1.to_string().contains("SECRET-UPSTREAM-BODY"));
        assert_eq!(admin_call(app.clone(), "POST", &uri, Some(TOKEN), None).await, failed, "failed probes are also cooled down");
        sqlx::query("UPDATE accounts SET status='DISABLED',token_version=token_version+1 WHERE id=$1").bind(id.as_uuid()).execute(&pool).await.unwrap();
        let disabled = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert!(disabled.1["user"].is_null());
        assert!(disabled.1["error"].as_str().unwrap().contains("账号不可用"));
        wire.verify().await;
        app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn nas_address_reloads_and_preserves_previous_bases() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let app = &fx.app;
        let path = "/api/v1/settings/nas";
        let (_, defaults) = admin_call(app.clone(), "GET", path, Some(TOKEN), None).await;
        assert_eq!(defaults["resolver_mode"], "lan");
        assert_eq!(app.proxy.cfg().resolver_mode, ResolverMode::Lan);
        let original = app.cfg().internal_base.clone();
        let put = |value| admin_call(app.clone(), "PUT", path, Some(TOKEN), Some(value));
        assert_eq!(put(json!({"ip":"127.0.0.1"})).await.0, 400);
        let (status, first) =
            put(json!({"ip":"192.168.1.20","resolver_sources":["192.168.1.100/32"]})).await;
        assert_eq!(status, 200);
        assert_eq!(first["resolver_mode"], "allowlist");
        assert_eq!(first["base"], "http://192.168.1.20:10032");
        assert_eq!(first["resolver_port"], 10032);
        assert_eq!(put(json!({"ip":"10.0.0.5"})).await.0, 409);
        for port in [0, 65536] {
            assert_ne!(
                put(json!({"ip":"192.168.1.20","version":first["version"],"resolver_port":port}))
                    .await
                    .0,
                200
            );
        }
        let (status, changed) =
            put(json!({"ip":"192.168.1.20","version":first["version"],"resolver_port":39798}))
                .await;
        assert_eq!(status, 200);
        assert_eq!(changed["resolver_sources"], json!(["192.168.1.100/32"]));
        assert_eq!(app.proxy.cfg().resolver_sources.len(), 1);
        assert_eq!(changed["base"], "http://192.168.1.20:39798");
        assert_eq!(
            put(json!({"ip":"10.0.0.5","version":changed["version"],"resolver_sources":[]}))
                .await
                .0,
            200
        );
        app.reload_servers().await.unwrap();
        assert!(app.proxy.cfg().resolver_sources.is_empty());
        assert_eq!(app.proxy.cfg().resolver_mode, ResolverMode::Loopback);
        let (_, saved) = admin_call(app.clone(), "GET", path, Some(TOKEN), None).await;
        let version = &saved["version"];
        for (mode, expected) in [("unknown", 422), ("allowlist", 400)] {
            let (status, _) = put(json!({
                "ip":"10.0.0.5", "version":version, "resolver_mode":mode, "resolver_sources":[]
            }))
            .await;
            assert_eq!(status, expected);
        }
        let (status, lan) = put(json!({
            "ip":"10.0.0.5", "version":version, "resolver_mode":"lan"
        }))
        .await;
        assert_eq!(status, 200);
        assert_eq!(lan["resolver_mode"], "lan");
        assert_eq!(app.proxy.cfg().resolver_mode, ResolverMode::Lan);
        let (_, updated) = put(json!({"ip":"10.0.0.5","version":lan["version"]})).await;
        assert_eq!(updated["resolver_mode"], "lan");
        let (status, _) = put(json!({
            "ip":"10.0.0.5", "version":updated["version"], "resolver_mode":"loopback"
        }))
        .await;
        assert_eq!(status, 200);
        assert_eq!(app.proxy.cfg().resolver_mode, ResolverMode::Loopback);
        let cfg = app.cfg();
        assert_eq!(cfg.internal_base.as_str(), "http://10.0.0.5:39798");
        assert!(cfg.internal_base_aliases.contains(&original));
        assert!(
            app.proxy
                .cfg()
                .internal_bases
                .iter()
                .any(|base| base.as_str() == "http://192.168.1.20:10032")
        );
        app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn nas_strm_migration_previews_rewrites_managed_files_and_preserves_foreign_entries() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let app = &fx.app;
        let account = create_account(app, "strm-mig").await;
        let media_dir = fx._dir.path().join("media");
        let movies_dir = media_dir.join("Movies");
        std::fs::create_dir_all(&movies_dir).unwrap();
        let (_, task_id) = create_task_with_options(
            app,
            account,
            media_dir.to_str().unwrap().to_owned(),
            json!({}),
        )
        .await;

        let (status, first_nas) = admin_call(
            app.clone(),
            "PUT",
            "/api/v1/settings/nas",
            Some(TOKEN),
            Some(json!({"ip":"192.168.1.20"})),
        )
        .await;
        assert_eq!(status, 200, "{first_nas}");
        let old_base = vane_core::strm::InternalBase::new("http://192.168.1.20:10032").unwrap();
        let new_base = vane_core::strm::InternalBase::new("http://10.0.0.5:10032").unwrap();
        let mkv = vane_core::ids::Ext::new("mkv").unwrap();
        let alpha_key = vane_core::ids::PlayKey::new("pkalpha1").unwrap();
        let old_url = vane_core::strm::build(
            &old_base,
            vane_core::enums::DriverKind::Open115,
            &vane_core::ids::UserIdentity::parse("12345").unwrap(),
            &alpha_key,
            &mkv,
        );
        let new_url = vane_core::strm::build(
            &new_base,
            vane_core::enums::DriverKind::Open115,
            &vane_core::ids::UserIdentity::parse("12345").unwrap(),
            &alpha_key,
            &mkv,
        );
        let managed_path = movies_dir.join("Alpha.strm");
        let foreign_path = movies_dir.join("Foreign.strm");
        std::fs::write(&managed_path, old_url.as_bytes()).unwrap();
        std::fs::write(&foreign_path, "http://other.local/manual.mkv\n").unwrap();

        for (file_id, play_key, remote_rel, local_rel) in [
            ("9007199254740993", "pkalpha1", "Movies/Alpha.mkv", "Movies/Alpha.strm"),
            ("9007199254740994", "pkforeign2", "Movies/Foreign.mkv", "Movies/Foreign.strm"),
        ] {
            sqlx::query(
                "INSERT INTO media_files (
                    id, task_id, account_id, driver_kind, file_id, play_key, file_category,
                    remote_rel_path, local_rel_path, size_bytes, status, row_version,
                    delete_protected, last_seen_run_seq, last_seen_at
                 ) VALUES ($1, $2, $3, '115', $4, $5, 'VIDEO', $6, $7, 1024, 'ACTIVE', 1, false, 1, now())",
            )
            .bind(uuid::Uuid::now_v7())
            .bind(task_id)
            .bind(account.as_uuid())
            .bind(file_id)
            .bind(play_key)
            .bind(remote_rel)
            .bind(local_rel)
            .execute(&pool)
            .await
            .unwrap();
        }

        let (status, second_nas) = admin_call(
            app.clone(),
            "PUT",
            "/api/v1/settings/nas",
            Some(TOKEN),
            Some(json!({
                "ip": "10.0.0.5",
                "version": first_nas["version"],
                "confirmed_videos": 2
            })),
        )
        .await;
        assert_eq!(status, 200, "{second_nas}");

        let mig = "/api/v1/settings/nas/strm-migration";
        let (status, preview) = admin_call(
            app.clone(),
            "POST",
            mig,
            Some(TOKEN),
            Some(json!({"dry_run": true})),
        )
        .await;
        assert_eq!(status, 200, "{preview}");
        assert_eq!(preview["dry_run"], true);
        assert_eq!(preview["target_base"], "http://10.0.0.5:10032");
        assert_eq!(preview["total_scanned"], 2);
        assert_eq!(preview["eligible"], 1);
        assert_eq!(preview["rewritten"], 0);
        assert_eq!(preview["conflicts"], 1);
        assert_eq!(std::fs::read_to_string(&managed_path).unwrap(), old_url.as_str());

        let (status, executed) = admin_call(
            app.clone(),
            "POST",
            mig,
            Some(TOKEN),
            Some(json!({"dry_run": false})),
        )
        .await;
        assert_eq!(status, 200, "{executed}");
        assert_eq!(executed["rewritten"], 1);
        assert_eq!(executed["conflicts"], 1);
        assert_eq!(std::fs::read_to_string(&managed_path).unwrap(), new_url.as_str());
        assert_eq!(
            std::fs::read_to_string(&foreign_path).unwrap(),
            "http://other.local/manual.mkv\n"
        );

        let (status, rerun) = admin_call(
            app.clone(),
            "POST",
            mig,
            Some(TOKEN),
            Some(json!({"dry_run": false})),
        )
        .await;
        assert_eq!(status, 200, "{rerun}");
        assert_eq!(rerun["already_current"], 1);
        assert_eq!(rerun["rewritten"], 0);
        assert_eq!(rerun["conflicts"], 1);

        // Async job endpoint runs under App::runs and publishes progress/report via /latest.
        let (status, started) = admin_call(
            app.clone(),
            "POST",
            "/api/v1/settings/nas/strm-migration/jobs",
            Some(TOKEN),
            Some(json!({"dry_run": true})),
        )
        .await;
        assert_eq!(status, 202, "{started}");
        let job_id = started["job_id"].as_str().unwrap().to_owned();
        let mut latest = serde_json::Value::Null;
        for _ in 0..50 {
            let (code, body) = admin_call(
                app.clone(),
                "GET",
                "/api/v1/settings/nas/strm-migration/jobs/latest",
                Some(TOKEN),
                None,
            )
            .await;
            assert_eq!(code, 200, "{body}");
            if body["job"]["job_id"] == job_id && body["job"]["status"] != "running" {
                latest = body["job"].clone();
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(latest["status"], "completed", "{latest}");
        assert_eq!(latest["report"]["already_current"], 1);
        assert_eq!(latest["report"]["conflicts"], 1);

        app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
