//! Real PG18 persistence; all provider reads use the offline StorageDriver mock.
use super::*;
use serde_json::json;
use uuid::Uuid;
use vane_db::repos::organizer;

pub(super) fn chains(fx: &Fixture) {
    *fx.storage.ancestors.lock().unwrap() = Some(vec![
        (
            "10".into(),
            vec![("0".into(), "".into()), ("10".into(), "Inbox".into())],
        ),
        (
            "20".into(),
            vec![("0".into(), "".into()), ("20".into(), "Archive".into())],
        ),
        (
            "30".into(),
            vec![("0".into(), "".into()), ("30".into(), "Trash".into())],
        ),
        (
            "11".into(),
            vec![
                ("0".into(), "".into()),
                ("10".into(), "Inbox".into()),
                ("11".into(), "Child".into()),
            ],
        ),
        (
            "40".into(),
            vec![("0".into(), "".into()), ("40".into(), "Other".into())],
        ),
    ]);
}

pub(super) fn draft(account: AccountId) -> serde_json::Value {
    json!({"name":"Inbox rule","account_id":account.to_string(),"source_dir_id":"10","source_dir_path":"/Inbox",
        "target_dir_id":"20","target_dir_path":"/Archive","config":{"cleanup_mode":"DELETE"}})
}

pub(super) async fn create(fx: &Fixture, account: AccountId) -> Uuid {
    let (status, body) = admin_call(
        fx.app.clone(),
        "POST",
        "/api/v1/organizer/rules",
        Some(TOKEN),
        Some(draft(account)),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

#[tokio::test]
#[ignore]
async fn admitted_organizer_preview_waits_for_slow_account_slots() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        chains(&fx);
        let account = create_account(&fx.app, "slow-organizer").await;
        let rule = create(&fx, account).await;
        fx.storage.dirs.lock().unwrap().insert(
            "10".into(),
            vec![sfile("100", "ABP-123-ch.mp4", 4_294_967_296, "slowplay")],
        );
        let limits = vane_cloud::account::RateLimits::new(0.25, 2.0).unwrap();
        accounts::set_limits(&pool, account, limits).await.unwrap();
        fx.app.governor.configure_versioned(
            account,
            accounts::get(&pool, account)
                .await
                .unwrap()
                .unwrap()
                .quota_revision()
                .unwrap(),
            limits,
        );
        fx.app
            .governor
            .acquire(
                account,
                vane_library_adapter::Channel::List,
                vane_core::enums::QuotaClass::Incremental,
            )
            .await
            .unwrap();
        let (status, body) = tokio::time::timeout(
            Duration::from_secs(60),
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("/api/v1/organizer/rules/{rule}/plan"),
                Some(TOKEN),
                None,
            ),
        )
        .await
        .unwrap();
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["items"][0]["status"], "READY");
        assert!(fx.storage.download_calls().is_empty());
        let (_, usage) = admin_call(
            fx.app.clone(),
            "GET",
            "/api/v1/settings/policies",
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(usage["resource_usage"]["organizer"]["running"], 0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_drafts_are_ephemeral_and_respect_maintenance() {
    event_cases::with_event_database(|pool|async move {
        let fx=fixture(&pool).await;chains(&fx);
        let account=create_account(&fx.app,"organizer-account").await;
        let id=create(&fx,account).await;
        fx.storage.dirs.lock().unwrap().insert("10".into(),vec![sfile("100","ABP-123-ch.mp4",4_294_967_296,"play1"),sfile("101","ABP-123-ch.srt",100,"play2")]);
        let before=fx.storage.download_calls().len();
        let (status,plan)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/rules/{id}/plan"),Some(TOKEN),None).await;
        assert_eq!(status,200,"{plan}");assert_eq!(plan["items"][0]["status"],"READY");
        assert_eq!(plan["items"][0]["files"][0]["target_name"],"ABP-123-C.mp4");
        let run=plan["run_id"].as_str().unwrap();
        let (status,saved)=admin_call(fx.app.clone(),"GET",&format!("/api/v1/organizer/runs/{run}"),Some(TOKEN),None).await;
        assert_eq!(status,200);assert_eq!(saved,plan);
        for (action,body) in [
            ("execute",json!({"plan_hash":"stale","selected_item_ids":[plan["items"][0]["item_id"]]})),
            ("naming",json!({"plan_hash":"stale","edits":[],"retry_ai":true}))
        ] {
            let (status,error)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/runs/{run}/{action}"),Some(TOKEN),Some(body)).await;
            assert_eq!(status,409,"{error}");
            assert_eq!(error["error"]["code"],"organizer_preview_stale");
        }
        let (_,rules)=admin_call(fx.app.clone(),"GET","/api/v1/organizer/rules",Some(TOKEN),None).await;
        assert!(plan["rule_hash"].is_string());
        assert_eq!(plan["rule_hash"], rules["rules"][0]["rule_hash"]);
        vane_db::repos::recovery::pause(&pool).await.unwrap();
        let (status,blocked)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/runs/{run}/execute"),Some(TOKEN),Some(json!({"plan_hash":plan["plan_hash"],"selected_item_ids":[plan["items"][0]["item_id"]]}))).await;
        assert_eq!(status,409);assert_eq!(blocked["error"]["code"],"recovery_held");
        vane_db::repos::recovery::resume(&pool).await.unwrap();
        assert_eq!(fx.storage.download_calls().len(),before);
        let (_,list)=admin_call(fx.app.clone(),"GET","/api/v1/organizer/rules",Some(TOKEN),None).await;
        assert!(list["rules"][0]["latest_run"].is_null());assert_eq!(plan["draft"],true);assert!(list.get("write_enabled").is_none());
        let (status,updated)=admin_call(fx.app.clone(),"PATCH",&format!("/api/v1/organizer/rules/{id}"),Some(TOKEN),Some(json!({"name":"Renamed rule"}))).await;
        assert_eq!(status,200,"{updated}");assert_eq!(updated["config"]["cleanup_mode"],"DELETE");
        // Persist a custom, ordered capture pipeline; saved previews retain their original configuration.
        let mut config: vane_organizer::OrganizerRuleConfig = serde_json::from_value(updated["config"].clone()).unwrap();
        config.filename_pipeline.steps = vec![vane_organizer::RenameStep { name: "custom".into(), enabled: true, operation: vane_organizer::RenameOperation::Replace { pattern: "^(.*)-ch$".into(), replacement: "${1}-字幕".into(), replace_all: true, require_match: true } }];
        let config_json = serde_json::to_value(&config).unwrap();
        let (status,updated)=admin_call(fx.app.clone(),"PATCH",&format!("/api/v1/organizer/rules/{id}"),Some(TOKEN),Some(json!({"config":config_json}))).await;
        assert_eq!(status,200,"{updated}");assert_eq!(updated["config"],config_json);
        let (status,custom)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/rules/{id}/plan"),Some(TOKEN),None).await;
        assert_eq!(status,200,"{custom}");assert_eq!(custom["items"][0]["files"][0]["target_name"],"ABP-123-字幕.mp4");assert_ne!(custom["plan_hash"],plan["plan_hash"]);
        let (status,restored)=admin_call(fx.app.clone(),"GET",&format!("/api/v1/organizer/runs/{}",custom["run_id"].as_str().unwrap()),Some(TOKEN),None).await;
        assert_eq!(status,200);assert_eq!(restored,custom);
        let (status,original)=admin_call(fx.app.clone(),"GET",&format!("/api/v1/organizer/runs/{run}"),Some(TOKEN),None).await;
        assert_eq!(status,200);assert_eq!(original,plan);
        let (status,_)=admin_call(fx.app.clone(),"DELETE",&format!("/api/v1/organizer/rules/{id}"),Some(TOKEN),None).await;
        assert_eq!(status,204);assert!(organizer::get_plan(&pool,Uuid::parse_str(run).unwrap()).await.unwrap().is_none());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_rejects_root_overlap_wrong_paths_and_busy_rules() {
    event_cases::with_event_database(|pool|async move {
        let fx=fixture(&pool).await;chains(&fx);
        let account=create_account(&fx.app,"organizer-safety").await;
        for patch in [json!({"source_dir_id":"0","source_dir_path":"/"}),json!({"source_dir_id":"00"}),json!({"config":{"filename_pipeline":{"input":"VIDEO_STEM","steps":[{"name":"bad","operation":{"kind":"REPLACE","pattern":"(","replacement":""}}]}}}),json!({"config":{"cleanup_mode":"MOVE_TO_TRASH_DIR"}})] {
            let mut body=draft(account);body.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
            assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/organizer/rules",Some(TOKEN),Some(body)).await.0,400);
        }
        let mut body=draft(account);body["target_dir_id"]=json!("11");body["target_dir_path"]=json!("/Inbox/Child");
        let (status,error)=admin_call(fx.app.clone(),"POST","/api/v1/organizer/rules",Some(TOKEN),Some(body)).await;
        assert_eq!(status,409);assert_eq!(error["error"]["code"],"organizer_root_overlap");
        let mut body=draft(account);body["source_dir_path"]=json!("/Pretend");
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/organizer/rules",Some(TOKEN),Some(body)).await.0,409);
        let id=create(&fx,account).await;
        let guard=PgAdvisoryLockGuard::acquire(&pool,LockDomain::Organizer,id).await.unwrap();
        for method_path in [("POST",format!("/api/v1/organizer/rules/{id}/plan")),("DELETE",format!("/api/v1/organizer/rules/{id}")),("PATCH",format!("/api/v1/organizer/rules/{id}"))] {
            let body=(method_path.0=="PATCH").then(||json!({"name":"Busy"}));
            let (status,error)=admin_call(fx.app.clone(),method_path.0,&method_path.1,Some(TOKEN),body).await;
            assert_eq!(status,409);assert_eq!(error["error"]["code"],"organizer_busy");
        }
        guard.unlock().await.unwrap();
        // Source ownership is checked in both directions, including disabled tasks.
        let (status,error)=admin_call(fx.app.clone(),"POST","/api/v1/sync-tasks",Some(TOKEN),Some(json!({"name":"Overlap","account_id":account.to_string(),"remote_root_id":"11","remote_root_path":"/Inbox/Child","local_root":format!("{}/overlap",fx.root())}))).await;
        assert_eq!(status,409,"{error}");assert_eq!(error["error"]["code"],"organizer_root_overlap");
        std::fs::create_dir_all(format!("{}/archive",fx.root())).unwrap();
        let (status,task)=admin_call(fx.app.clone(),"POST","/api/v1/sync-tasks",Some(TOKEN),Some(json!({"name":"Allowed archive","account_id":account.to_string(),"remote_root_id":"20","remote_root_path":"/Archive","local_root":format!("{}/archive",fx.root())}))).await;
        assert_eq!(status,201,"{task}");
        let (status,error)=admin_call(fx.app.clone(),"PATCH",&format!("/api/v1/organizer/rules/{id}"),Some(TOKEN),Some(json!({"source_dir_id":"20","source_dir_path":"/Archive","target_dir_id":"40","target_dir_path":"/Other"}))).await;
        assert_eq!(status,409,"{error}");
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_upstream_failures_leave_no_partial_plan() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        chains(&fx);
        let account = create_account(&fx.app, "organizer-fault").await;
        let id = create(&fx, account).await;
        fx.storage.dirs.lock().unwrap().insert(
            "10".into(),
            vec![sfile("100", "ABP-123.mp4", 4_294_967_296, "play1")],
        );
        for _ in 0..4 {
            fx.storage.listing_errors.lock().unwrap().push_back(
                vane_drivers::DriverError::Protocol("must-not-echo-secret".into()),
            );
        }
        let (status, error) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/rules/{id}/plan"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 502);
        assert!(!error.to_string().contains("must-not-echo-secret"));
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM organizer_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        fx.storage.listing_errors.lock().unwrap().clear();
        let (status, plan) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/rules/{id}/plan"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200, "{plan}");
        let run = Uuid::parse_str(plan["run_id"].as_str().unwrap()).unwrap();
        assert!(organizer::get_plan(&pool, run).await.unwrap().is_none());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn shared_policy_preserves_inbox_destinations_and_requires_new_auto_consent() {
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await;
        chains(&fx);
        let account=create_account(&fx.app,"shared-policy").await;
        let url="/api/v1/organizer/rules";
        let (code,policy)=admin_call(fx.app.clone(),"POST",url,Some(TOKEN),Some(json!({
            "account_id":account.to_string(),"name":"shared","manual":true,"target_dir_id":"20","target_dir_path":"/Archive"
        }))).await;
        assert_eq!(code,201,"{policy}");
        let uri=format!("{url}/{}",policy["id"].as_str().unwrap());
        let mut ids=vec![];
        for (src,path,dst,target) in [("10","/Inbox","20","/Archive"),("30","/Trash","40","/Other")] {
            let (code,row)=admin_call(fx.app.clone(),"POST",url,Some(TOKEN),Some(json!({
                "account_id":account.to_string(),"name":path,"policy_id":policy["id"],
                "source_dir_id":src,"source_dir_path":path,"target_dir_id":dst,"target_dir_path":target,
                "config":{"auto_execute":true}
            }))).await;
            assert_eq!(code,201,"{row}");
            assert_eq!(row["policy_id"],policy["id"]);
            ids.push(Uuid::parse_str(row["id"].as_str().unwrap()).unwrap());
        }
        for patch in [json!({"enabled":false}),json!({"config":{"cleanup_mode":"DELETE"}})]{
            assert_eq!(admin_call(fx.app.clone(),"PATCH",&uri,Some(TOKEN),Some(patch)).await.0,409);
        }
        assert_eq!(admin_call(fx.app.clone(),"DELETE",&uri,Some(TOKEN),None).await.0,409);
        let (code,result)=admin_call(fx.app.clone(),"PATCH",&uri,Some(TOKEN),Some(json!({"target_dir_id":"40","target_dir_path":"/Other"}))).await;
        assert_eq!(code,200,"{result}");
        let old=organizer::get(&pool,ids[0]).await.unwrap().unwrap();
        assert_eq!(old.target_dir_id,"20");
        assert!(old.rule().unwrap().params().config.auto_execute);
        let change=json!({"config":{"min_video_bytes":1234}});
        let (code,result)=admin_call(fx.app.clone(),"PATCH",&uri,Some(TOKEN),Some(change)).await;
        assert_eq!(code,200,"{result}");
        for (id,target) in ids.iter().zip(["/Archive","/Other"]){
            let row=organizer::get(&pool,*id).await.unwrap().unwrap();
            assert_eq!(row.target_dir_path,target);
            let rule=row.rule().unwrap();
            assert!(!rule.params().config.auto_execute);
            assert_eq!(rule.params().config.min_video_bytes,1234);
        }
        assert_ne!(old.updated_at,organizer::get(&pool,ids[0]).await.unwrap().unwrap().updated_at);
        let stale=json!({"config":old.config_json});
        assert_eq!(admin_call(fx.app.clone(),"PATCH",&format!("{url}/{}",ids[0]),Some(TOKEN),Some(stale)).await.0,409);
        let child_uri=format!("{url}/{}",ids[0]);
        let (code,detached)=admin_call(fx.app.clone(),"PATCH",&child_uri,Some(TOKEN),Some(json!({"policy_id":null}))).await;
        assert_eq!(code,200,"{detached}");
        assert!(detached["policy_id"].is_null());
        assert_eq!(detached["config"]["min_video_bytes"],1234);
        let (code,_)=admin_call(fx.app.clone(),"PATCH",&uri,Some(TOKEN),Some(json!({"config":{"min_video_bytes":4567}}))).await;
        assert_eq!(code,200);
        let (code,linked)=admin_call(fx.app.clone(),"PATCH",&child_uri,Some(TOKEN),Some(json!({"policy_id":policy["id"]}))).await;
        assert_eq!(code,200,"{linked}");
        assert_eq!(linked["config"]["min_video_bytes"],4567);
        assert_ne!(linked["config"]["auto_execute"],true);
        assert_eq!(linked["target_dir_id"],"20");
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM organizer_runs").fetch_one(&pool).await.unwrap(),0);
    }).await;
}

#[tokio::test]
#[ignore]
async fn live_organizer_only_computes_until_explicit_review_and_rejects_source_drift() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        chains(&fx);
        let account = create_account(&fx.app, "live-preview").await;
        let id = create(&fx, account).await;
        let rule = organizer::get(&pool, id)
            .await
            .unwrap()
            .unwrap()
            .rule()
            .unwrap();
        let file = |id: &str, name: &str, size: u64| {
            json!({
                "file_id":id,"parent_id":"10","relative_path":name,"name":name,
                "is_dir":false,"size_bytes":size.to_string()
            })
        };
        let bytes = 4_294_967_296;
        let entries = json!([
            file("100", "ABP-123-ch.mp4", bytes),
            file("101", "ABP-123-ch.zh.srt", 1024)
        ]);
        let edits = json!([{"file_id":"100","folder_name":"Film","file_stem":"Corrected"}]);
        let live =
            json!({"live":true,"config":rule.params().config,"entries":entries,"edits":edits});
        let path = "/api/v1/previews/organizer-rule";
        let guard = PgAdvisoryLockGuard::acquire(&pool, LockDomain::Organizer, id)
            .await
            .unwrap();
        let roots = PgAdvisoryLockGuard::acquire(&pool, LockDomain::SyncRoots, Uuid::nil())
            .await
            .unwrap();
        fx.storage.ancestor_calls.lock().unwrap().clear();
        let (status, result) = admin_call(
            fx.app.clone(),
            "POST",
            path,
            Some(TOKEN),
            Some(live.clone()),
        )
        .await;
        assert_eq!(status, 200, "{result}");
        assert!(result.get("run_id").is_none() && result.get("plan_hash").is_none());
        assert!(result.to_string().contains("Corrected.zh.srt"), "{result}");
        let mut collision = live.clone();
        collision["entries"][1] = file("102", "XYZ-456.mp4", bytes);
        collision["edits"]
            .as_array_mut()
            .unwrap()
            .push(json!({"file_id":"102","folder_name":"Film","file_stem":"Corrected"}));
        let (status, result) =
            admin_call(fx.app.clone(), "POST", path, Some(TOKEN), Some(collision)).await;
        assert_eq!(status, 200);
        assert_eq!(result["items"][0]["status"], "SKIP_PLAN_CONFLICT");
        let mut bad = live;
        bad["edits"][0]["folder_name"] = json!("../escape");
        assert_eq!(
            admin_call(fx.app.clone(), "POST", path, Some(TOKEN), Some(bad))
                .await
                .0,
            400
        );
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        assert!(fx.storage.ancestor_calls.lock().unwrap().is_empty());
        roots.unlock().await.unwrap();
        guard.unlock().await.unwrap();
        let review =
            json!({"rule_hash":rule.fingerprint().unwrap(),"entries":entries,"edits":edits});
        let url = format!("/api/v1/organizer/rules/{id}/plan");
        let source = |size| {
            vec![
                sfile("100", "ABP-123-ch.mp4", size, "play1"),
                sfile("101", "ABP-123-ch.zh.srt", 1024, "play2"),
            ]
        };
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .insert("10".into(), source(bytes + 1));
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &url,
                Some(TOKEN),
                Some(review.clone())
            )
            .await
            .0,
            409
        );
        assert!(organizer::recent(&pool, &[id]).await.unwrap().is_empty());
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .insert("10".into(), source(bytes));
        let (status, saved) =
            admin_call(fx.app.clone(), "POST", &url, Some(TOKEN), Some(review)).await;
        assert_eq!(status, 200, "{saved}");
        assert!(saved["run_id"].is_string());
        assert!(saved.to_string().contains("Corrected.zh.srt"));
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM organizer_runs")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
