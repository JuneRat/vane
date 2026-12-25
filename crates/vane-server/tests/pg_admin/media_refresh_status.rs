use super::*;
use serde_json::{Value, json};

async fn view(app: &Arc<vane_server::App>, task: TaskId) -> Value {
    let (code, body) = admin_call(
        app.clone(),
        "GET",
        &format!("/api/v1/sync-tasks/{}/media-refresh", task.as_uuid()),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(code, 200, "{body}");
    body
}
fn item(body: &Value, server: MediaServerId) -> &Value {
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["media_server_id"] == server.as_uuid().to_string())
        .unwrap()
}
async fn inventory(pool: &PgPool, task: TaskId) -> Value {
    sqlx::query_scalar("SELECT COALESCE(jsonb_agg(to_jsonb(q) ORDER BY media_server_id),'[]'::jsonb) FROM media_refresh_intents q WHERE task_id=$1")
        .bind(task.as_uuid()).fetch_one(pool).await.unwrap()
}

#[tokio::test]
#[ignore]
async fn refresh_status_preserves_partial_results_new_work_and_restart_deadlines() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, up, first) = setup(&pool, ServerKind::Emby).await;
        let second = MediaServer::register(
            "second",
            ServerKind::Jellyfin,
            UpstreamUrl::new(&up.uri()).unwrap(),
            SecretString::new("second-secret"),
            Some("second.test"),
            None,
            vec![],
        )
        .unwrap();
        media_servers::insert(&pool, &second, &fx.app.key)
            .await
            .unwrap();
        media_servers::set_task_bindings(
            &pool,
            task,
            &[(first, Some("42")), (second.id(), Some("9007199254740993"))],
        )
        .await
        .unwrap();
        let endpoint = format!("/api/v1/sync-tasks/{}/media-refresh", task.as_uuid());
        assert_eq!(
            admin_call(fx.app.clone(), "GET", &endpoint, None, None)
                .await
                .0,
            401
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "GET",
                &format!("/api/v1/sync-tasks/{}/media-refresh", uuid::Uuid::now_v7()),
                Some(TOKEN),
                None
            )
            .await
            .0,
            404
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "GET",
                &format!("{endpoint}?after=invalid"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            400
        );
        let idle = view(&fx.app, task).await;
        assert_eq!(item(&idle, first)["state"], "idle");
        let id = queue(&pool, task, uuid::Uuid::now_v7()).await;
        let store = PgRefreshStore::new(pool.clone(), fx.app.key.clone());
        for candidate in store.candidates(16, &[]).await.unwrap() {
            let work = store.load(candidate).await.unwrap().unwrap();
            assert!(store.start(&work).await.unwrap());
            let outcome = if work.binding().server().id() == first {
                RefreshOutcome::Accepted(time::OffsetDateTime::now_utc())
            } else {
                RefreshOutcome::Retry
            };
            assert!(store.settle(&work, outcome).await.unwrap());
        }
        let before = inventory(&pool, task).await;
        let body = view(&fx.app, task).await;
        assert_eq!(item(&body, first)["state"], "accepted");
        assert!(item(&body, first)["next_attempt_at"].is_null());
        let retry = item(&body, second.id());
        assert_eq!(retry["state"], "retry");
        assert_eq!(retry["library_id"], "9007199254740993");
        assert!(retry["next_attempt_at"].as_str().is_some());
        assert_eq!(inventory(&pool, task).await, before);
        assert!(!body.to_string().contains("secret"));
        assert!(!body.to_string().contains("refresh-key"));
        assert!(!body.to_string().contains(&up.uri()));
        let env = fx.env.clone();
        let open115 = fx.app.open115.clone();
        let storage = fx.storage.clone();
        let events = fx.app.web115.clone();
        fx.app.shutdown(Duration::from_secs(1)).await;
        let Fixture { app: old, _dir, .. } = fx;
        drop(old);
        let restarted =
            bootstrap_app_with_services(env, open115, storage, Some(events), None).await;
        vane_server::media::suspend_for_test(&restarted).await;
        assert_eq!(view(&restarted, task).await, body);
        queue(&pool, task, uuid::Uuid::now_v7()).await;
        let pending = view(&restarted, task).await;
        assert_eq!(item(&pending, first)["state"], "pending");
        assert_eq!(item(&pending, first)["last_result"], "accepted");
        let work = store.load(id).await.unwrap().unwrap();
        assert!(store.start(&work).await.unwrap());
        queue(&pool, task, uuid::Uuid::now_v7()).await;
        let sending = view(&restarted, task).await;
        assert_eq!(item(&sending, first)["state"], "sending");
        assert_eq!(item(&sending, first)["newer_pending"], true);
        assert!(item(&sending, first)["next_attempt_at"].is_null());
        sqlx::query(
            "UPDATE media_refresh_intents SET sending_at=NOW()-interval '3 minutes' WHERE id=$1",
        )
        .bind(id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let before = inventory(&pool, task).await;
        assert_eq!(
            item(&view(&restarted, task).await, first)["state"],
            "unknown"
        );
        assert_eq!(
            inventory(&pool, task).await,
            before,
            "reading stale sends must not settle them"
        );
        assert!(up.received_requests().await.unwrap().is_empty());
        restarted.shutdown(Duration::from_secs(1)).await;
        drop(_dir);
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn refresh_status_reports_current_configuration_and_recovery_blockers_without_writes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, up, server) = setup(&pool, ServerKind::Emby).await;
        queue(&pool, task, uuid::Uuid::now_v7()).await;
        sqlx::query("UPDATE sync_tasks SET enabled=FALSE WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE media_servers SET enabled=FALSE WHERE id=$1")
            .bind(server.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO recovery_admission(singleton,held) VALUES(TRUE,TRUE)")
            .execute(&pool)
            .await
            .unwrap();
        let before = inventory(&pool, task).await;
        let body = view(&fx.app, task).await;
        assert_eq!(
            item(&body, server)["blocked_by"],
            json!(["recovery_held", "task_disabled", "server_disabled"])
        );
        assert!(item(&body, server)["next_attempt_at"].is_null());
        assert_eq!(inventory(&pool, task).await, before);
        sqlx::query("DELETE FROM recovery_admission")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE sync_tasks SET enabled=TRUE WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE media_servers SET enabled=TRUE,api_key_enc=$2 WHERE id=$1")
            .bind(server.as_uuid())
            .bind(b"unreadable-secret".to_vec())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE task_media_servers SET library_id='invalid/secret' WHERE task_id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let body = view(&fx.app, task).await;
        assert_eq!(
            item(&body, server)["blocked_by"],
            json!(["invalid_configuration"])
        );
        assert!(item(&body, server)["next_attempt_at"].is_null());
        assert!(item(&body, server)["library_id"].is_null());
        assert!(!body.to_string().contains("secret"));
        sqlx::query("UPDATE sync_tasks SET enabled=FALSE WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            item(&view(&fx.app, task).await, server)["blocked_by"],
            json!(["task_disabled", "invalid_configuration"])
        );
        media_servers::set_task_bindings(&pool, task, &[])
            .await
            .unwrap();
        assert_eq!(view(&fx.app, task).await["items"], json!([]));
        assert!(up.received_requests().await.unwrap().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn refresh_status_pages_inactive_bindings_and_never_replays_terminal_results() {
    event_cases::with_event_database(|pool| async move {
        let (fx,task,up,first)=setup(&pool,ServerKind::Emby).await;
        let mut bindings=vec![(first,Some("42"))];
        for n in 0..100 {
            let server=MediaServer::register(&format!("instance-{n}"),ServerKind::Emby,UpstreamUrl::new(&up.uri()).unwrap(),SecretString::new("fixture"),Some(&format!("instance-{n}.test")),None,vec![]).unwrap();
            media_servers::insert(&pool,&server,&fx.app.key).await.unwrap();
            bindings.push((server.id(),Some("42")));
        }
        media_servers::set_task_bindings(&pool,task,&bindings).await.unwrap();
        sqlx::query("UPDATE media_servers SET enabled=FALSE WHERE id=$1").bind(first.as_uuid()).execute(&pool).await.unwrap();
        let first_page=view(&fx.app,task).await;
        assert_eq!(first_page["items"].as_array().unwrap().len(),100);
        assert_eq!(item(&first_page,first)["blocked_by"],json!(["server_disabled"]));
        let after=first_page["next"].as_str().unwrap();
        let (code,last_page)=admin_call(fx.app.clone(),"GET",&format!("/api/v1/sync-tasks/{}/media-refresh?after={after}",task.as_uuid()),Some(TOKEN),None).await;
        assert_eq!(code,200); assert_eq!(last_page["items"].as_array().unwrap().len(),1); assert!(last_page["next"].is_null());
        let id=queue(&pool,task,uuid::Uuid::now_v7()).await;
        for state in ["rejected","unknown"] {
            sqlx::query("UPDATE media_refresh_intents SET settled_generation=generation,last_result=$2 WHERE id=$1").bind(id.as_uuid()).bind(state).execute(&pool).await.unwrap();
            let before=inventory(&pool,task).await;
            let body=view(&fx.app,task).await;
            assert_eq!(item(&body,first)["state"],state);
            assert!(item(&body,first)["next_attempt_at"].is_null());
            assert_eq!(inventory(&pool,task).await,before);
        }
        assert!(up.received_requests().await.unwrap().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn refresh_confirmed_binding_only_without_prewarm() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, up, first) = setup(&pool, ServerKind::Jellyfin).await;
        let endpoint = format!("/api/v1/sync-tasks/{}/media-refresh", task.as_uuid());
        for (id, status) in [("", 400), ("stale", 409), ("42", 202), ("42", 409)] {
            let body = serde_json::json!({"media_server_id":first.as_uuid(),"library_id":id});
            let (code, response) =
                admin_call(fx.app.clone(), "POST", &endpoint, Some(TOKEN), Some(body)).await;
            assert_eq!(code, status, "{response}");
            if status == 202 {
                assert_eq!(response["queued"], true);
            }
        }
        assert_eq!(item(&view(&fx.app, task).await, first)["state"], "pending");
        media_servers::set_task_bindings(&pool, task, &[(first, Some("43"))])
            .await
            .unwrap();
        assert_eq!(item(&view(&fx.app, task).await, first)["state"], "idle");
        assert!(up.received_requests().await.unwrap().is_empty());
    })
    .await;
}
