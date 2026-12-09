use super::*;
use serde_json::json;
use vane_db::repos::prewarm;
use vane_server::prewarm as worker;

#[tokio::test]
#[ignore]
async fn playback_observation_is_admin_only_and_filters_removed_routes() {
    use vane_core::{ids::MediaServerId, node::NodeId};
    use vane_proxy::usage::{Action, Row};
    let Some(pool) = pg().await else {
        return;
    };
    let fx = fixture(&pool).await;
    let account = create_account(&fx.app, &format!("usage-{}", fx.tag)).await;
    let (task, id) = create_task(&fx.app, account, format!("{}/usage", fx.root()), None).await;
    let (_,server)=admin_call(fx.app.clone(),"POST","/api/v1/media-servers",Some(TOKEN),Some(json!({"name":format!("usage-{}",fx.tag),"server_kind":"EMBY","upstream_url":"http://127.0.0.1:1","api_key":"never-show-me","route_host":format!("{}.test",uuid::Uuid::now_v7())}))).await;
    let server_id = server["id"]
        .as_str()
        .unwrap()
        .parse::<MediaServerId>()
        .unwrap();
    assert_eq!(
        admin_call(
            fx.app.clone(),
            "PUT",
            &format!("/api/v1/sync-tasks/{id}/servers"),
            Some(TOKEN),
            Some(json!([{"media_server_id":server_id.to_string(),"library_id":"lib"}]))
        )
        .await
        .0,
        200
    );
    fx.app
        .proxy
        .usage()
        .record(server_id, Some(task), Action::Redirect);
    fx.app.nodes.record_usage(
        NodeId::new("edge-usage").unwrap(),
        vec![Row {
            server_id: server_id.to_string(),
            task_id: Some(task.to_string()),
            redirects: "9007199254740993".into(),
            origins: "2".into(),
            transcodes: "1".into(),
        }],
    );
    assert_eq!(
        admin_call(fx.app.clone(), "GET", "/api/v1/playback-stats", None, None)
            .await
            .0,
        401
    );
    let (code, body) = admin_call(
        fx.app.clone(),
        "GET",
        "/api/v1/playback-stats",
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(code, 200);
    let rows: Vec<_> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["server_id"] == server_id.to_string())
        .collect();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|r| r["redirects"] == "9007199254740993"));
    assert!(!body.to_string().contains("never-show-me"));
    assert_eq!(
        admin_call(
            fx.app.clone(),
            "DELETE",
            &format!("/api/v1/media-servers/{server_id}"),
            Some(TOKEN),
            None
        )
        .await
        .0,
        204
    );
    let (_, body) = admin_call(
        fx.app.clone(),
        "GET",
        "/api/v1/playback-stats",
        Some(TOKEN),
        None,
    )
    .await;
    assert!(
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["server_id"] != server_id.to_string())
    );
}

#[tokio::test]
#[ignore]
async fn task_options_api_retains_omitted_policy_and_rejects_invalid_input() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        // Configuration assertions own dispatch; no periodic worker may allocate a run.
        vane_server::library::suspend_for_test(&fx.app).await;
        let account = create_account(&fx.app, &format!("filters-{}", fx.tag)).await;
        let (_, id) = create_task(&fx.app, account, format!("{}/lib", fx.root()), None).await;
        let uri = format!("/api/v1/sync-tasks/{id}");
        let options = json!({"exclude_dirs":["Extras"],"min_video_bytes":1,"download_nfo":false});
        let (code, body) = admin_call(
            fx.app.clone(),
            "PATCH",
            &uri,
            Some(TOKEN),
            Some(json!({"sync_options":options})),
        )
        .await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(body["sync_options"]["exclude_dirs"], json!(["Extras"]));
        assert_eq!(body["sync_options"]["download_images"], true);
        let (code, body) = admin_call(
            fx.app.clone(),
            "PATCH",
            &uri,
            Some(TOKEN),
            Some(json!({"name":format!("renamed-{}",fx.tag)})),
        )
        .await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(body["sync_options"]["download_nfo"], false);
        for invalid in [
            json!({"exclude_dirs":["../"]}),
            json!({"min_video_bytes":1099511627777u64}),
            json!({"unknown":true}),
        ] {
            assert!(matches!(
                admin_call(
                    fx.app.clone(),
                    "PATCH",
                    &uri,
                    Some(TOKEN),
                    Some(json!({"sync_options":invalid}))
                )
                .await
                .0,
                400 | 422
            ));
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn automatic_prewarm_only_probes_new_targets_after_refresh_and_obeys_pacing() {
    use vane_sync::RefreshNotifier;
    for (kind, prefix) in [("EMBY", "/emby"), ("JELLYFIN", "")] {
        event_cases::with_event_database(move |pool| async move {
            let fx = fixture(&pool).await;
        let account = create_account(&fx.app, &format!("auto-{}", fx.tag)).await;
        let (task, id) = create_task(&fx.app, account, format!("{}/lib", fx.root()), None).await;
        set_listing(
            &fx.storage,
            vec![sfile("7001", "A.mkv", 100 * 1024 * 1024, "pca")],
        );
        fx.app
            .engine
            .run_scoped_full(task, "", vane_sync::RunOptions::default())
            .await
            .unwrap();
        let up = MockServer::start().await;
        let (_,server)=admin_call(fx.app.clone(),"POST","/api/v1/media-servers",Some(TOKEN),Some(json!({"name":format!("auto-{}",fx.tag),"server_kind":kind,"upstream_url":up.uri(),"api_key":"auto-secret","route_host":format!("{}.test",uuid::Uuid::now_v7())}))).await;
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "PUT",
                &format!("/api/v1/sync-tasks/{id}/servers"),
                Some(TOKEN),
                Some(json!([{"media_server_id":server["id"],"library_id":"lib1"}]))
            )
            .await
            .0,
            200
        );
        let uri = format!("/api/v1/sync-tasks/{id}/prewarm");
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "PUT",
                &uri,
                Some(TOKEN),
                Some(json!({"auto_new":true,"interval_secs":10}))
            )
            .await
            .0,
            200
        );
        set_listing(
            &fx.storage,
            vec![
                sfile("7001", "A.mkv", 100 * 1024 * 1024, "pca"),
                sfile("7002", "B.mkv", 100 * 1024 * 1024, "pcb"),
            ],
        );
        fx.app
            .engine
            .reserve_single_event(
                task,
                vane_sync::events::EventRequest {
                    directory_id: "0".into(),
                    recursive: true,
                },
            )
            .await
            .unwrap()
            .run()
            .await
            .unwrap();
        assert_eq!(prewarm::target_count(&pool, task).await.unwrap(), 1);
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ready.clone();
        let root = fx.root();
        Mock::given(method("GET")).and(path(format!("{prefix}/Items"))).respond_with(move |req:&wiremock::Request| {
            let item=|name:&str,key:&str|json!({"Id":name,"Path":format!("{root}/lib/{name}.strm"),"MediaSources":[{"Id":format!("s-{name}"),"Path":format!("http://vane.lan:19798/p/115/{key}.mkv"),"MediaStreams":if flag.load(std::sync::atomic::Ordering::SeqCst) && name=="B" { json!([{"Type":"Video","Codec":"hevc","Width":3840,"Height":2160,"VideoRange":"HDR"},{"Type":"Audio","Codec":"aac","Channels":2,"SampleRate":48000}]) }else{json!([])}}]});
            let ids=req.url.query_pairs().find(|(key,_)|key=="Ids").map(|(_,value)|value.into_owned());
            let items=if ids.as_deref()==Some("B") {vec![item("B","pcb")]} else {vec![item("A","pca"),item("B","pcb")]};
            ResponseTemplate::new(200).set_body_json(json!({"Items":items,"TotalRecordCount":2}))
        }).mount(&up).await;
        let flag = ready.clone();
        Mock::given(method("POST"))
            .and(path(format!("{prefix}/Items/B/PlaybackInfo")))
            .respond_with(move |_: &wiremock::Request| {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(json!({}))
            })
            .expect(1)
            .mount(&up)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{prefix}/Items/lib1/Refresh")))
            .respond_with(ResponseTemplate::new(204))
            .mount(&up)
            .await;
        worker::targeted_step(&fx.app, task).await.unwrap();
        assert!(up.received_requests().await.unwrap().is_empty());
        vane_server::media::MediaLibraryNotifier::new(pool.clone(), fx.app.key.clone(), fx.app.media_control.clone(), vane_jobs::capacity::Capacity::new(1, 4))
            .refresh(task)
            .await;
        assert!(!ready.load(std::sync::atomic::Ordering::SeqCst));
        sqlx::query(
            "UPDATE prewarm_targets SET ready_at=NOW()-INTERVAL '1 second' WHERE task_id=$1",
        )
        .bind(task.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE task_prewarm SET auto_next_at=NOW()+INTERVAL '1 hour' WHERE task_id=$1",
        )
        .bind(task.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        worker::targeted_step(&fx.app, task).await.unwrap();
        assert!(!ready.load(std::sync::atomic::Ordering::SeqCst));
        sqlx::query("UPDATE task_prewarm SET auto_next_at=NULL WHERE task_id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        // Prior discovery misses are not proof that this queued file vanished.
        sqlx::query("UPDATE prewarm_targets SET attempts=6 WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        worker::targeted_step(&fx.app, task).await.unwrap();
        assert!(ready.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(prewarm::target_count(&pool, task).await.unwrap(), 0);
        assert!(!prewarm::get(&pool, task).await.unwrap().unwrap().enabled);
        assert!(
            up.received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| !r.url.path().contains("/A/PlaybackInfo"))
        );
            fx.app.shutdown(Duration::ZERO).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn event_batch_changes_only_selected_task_and_directory_uses_live_ancestry() {
    let Some(pool) = pg().await else { return };
    let fx = fixture(&pool).await;
    let account = create_account(&fx.app, &format!("batch-{}", fx.tag)).await;
    let (task, id) = create_task(&fx.app, account, format!("{}/lib", fx.root()), None).await;
    let job = uuid::Uuid::now_v7();
    let pending = uuid::Uuid::now_v7();
    for (id, is_pending) in [(job, false), (pending, true)] {
        sqlx::query("INSERT INTO task_event_jobs(id,task_id,file_id,hint,pending,needs_review) VALUES($1,$2,$3,$4,$5,TRUE)")
            .bind(id).bind(task.as_uuid()).bind(if is_pending {"101"}else{"102"}).bind(json!({"parent_id":"12","name":"old"})).bind(is_pending).execute(&pool).await.unwrap();
    }
    *fx.storage.ancestors.lock().unwrap() = Some(vec![(
        "12".into(),
        vec![("0".into(), "".into()), ("12".into(), "Renamed".into())],
    )]);
    let uri = format!("/api/v1/sync-tasks/{id}/events");
    let (code, body) = admin_call(
        fx.app.clone(),
        "GET",
        &format!("{uri}/{job}/directory"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["directory"], "Renamed");
    let (code, body) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("{uri}/batch"),
        Some(TOKEN),
        Some(json!({"ids":[job,pending,uuid::Uuid::now_v7()],"action":"dismiss"})),
    )
    .await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["changed"], 1);
    assert_eq!(body["skipped"], 2);
    assert!(
        vane_db::repos::events::job(&pool, task, pending)
            .await
            .unwrap()
            .unwrap()
            .pending
    );
    fx.app.shutdown(Duration::ZERO).await;
}
