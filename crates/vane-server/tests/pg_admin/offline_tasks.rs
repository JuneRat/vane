use super::*;
use serde_json::json;
use tower::ServiceExt;
use wiremock::matchers::{body_string_contains, header, query_param};

const HASH: &str = "0123456789abcdef0123456789abcdef012";
fn page_body(page: u32) -> serde_json::Value {
    json!({"state":true,"code":0,"data":{"page":page,"page_count":2,"count":31,"tasks":[{
        "info_hash":HASH,"name":"云下载测试","status":1,"percentDone":14.16,"size":"9007199254740993",
        "file_id":"9007199254740995","wp_path_id":"9007199254740997","add_time":0,"last_update":1796400000,
        "url":"https://user:SECRET@example.com/test", "access_token":"SECRET"
    }]}})
}

#[tokio::test]
#[ignore]
async fn offline_tasks_validate_authorization_inputs_and_cache_each_account_version() {
    event_cases::with_event_database(|pool| async move {
        let (fx,wire)=fixture_with(&pool,|wire|Box::pin(mount_instant_flow(wire))).await;
        let app=fx.app.clone();
        let id=create_account(&app,"offline-list").await;
        wire.reset().await;
        let uri=format!("/api/v1/accounts/{id}/offline-tasks");
        assert_eq!(admin_call(app.clone(),"GET",&uri,None,None).await.0,401);
        for suffix in ["?page=0","?page=1000001","?page=-1","?page=1&unknown=true"] {
            assert_eq!(admin_call(app.clone(),"GET",&(uri.clone()+suffix),Some(TOKEN),None).await.0,400);
        }
        for (body,status) in [(json!({"urls":[]}),400),(json!({"urls":["https://example.com","https://example.com"]}),400),(json!({"urls":["https://example.com"],"wp_path_id":"-1"}),400),(json!({"urls":["https://example.com"],"del_source_file":1}),400)] {
            assert_eq!(admin_call(app.clone(),"POST",&uri,Some(TOKEN),Some(body)).await.0,status);
        }
        for body in [json!({"urls":"https://user:SECRET@example.com"}),json!({"urls":["https://example.com"],"wp_path_id":{"SECRET":1}}),json!({"SECRET":"value"})] {
            let result=admin_call(app.clone(),"POST",&uri,Some(TOKEN),Some(body)).await;
            assert_eq!(result.0,400); assert!(!result.1.to_string().contains("SECRET"));
        }
        assert_eq!(admin_call(app.clone(),"DELETE",&(uri.clone()+"/bad"),Some(TOKEN),None).await.0,400);
        for (body,status) in [(json!({"scope":"ALL"}),400),(json!({"scope":"COMPLETED","flag":4}),400),(json!({"scope":"FAILED","del_source_file":1}),400)] {
            assert_eq!(admin_call(app.clone(),"POST",&(uri.clone()+"/clear"),Some(TOKEN),Some(body)).await.0,status);
        }
        assert!(wire.received_requests().await.unwrap().is_empty());
        Mock::given(method("GET")).and(path("/open/offline/get_task_list")).and(query_param("page","1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(page_body(1))).expect(1).mount(&wire).await;
        let (left,right)=tokio::join!(admin_call(app.clone(),"GET",&uri,Some(TOKEN),None),admin_call(app.clone(),"GET",&uri,Some(TOKEN),None));
        assert_eq!(left,right); assert_eq!(left.0,200);
        assert_eq!(left.1["next_page"],"2"); assert_eq!(left.1["count"],"31");
        let home = "/api/v1/overview/recent";
        let (code, snapshot) = admin_call(app.clone(),"GET",home,Some(TOKEN),None).await;
        assert_eq!(code, 200);
        assert_eq!(snapshot["downloads"],json!([{"name":"云下载测试","account_id":id.as_uuid(),
            "status":"DOWNLOADING","percent_done":14.16,"added_at":null,"observed_at":left.1["updated_at"]}]));
        assert_eq!(left.1["tasks"][0]["info_hash"],HASH);
        assert_eq!(left.1["tasks"][0]["status"],"DOWNLOADING"); assert_eq!(left.1["tasks"][0]["percent_done"],14.16);
        assert_eq!(left.1["tasks"][0]["size_bytes"],"9007199254740993");
        assert_eq!(left.1["tasks"][0]["file_id"],"9007199254740995");
        assert!(left.1["tasks"][0]["added_at"].is_null());
        assert!(left.1["tasks"][0]["updated_at"].is_string());
        assert!(!left.1.to_string().contains("SECRET"));
        assert!(left.1["tasks"][0].get("url").is_none());
        let response=vane_server::admin::router(app.clone()).oneshot(http::Request::builder().uri(&uri).header("authorization",format!("Bearer {TOKEN}")).body(axum::body::Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.headers()["cache-control"],"no-store");
        wire.verify().await; wire.reset().await;
        Mock::given(method("GET")).and(path("/open/offline/get_task_list")).and(query_param("page","2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(page_body(2))).expect(1).mount(&wire).await;
        let second=admin_call(app.clone(),"GET",&(uri.clone()+"?page=2"),Some(TOKEN),None).await;
        assert!(second.1["next_page"].is_null());
        assert_eq!(admin_call(app.clone(),"GET",&uri,Some(TOKEN),None).await,left);
        wire.verify().await; wire.reset().await;
        mount_instant_flow(&wire).await;
        let other=fx.insert_account("offline-other").await;
        wire.reset().await;
        Mock::given(path("/open/offline/get_task_list")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":{"page":1,"page_count":0,"count":0,"tasks":[]}}))).expect(1).mount(&wire).await;
        let isolated=admin_call(app.clone(),"GET",&format!("/api/v1/accounts/{other}/offline-tasks"),Some(TOKEN),None).await;
        assert_eq!(isolated.1["count"],"0");
        wire.verify().await; wire.reset().await;
        sqlx::query("UPDATE accounts SET token_version=token_version+1 WHERE id=$1").bind(id.as_uuid()).execute(&pool).await.unwrap();
        Mock::given(path("/open/offline/get_task_list")).respond_with(ResponseTemplate::new(400).set_body_string("SECRET")).expect(1).mount(&wire).await;
        let (code, snapshot) = admin_call(app.clone(),"GET",home,Some(TOKEN),None).await;
        assert_eq!(code, 200);
        assert_eq!(snapshot["downloads"],json!([]));
        let unavailable=admin_call(app.clone(),"GET",&uri,Some(TOKEN),None).await;
        assert!(unavailable.1["error"].is_string()); assert!(unavailable.1["tasks"].as_array().unwrap().is_empty());
        assert!(unavailable.1["updated_at"].is_null()); assert!(!unavailable.1.to_string().contains("SECRET"));
        assert_eq!(admin_call(app.clone(),"GET",&uri,Some(TOKEN),None).await,unavailable);
        wire.verify().await; wire.reset().await;
        for status in ["DISABLED","REAUTH_REQUIRED"] {
            sqlx::query("UPDATE accounts SET status=$2 WHERE id=$1").bind(id.as_uuid()).bind(status).execute(&pool).await.unwrap();
            for (method,suffix,body) in [("GET","",None),("POST","",Some(json!({"urls":["https://example.com"]}))),("DELETE",format!("/{HASH}").as_str(),None),("POST","/clear",Some(json!({"scope":"FAILED"})))] {
                assert_eq!(admin_call(app.clone(),method,&(uri.clone()+suffix),Some(TOKEN),body).await.0,409);
            }
        }
        assert!(wire.received_requests().await.unwrap().is_empty());
        app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn offline_list_failures_keep_the_same_version_snapshot_and_timestamp() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let app = fx.app.clone();
        let id = fx.insert_account("offline-stale").await;
        let uri = format!("/api/v1/accounts/{id}/offline-tasks");
        wire.reset().await;
        Mock::given(path("/open/offline/get_task_list"))
            .respond_with(ResponseTemplate::new(200).set_body_json(page_body(1)))
            .expect(1)
            .mount(&wire)
            .await;
        let original = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        wire.verify().await;
        wire.reset().await;
        assert_eq!(original.0, 200);
        assert_eq!(original.1["tasks"][0]["info_hash"], HASH);
        assert!(original.1["updated_at"].is_string());
        // Only advance between calls. SQL and HTTP timeouts run on real time.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::time::resume();
        Mock::given(path("/open/offline/get_task_list"))
            .respond_with(ResponseTemplate::new(400).set_body_string("SECRET"))
            .expect(1)
            .mount(&wire)
            .await;
        let failed = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(failed.1["tasks"], original.1["tasks"]);
        assert_eq!(failed.1["updated_at"], original.1["updated_at"]);
        assert!(failed.1["error"].is_string());
        assert!(!failed.1.to_string().contains("SECRET"));
        assert_eq!(
            admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await,
            failed
        );
        wire.verify().await;
        app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn offline_writes_preserve_files_report_partial_results_and_invalidate_cached_pages() {
    event_cases::with_event_database(|pool|async move {
        let (fx,wire)=fixture_with(&pool,|wire|Box::pin(mount_instant_flow(wire))).await;
        let app=fx.app.clone(); let id=create_account(&app,"offline-writes").await;
        wire.reset().await;
        let uri=format!("/api/v1/accounts/{id}/offline-tasks");
        Mock::given(path("/open/offline/get_task_list")).respond_with(ResponseTemplate::new(200).set_body_json(page_body(1))).expect(2).mount(&wire).await;
        assert_eq!(admin_call(app.clone(),"GET",&uri,Some(TOKEN),None).await.0,200);
        Mock::given(method("POST")).and(path("/open/offline/add_task_urls"))
            .and(body_string_contains("name=\"urls\"\r\n\r\nhttps://example.com/a?signature=SECRET\nhttps://example.com/b\r\n"))
            .and(body_string_contains("name=\"wp_path_id\"\r\n\r\n9007199254740993\r\n"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":[
                {"state":false,"code":1000012,"message":"SECRET","url":"https://example.com/b"},
                {"state":true,"code":0,"url":"https://example.com/a?signature=SECRET","info_hash":HASH}
            ]}))).expect(1).mount(&wire).await;
        let added=admin_call(app.clone(),"POST",&uri,Some(TOKEN),Some(json!({"urls":["https://example.com/a?signature=SECRET","https://example.com/b"],"wp_path_id":"9007199254740993"}))).await;
        assert_eq!(added.0,200); assert_eq!(added.1["results"][0]["success"],true);
        assert_eq!(added.1["results"][0]["info_hash"],HASH);
        assert_eq!(added.1["results"][1]["index"],1); assert_eq!(added.1["results"][1]["success"],false);
        assert_eq!(added.1["results"][1]["message"],"115 云下载配额已用完");
        assert!(!added.1.to_string().contains("SECRET"));
        assert_eq!(admin_call(app.clone(),"GET",&uri,Some(TOKEN),None).await.0,200);
        wire.verify().await; wire.reset().await;
        Mock::given(method("POST")).and(path("/open/offline/del_task"))
            .and(body_string_contains(format!("name=\"info_hash\"\r\n\r\n{HASH}\r\n")))
            .and(body_string_contains("name=\"del_source_file\"\r\n\r\n0\r\n"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":[]}))).expect(1).mount(&wire).await;
        assert_eq!(admin_call(app.clone(),"DELETE",&(uri.clone()+&format!("/{HASH}")),Some(TOKEN),None).await.0,204);
        for (scope,flag) in [("COMPLETED","0"),("FAILED","2")] {
            Mock::given(method("POST")).and(path("/open/offline/clear_task"))
                .and(body_string_contains(format!("name=\"flag\"\r\n\r\n{flag}\r\n")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":[]}))).expect(1).mount(&wire).await;
            assert_eq!(admin_call(app.clone(),"POST",&(uri.clone()+"/clear"),Some(TOKEN),Some(json!({"scope":scope}))).await.0,204);
        }
        for request in wire.received_requests().await.unwrap() { assert!(!request.headers.contains_key("cookie")); }
        wire.verify().await;
        app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn offline_add_never_replays_uncertain_server_or_protocol_outcomes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let app = fx.app.clone();
        let id = create_account(&app, "offline-uncertain").await;
        let uri = format!("/api/v1/accounts/{id}/offline-tasks");
        for response in [
            ResponseTemplate::new(503).set_body_string("SECRET"),
            ResponseTemplate::new(503)
                .set_body_json(json!({"state":false,"code":40140125,"message":"SECRET"})),
            ResponseTemplate::new(200).set_body_string("SECRET"),
            ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":[]})),
        ] {
            wire.reset().await;
            Mock::given(path("/open/offline/get_task_list"))
                .respond_with(ResponseTemplate::new(200).set_body_json(page_body(1)))
                .expect(2)
                .mount(&wire)
                .await;
            admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
            Mock::given(path("/open/offline/add_task_urls"))
                .respond_with(response)
                .expect(1)
                .mount(&wire)
                .await;
            let result = admin_call(
                app.clone(),
                "POST",
                &uri,
                Some(TOKEN),
                Some(json!({"urls":["https://example.com/SECRET"]})),
            )
            .await;
            assert_eq!(result.0, 502);
            assert_eq!(result.1["error"]["code"], "offline_outcome_unknown");
            assert!(!result.1.to_string().contains("SECRET"));
            admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
            wire.verify().await;
            // Drop the page for the next subcase without relying on wall time.
            sqlx::query("UPDATE accounts SET token_version=token_version+1 WHERE id=$1")
                .bind(id.as_uuid())
                .execute(&pool)
                .await
                .unwrap();
        }
        app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn offline_mutations_refresh_expired_tokens_and_apply_shared_rate_limit_cooldown() {
    event_cases::with_event_database(|pool|async move {
        let (fx,wire)=fixture_with(&pool,|wire|Box::pin(mount_instant_flow(wire))).await;
        let app=fx.app.clone(); let id=create_account(&app,"offline-refresh-write").await;
        let uri=format!("/api/v1/accounts/{id}/offline-tasks");
        wire.reset().await;
        fx.storage.queue_refresh(Ok(tokens("AT-ROTATED","RT-ROTATED")));
        Mock::given(path("/open/offline/add_task_urls")).and(header("authorization","Bearer AT-NEW"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":false,"code":40140125,"message":"SECRET"}))).expect(1).mount(&wire).await;
        Mock::given(path("/open/offline/add_task_urls")).and(header("authorization","Bearer AT-ROTATED"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":[{"state":true,"code":0,"url":"https://example.com","info_hash":HASH}]}))).expect(1).mount(&wire).await;
        assert_eq!(admin_call(app.clone(),"POST",&uri,Some(TOKEN),Some(json!({"urls":["https://example.com"]}))).await.1["results"][0]["success"],true);
        assert_eq!(fx.storage.refresh_calls(),1);
        wire.verify().await; wire.reset().await;
        Mock::given(path("/open/offline/clear_task")).respond_with(ResponseTemplate::new(429)).expect(1).mount(&wire).await;
        let limited=admin_call(app.clone(),"POST",&(uri.clone()+"/clear"),Some(TOKEN),Some(json!({"scope":"FAILED"}))).await;
        assert_eq!(limited.0,429);
        let quota=accounts::quota_state(&pool,id).await.unwrap().unwrap();
        assert!(quota.sync_cooldown_until.is_some()); assert!(quota.playback_cooldown_until.is_none());
        assert!(app.governor.retry_after(id,vane_library_adapter::Domain::Sync).is_some());
        // List and all writes share the breaker, even after invalidating a page.
        assert!(admin_call(app.clone(),"GET",&uri,Some(TOKEN),None).await.1["error"].is_string());
        assert_eq!(admin_call(app.clone(),"DELETE",&(uri.clone()+&format!("/{HASH}")),Some(TOKEN),None).await.0,429);
        wire.verify().await;
        app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn offline_tasks_log_transitions_once_across_pages_without_persisting_sources() {
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::prelude::*;
    event_cases::with_event_database(|pool|async move {
        let (fx,wire)=fixture_with(&pool,|wire|Box::pin(mount_instant_flow(wire))).await;
        let app=fx.app.clone();
        let id=create_account(&app,"offline-log").await;
        wire.reset().await;
        let uri=format!("/api/v1/accounts/{id}/offline-tasks");
        let dir=tempfile::tempdir().unwrap();
        let journal=app.logs.start_archive(dir.path(),pool.clone()).await;
        let link="https://example.com/a?signature=SECRET";
        Mock::given(method("POST")).and(path("/open/offline/add_task_urls"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":[{"state":true,"code":0,"url":link,"info_hash":HASH}]}))).expect(1).mount(&wire).await;
        let (code,_)=admin_call(app.clone(),"POST",&uri,Some(TOKEN),Some(json!({"urls":[link]})))
            .with_subscriber(tracing_subscriber::registry().with(app.logs.layer())).await;
        assert_eq!(code,200);
        for n in [1,2] {
            let mut body=page_body(n);
            body["data"]["tasks"][0]["status"]=json!(n);
            Mock::given(method("GET")).and(path("/open/offline/get_task_list")).and(query_param("page",n.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(body)).expect(1).mount(&wire).await;
            for _ in 0..2{
                let (code,_)=admin_call(app.clone(),"GET",&format!("{uri}?page={n}"),Some(TOKEN),None)
                    .with_subscriber(tracing_subscriber::registry().with(app.logs.layer())).await;
                assert_eq!(code,200);
            }
        }
        let (_,logs)=admin_call(app.clone(),"GET","/api/v1/logs?category=cloud",Some(TOKEN),None).await;
        let rows=logs["items"].as_array().unwrap();
        for message in ["cloud download submitted","cloud download started","cloud download completed"]{
            assert_eq!(rows.iter().filter(|row| row["message"]==message).count(),1);
        }
        assert!(rows.iter().any(|r|r["title"]=="云下载测试" && r["message"]=="cloud download completed"));
        journal.finish().await;
        let archive=std::fs::read_to_string(dir.path().join("vane-activity-v1.json")).unwrap();
        for secret in [HASH,"SECRET","example.com"]{
            assert!(!logs.to_string().contains(secret) && !archive.contains(secret));
        }
        assert!(!archive.contains("云下载测试"));
        wire.verify().await;
        app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn restricted_push_pins_destination_and_replays_only_matching_receipts() {
    event_cases::with_event_database(|pool|async move{
 let (fx,wire)=fixture_with(&pool,|wire|Box::pin(mount_instant_flow(wire))).await;
 let app=&fx.app;
 let account=fx.insert_account("push").await;
 let (_,task)=create_task(app,account,format!("{}/out",fx.root()),None).await;
 let grant=json!({"account_id":account.as_uuid(),"target":format!("sync:{task}"),"directory_id":"0","use_default":true});
 let issue=|scopes|admin_call(app.clone(),"POST","/api/v1/api-keys",Some(TOKEN),Some(json!({"name":"integration","scopes":scopes,"push":grant})));
 assert_eq!(issue(json!(["download_push","admin"])).await.0,400);
 let (code,key)=issue(json!(["download_push"])).await;
 assert_eq!(code,201);
 let bearer=key["token"].as_str().unwrap();
 assert_eq!(admin_call(app.clone(),"GET","/api/v1/accounts",Some(bearer),None).await.0,401);
 assert_eq!(admin_call(app.clone(),"GET","/api/v1/push/targets",Some(bearer),None).await.0,200);
 assert_eq!(admin_call(app.clone(),"POST","/api/v1/push/downloads",Some(bearer),Some(json!({"target":"dir:1","urls":["https://example.com/a"]}))).await.0,400);
 Mock::given(method("POST")).and(path("/open/offline/add_task_urls"))
 .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":[{"state":true,"code":0,"url":"https://example.com/a","info_hash":HASH}]}))).expect(1).mount(&wire).await;
 let send=|link:&'static str|async move{
 let req=axum::http::Request::builder().method("POST").uri("/api/v1/push/downloads").header("Authorization",format!("Bearer {bearer}")).header("Idempotency-Key","once").header("Content-Type","application/json").body(axum::body::Body::from(json!({"urls":[link]}).to_string())).unwrap();
 let res=vane_server::admin::router(app.clone()).oneshot(req).await.unwrap();
 let status=res.status().as_u16();
 let body=http_body_util::BodyExt::collect(res.into_body()).await.unwrap().to_bytes();
 (status,serde_json::from_slice::<serde_json::Value>(&body).unwrap())
 };
 let first=send("https://example.com/a").await;
 assert_eq!(first.1["results"][0]["status"],"accepted","{:?}",first);
 assert_eq!(first,send("https://example.com/a").await);
 assert_eq!(send("https://example.com/b").await.0,409);
 sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1").bind(task).execute(&pool).await.unwrap();
 assert_eq!(admin_call(app.clone(),"GET","/api/v1/push/targets",Some(bearer),None).await.0,400);
 app.shutdown(Duration::from_secs(1)).await;
 }).await;
}
