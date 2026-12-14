//! Current naming contract over isolated PostgreSQL and loopback AI only.
use super::*;
use serde_json::{Value, json};
use uuid::Uuid;
use wiremock::{Request, Respond};
fn profile() -> Value {
    json!({"name":"番号","instructions":"extract only input","fields":["code"],"folder_template":"{code}","filename_template":"{code}","folder_pattern":"^[A-Z]+-[0-9]+$","filename_pattern":null})
}
async fn provider(fx: &Fixture, wire: &MockServer) -> Value {
    let (status,body)=admin_call(fx.app.clone(),"PUT","/api/v1/settings/organizer-ai",Some(TOKEN),Some(json!({"expected_version":null,"endpoint":format!("{}/chat",wire.uri()),"model":"fixture-model","api_key":"PRIVATE-AI-KEY"}))).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["response_mode"], "json_schema");
    assert!(!body.to_string().contains("PRIVATE-AI-KEY"));
    body
}
struct Suggestions;
impl Respond for Suggestions {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let req: Value = serde_json::from_slice(&request.body).unwrap();
        let input: Value =
            serde_json::from_str(req["messages"][1]["content"].as_str().unwrap()).unwrap();
        let mut results = Vec::new();
        for group in input["groups"].as_array().unwrap() {
            for item in group["items"].as_array().unwrap() {
                let fields = if item["stem"].as_str().unwrap().contains("abc123") {
                    json!({"code":{"value":"ABC-123","evidence":{"source_id":item["id"],"quote":"abc123"}}})
                } else {
                    Value::Null
                };
                results.push(json!({"id":item["id"],"status":if fields.is_null(){"unknown"}else{"ok"},"fields":fields}));
            }
        }
        ResponseTemplate::new(200).set_body_json(json!({"choices":[{"finish_reason":"stop","message":{"content":json!({"results":results}).to_string()}}]}))
    }
}

fn probe_request(wire: &MockServer, version: Value, key: Value) -> Value {
    json!({"expected_version":version,"endpoint":format!("{}/chat",wire.uri()),"model":"fixture-model","api_key":key,"response_mode":"json_object"})
}

fn probe_response() -> Value {
    json!({"choices":[{"finish_reason":"stop","message":{"refusal":"","content":json!({"results":[{"id":"v0_0","status":"ok","fields":{"code":{"value":"VANE-123","evidence":{"source_id":"v0_0","quote":"VANE-123"}}}}]}).to_string()}}]})
}

#[tokio::test]
#[ignore]
async fn naming_provider_test_uses_unsaved_settings_and_creates_no_persistent_work() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _cloud) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let wire = MockServer::start().await;
        Mock::given(path("/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_json(probe_response()))
            .expect(1)
            .mount(&wire)
            .await;
        let (status, result) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/settings/organizer-ai/test",
            Some(TOKEN),
            Some(probe_request(&wire, Value::Null, json!("PRIVATE-AI-KEY"))),
        )
        .await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(result["ok"], true);
        assert_eq!(result["http_status"], 200);
        assert_eq!(result["response_mode"], "json_object");
        assert!(!result.to_string().contains("PRIVATE"));
        assert!(
            vane_db::repos::settings::ai_slot(&pool, 1)
                .await
                .unwrap()
                .is_none()
        );
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM organizer_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        let requests = wire.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let request: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(request["response_format"], json!({"type":"json_object"}));
        let input: Value =
            serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(input["groups"][0]["items"][0]["stem"], "VANE-123");
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn naming_provider_test_reuses_saved_key_preserves_settings_and_does_not_retry() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _cloud) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let wire = MockServer::start().await;
        let saved = provider(&fx, &wire).await;
        let before = vane_db::repos::settings::ai_slot(&pool, 1).await.unwrap();
        Mock::given(path("/chat"))
            .and(wiremock::matchers::header(
                "authorization",
                "Bearer PRIVATE-AI-KEY",
            ))
            .respond_with(
                ResponseTemplate::new(400)
                    .set_body_json(json!({"error":{"type":"PRIVATE","message":"PRIVATE-AI-KEY"}})),
            )
            .expect(1)
            .mount(&wire)
            .await;
        let request = probe_request(&wire, saved["version"].clone(), Value::Null);
        let (status, result) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/settings/organizer-ai/test",
            Some(TOKEN),
            Some(request.clone()),
        )
        .await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(result["ok"], false);
        assert_eq!(
            result["issue"],
            json!({"code":"provider_bad_request","http_status":400})
        );
        assert!(!result.to_string().contains("PRIVATE"));
        assert_eq!(
            vane_db::repos::settings::ai_slot(&pool, 1).await.unwrap(),
            before
        );
        let (_, settings) = admin_call(
            fx.app.clone(),
            "GET",
            "/api/v1/settings/organizer-ai",
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(settings["response_mode"], "json_schema");
        let (status, result) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/settings/organizer-ai/test",
            Some(TOKEN),
            Some(request),
        )
        .await;
        assert_eq!(status, 429, "{result}");
        assert_eq!(result["error"]["code"], "ai_test_limited");
        assert_eq!(wire.received_requests().await.unwrap().len(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn naming_provider_test_rejects_auth_stale_versions_and_invalid_settings_before_http() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _cloud) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let wire = MockServer::start().await;
        let request = probe_request(&wire, Value::Null, json!("PRIVATE-AI-KEY"));
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/settings/organizer-ai/test",
                None,
                Some(request.clone())
            )
            .await
            .0,
            401
        );
        for (field, value, expected) in [
            ("expected_version", json!(Uuid::now_v7()), 409),
            ("api_key", Value::Null, 400),
            ("response_mode", json!("text"), 400),
            (
                "endpoint",
                json!("https://user:PRIVATE@example.test/chat"),
                400,
            ),
            ("model", json!("x".repeat(17000)), 400),
        ] {
            let mut changed = request.clone();
            changed[field] = value;
            let (status, response) = admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/settings/organizer-ai/test",
                Some(TOKEN),
                Some(changed),
            )
            .await;
            assert_eq!(status, expected, "{response}");
            assert!(!response.to_string().contains("PRIVATE"));
        }
        assert!(wire.received_requests().await.unwrap().is_empty());
        assert!(
            vane_db::repos::settings::ai_slot(&pool, 1)
                .await
                .unwrap()
                .is_none()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn naming_provider_test_excludes_concurrent_requests() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _cloud) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let wire = MockServer::start().await;
        Mock::given(path("/chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(probe_response())
                    .set_delay(Duration::from_secs(1)),
            )
            .expect(1)
            .mount(&wire)
            .await;
        let request = probe_request(&wire, Value::Null, json!("PRIVATE-AI-KEY"));
        let app = fx.app.clone();
        let pending_request = request.clone();
        let pending = tokio::spawn(async move {
            admin_call(
                app,
                "POST",
                "/api/v1/settings/organizer-ai/test",
                Some(TOKEN),
                Some(pending_request),
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while wire.received_requests().await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let (status, result) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/settings/organizer-ai/test",
            Some(TOKEN),
            Some(request),
        )
        .await;
        assert_eq!(status, 429, "{result}");
        assert_eq!(result["error"]["code"], "ai_test_busy");
        let (status, result) = pending.await.unwrap();
        assert_eq!(status, 200, "{result}");
        assert_eq!(result["ok"], true);
        assert_eq!(wire.received_requests().await.unwrap().len(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn naming_provider_test_rejects_results_after_configuration_rotation() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _cloud) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let wire = MockServer::start().await;
        Mock::given(path("/chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(probe_response())
                    .set_delay(Duration::from_secs(1)),
            )
            .expect(1)
            .mount(&wire)
            .await;
        let request = probe_request(&wire, Value::Null, json!("PRIVATE-AI-KEY"));
        let app = fx.app.clone();
        let pending = tokio::spawn(async move {
            admin_call(
                app,
                "POST",
                "/api/v1/settings/organizer-ai/test",
                Some(TOKEN),
                Some(request),
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while wire.received_requests().await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let saved = provider(&fx, &wire).await;
        let (status, result) = pending.await.unwrap();
        assert_eq!(status, 409, "{result}");
        assert_eq!(
            vane_db::repos::settings::ai_slot(&pool, 1)
                .await
                .unwrap()
                .unwrap()
                .0
                .to_string(),
            saved["version"].as_str().unwrap()
        );
        assert_eq!(wire.received_requests().await.unwrap().len(), 1);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM organizer_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
#[tokio::test]
#[ignore]
async fn naming_settings_are_sealed_versioned_and_never_echo_credentials() {
    event_cases::with_event_database(|pool|async move{
        let (fx,_cloud)=fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;let wire=MockServer::start().await;
        let saved=provider(&fx,&wire).await;
        let stored=vane_db::repos::settings::ai_slot(&pool,1).await.unwrap().unwrap();
        assert!(!stored.1.contains("PRIVATE-AI-KEY"));
        let (status,body)=admin_call(fx.app.clone(),"PUT","/api/v1/settings/organizer-ai",Some(TOKEN),Some(json!({"expected_version":null,"endpoint":format!("{}/chat",wire.uri()),"model":"changed","api_key":null}))).await;
        assert_eq!(status,409,"{body}");
        let (status,body)=admin_call(fx.app.clone(),"PUT","/api/v1/settings/organizer-ai",Some(TOKEN),Some(json!({"expected_version":saved["version"],"endpoint":format!("{}/chat",wire.uri()),"model":"changed","api_key":null,"response_mode":"json_object"}))).await;
        assert_eq!(status,200,"{body}");assert!(body["api_key_configured"].as_bool().unwrap());assert_eq!(body["response_mode"],"json_object");
        assert!(wire.received_requests().await.unwrap().is_empty());
        let (status,_)=admin_call(fx.app.clone(),"GET","/api/v1/settings/organizer-ai",None,None).await;assert_eq!(status,401);
        assert_eq!(vane_server::verify_organizer_ai_settings(&pool, &fx.app.key).await.unwrap(), 1);
        let wrong_key = vane_core::crypto::MasterKey::from_high_entropy([91; 32]);
        assert!(vane_server::verify_organizer_ai_settings(&pool, &wrong_key).await.is_err());
        let current = vane_db::repos::settings::ai_slot(&pool,1).await.unwrap().unwrap();
        assert!(vane_db::repos::settings::set_ai_slot(&pool,1, Some(current.0), Some((Uuid::now_v7(), current.1))).await.unwrap());
        assert!(vane_server::verify_organizer_ai_settings(&pool, &fx.app.key).await.is_err());
        assert!(wire.received_requests().await.unwrap().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
#[tokio::test]
#[ignore]
async fn naming_ai_partial_results_restore_and_manual_edits_supersede_original_plan() {
    event_cases::with_event_database(|pool|async move{
        let (fx,_cloud)=fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;organizer_cases::chains(&fx);let wire=MockServer::start().await;let settings=provider(&fx,&wire).await;
        Mock::given(method("POST")).and(path("/chat")).respond_with(Suggestions).mount(&wire).await;
        let account=create_account(&fx.app,"naming-account").await;
        let rule=organizer_cases::create(&fx,account).await;
        let mut config:Value=admin_call(fx.app.clone(),"GET","/api/v1/organizer/rules",Some(TOKEN),None).await.1["rules"][0]["config"].clone();
        config["cleanup_mode"]=json!("KEEP");config["naming_profile"]=profile();config["ai_fallback_enabled"]=json!(true);config["ai_provider_version"]=settings["version"].clone();
        assert_eq!(admin_call(fx.app.clone(),"PATCH",&format!("/api/v1/organizer/rules/{rule}"),Some(TOKEN),Some(json!({"config":config}))).await.0,200);
        fx.storage.dirs.lock().unwrap().insert("10".into(),vec![hashed("100","site_abc123.mp4","PRIVATE-PICKCODE"),hashed("101","VID_final.mkv","PRIVATE-OTHER")]);
        let (status,plan)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/rules/{rule}/plan"),Some(TOKEN),None).await;
        assert_eq!(status,200,"{plan}");assert_eq!(plan["naming_candidates"].as_array().unwrap().len(),1);assert_eq!(plan["naming_issues"]["101"]["code"],"unknown");assert_eq!(plan["naming_issues"]["101"]["http_status"],200);
        let run=Uuid::parse_str(plan["run_id"].as_str().unwrap()).unwrap();
        let requests=wire.received_requests().await.unwrap();assert_eq!(requests.len(),1);let sent=String::from_utf8(requests[0].body.clone()).unwrap();assert!(!sent.contains("PRIVATE-PICKCODE"));assert!(!sent.contains("PRIVATE-AI-KEY"));
        let (_,restored)=admin_call(fx.app.clone(),"GET",&format!("/api/v1/organizer/runs/{run}"),Some(TOKEN),None).await;assert_eq!(restored["plan_hash"],plan["plan_hash"]);assert_eq!(wire.received_requests().await.unwrap().len(),1);
        let (status,next)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/runs/{run}/naming"),Some(TOKEN),Some(json!({"plan_hash":plan["plan_hash"],"edits":[{"file_id":"101","folder_name":"XYZ-987","file_stem":"XYZ-987"}]}))).await;
        assert_eq!(status,200,"{next}");let new_run=Uuid::parse_str(next["run_id"].as_str().unwrap()).unwrap();assert_eq!(vane_db::repos::organizer::superseded_by(&pool,run).await.unwrap(),Some(new_run));
        let (status,_)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/runs/{run}/execute"),Some(TOKEN),Some(json!({"plan_hash":plan["plan_hash"],"selected_item_ids":[plan["items"][0]["item_id"]]}))).await;assert_eq!(status,409);
        let (status,_)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/runs/{run}/naming"),Some(TOKEN),Some(json!({"plan_hash":plan["plan_hash"],"retry_ai":true}))).await;assert_eq!(status,409);
        assert_eq!(admin_call(fx.app.clone(),"DELETE","/api/v1/settings/organizer-ai",Some(TOKEN),Some(json!({"expected_version":settings["version"]}))).await.0,200);
        let (_,frozen)=vane_db::repos::organizer::get_plan(&pool,new_run).await.unwrap().unwrap();assert!(frozen.items().iter().all(|i|i.status()==vane_organizer::ItemStatus::Ready));
        let journal=vane_organizer::ExecutionJournal::new(Uuid::now_v7().to_string(),new_run.to_string(),&frozen,frozen.items().iter().map(|i|i.item_id().to_owned()).collect(),frozen.snapshot().entries.iter().map(|e|(e.file_id.clone(),vane_organizer::ExecutionFact::from_input(e))).collect()).unwrap();
        assert!(journal.commands().iter().any(|c|matches!(c,vane_organizer::ExecutionCommand::RenameFile{name,..} if name=="XYZ-987.mkv")));
        assert_eq!(wire.received_requests().await.unwrap().len(),1);assert!(fx.storage.download_calls().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
#[tokio::test]
#[ignore]
async fn naming_unconfigured_provider_preserves_preview_and_rejects_invalid_manual_names() {
    event_cases::with_event_database(|pool|async move{
        let (fx,_cloud)=fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;organizer_cases::chains(&fx);let account=create_account(&fx.app,"unconfigured-naming").await;let rule=organizer_cases::create(&fx,account).await;
        let config=json!({"cleanup_mode":"KEEP","naming_profile":profile(),"ai_fallback_enabled":true});
        assert_eq!(admin_call(fx.app.clone(),"PATCH",&format!("/api/v1/organizer/rules/{rule}"),Some(TOKEN),Some(json!({"config":config}))).await.0,200);
        fx.storage.dirs.lock().unwrap().insert("10".into(),vec![sfile("100","VID_final.mp4",200_000_000,"secret")]);
        let (status,p)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/rules/{rule}/plan"),Some(TOKEN),None).await;assert_eq!(status,200,"{p}");assert_eq!(p["naming_issues"]["100"]["code"],"provider_unconfigured");
        let (status,_)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/runs/{}/naming",p["run_id"].as_str().unwrap()),Some(TOKEN),Some(json!({"plan_hash":p["plan_hash"],"edits":[{"file_id":"100","folder_name":"../outside","file_stem":"ABC-123"}]}))).await;assert_eq!(status,400);
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM organizer_runs").fetch_one(&pool).await.unwrap();assert_eq!(count,1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

fn hashed(id: &'static str, name: &str, pc: &'static str) -> SimpleEntry {
    let mut entry = sfile(id, name, 200_000_000, pc);
    entry.sha1 = Some("a".repeat(40));
    entry
}

#[tokio::test]
#[ignore]
async fn naming_successor_and_execution_admission_cannot_both_consume_a_preview() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _cloud) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        organizer_cases::chains(&fx);
        let account = create_account(&fx.app, "naming-race").await;
        let rule = organizer_cases::create(&fx, account).await;
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "PATCH",
                &format!("/api/v1/organizer/rules/{rule}"),
                Some(TOKEN),
                Some(json!({"config":{"cleanup_mode":"KEEP"}}))
            )
            .await
            .0,
            200
        );
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .insert("10".into(), vec![hashed("100", "ABC-123.mp4", "private")]);
        let (status, body) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/rules/{rule}/plan"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let preview = Uuid::parse_str(body["run_id"].as_str().unwrap()).unwrap();
        let (_, plan) = vane_db::repos::organizer::get_plan(&pool, preview)
            .await
            .unwrap()
            .unwrap();
        let next = plan
            .with_naming_candidates(vec![vane_organizer::NamingCandidate {
                file_id: "100".into(),
                folder_name: "XYZ-987".into(),
                file_stem: "XYZ-987".into(),
                origin: vane_organizer::NamingOrigin::Manual,
                fields: Default::default(),
                model: None,
                prompt_hash: None,
            }])
            .unwrap();
        let journal = vane_organizer::ExecutionJournal::new(
            Uuid::now_v7().to_string(),
            preview.to_string(),
            &plan,
            plan.items()
                .iter()
                .map(|i| i.item_id().to_owned())
                .collect(),
            plan.snapshot()
                .entries
                .iter()
                .map(|e| {
                    (
                        e.file_id.clone(),
                        vane_organizer::ExecutionFact::from_input(e),
                    )
                })
                .collect(),
        )
        .unwrap();
        let (saved, executed) = tokio::join!(
            vane_db::repos::organizer::save_successor(&pool, rule, preview, &next),
            vane_db::repos::organizer_executions::insert_bounded(
                &pool,
                &plan,
                &journal,
                vane_organizer::enums::OrganizerExecutionEnvironment::Offline,
                &[],
                32
            ),
        );
        assert_eq!(
            usize::from(saved.is_ok()) + usize::from(executed.is_ok()),
            1
        );
        let successor = vane_db::repos::organizer::superseded_by(&pool, preview)
            .await
            .unwrap();
        let execution = vane_db::repos::organizer_executions::for_preview(&pool, preview)
            .await
            .unwrap();
        assert_ne!(successor.is_some(), execution.is_some());
        assert!(
            vane_db::repos::organizer::save_successor(&pool, rule, preview, &next)
                .await
                .is_err()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn naming_configuration_rotation_rejects_in_flight_results_without_saving_a_plan() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _cloud) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        organizer_cases::chains(&fx);
        let wire = MockServer::start().await;
        let settings = provider(&fx, &wire).await;
        Mock::given(method("POST")).and(path("/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"choices":[{"finish_reason":"stop","message":{"content":"{\"results\":[]}"}}]})).set_delay(Duration::from_secs(1)))
            .mount(&wire).await;
        let account = create_account(&fx.app, "naming-rotation").await;
        let rule = organizer_cases::create(&fx, account).await;
        assert_eq!(admin_call(fx.app.clone(), "PATCH", &format!("/api/v1/organizer/rules/{rule}"), Some(TOKEN), Some(json!({"config":{"cleanup_mode":"KEEP","naming_profile":profile(),"ai_fallback_enabled":true,"ai_provider_version":settings["version"]}}))).await.0, 200);
        fx.storage.dirs.lock().unwrap().insert("10".into(), vec![hashed("100", "VID_final.mp4", "private")]);
        let app = fx.app.clone();
        let pending = tokio::spawn(async move {
            admin_call(app, "POST", &format!("/api/v1/organizer/rules/{rule}/plan"), Some(TOKEN), None).await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while wire.received_requests().await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert_eq!(admin_call(fx.app.clone(), "DELETE", "/api/v1/settings/organizer-ai", Some(TOKEN), Some(json!({"expected_version":settings["version"]}))).await.0, 200);
        let (status, body) = pending.await.unwrap();
        assert_eq!(status, 409, "{body}");
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM organizer_runs").fetch_one(&pool).await.unwrap();
        assert_eq!(count, 0);
        assert_eq!(wire.received_requests().await.unwrap().len(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn naming_routes_only_to_pinned_service_and_blocks_external_or_stale_settings() {
    event_cases::with_event_database(|pool|async move{
    let fx=fixture(&pool).await;
    organizer_cases::chains(&fx);
    let first=MockServer::start().await;
    let second=MockServer::start().await;
    provider(&fx,&first).await;
    let save=|slot,endpoint:String|admin_call(fx.app.clone(),"PUT","/api/v1/settings/organizer-ai",Some(TOKEN),Some(json!({"slot":slot,"endpoint":endpoint,"model":"test","api_key":"fixture"})));
    let (status,result)=save(2,format!("{}/chat",second.uri())).await;
    assert_eq!(status,200,"{result}");
    let selected=result["providers"][1]["version"].clone();
    assert_eq!(result["providers"][1]["local"],true);
    let (_,other)=save(3,"https://example.invalid/chat".to_string()).await;
    assert_eq!(vane_server::verify_organizer_ai_settings(&pool,&fx.app.key).await.unwrap(),3);
    let account=create_account(&fx.app,"ai-routing").await;
    let rule=organizer_cases::create(&fx,account).await;
    fx.storage.dirs.lock().unwrap().insert("10".into(),vec![hashed("100","VID_final.mp4","private")]);
    let scan=||async{let (status,p)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/rules/{rule}/plan"),Some(TOKEN),None).await;assert_eq!(status,200,"{p}");p};
    for (version,code) in [(other["providers"][2]["version"].clone(),"provider_not_local"),(selected.clone(),"provider_auth")]{
        let cfg=json!({"naming_profile":profile(),"ai_fallback_enabled":true,"ai_provider_version":version});
        assert_eq!(admin_call(fx.app.clone(),"PATCH",&format!("/api/v1/organizer/rules/{rule}"),Some(TOKEN),Some(json!({"config":cfg}))).await.0,200);
        if code=="provider_auth" {Mock::given(method("POST")).respond_with(ResponseTemplate::new(401)).mount(&second).await;}
        let plan=scan().await;
        assert_eq!(plan["naming_issues"]["100"]["code"],code,"{plan}");
    }
    assert_eq!(admin_call(fx.app.clone(),"DELETE","/api/v1/settings/organizer-ai",Some(TOKEN),Some(json!({"slot":2,"expected_version":selected}))).await.0,200);
    assert_eq!(scan().await["naming_issues"]["100"]["code"],"provider_unconfigured");
    assert!(first.received_requests().await.unwrap().is_empty());
    assert_eq!(second.received_requests().await.unwrap().len(),1);
    fx.app.shutdown(Duration::from_secs(1)).await;
 }).await;
}
