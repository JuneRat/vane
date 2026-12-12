use super::*;
use serde_json::json;
use tower::ServiceExt;

#[tokio::test]
#[ignore]
async fn offline_quota_is_authenticated_cached_and_independent_of_event_cookie_and_profiles() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let app = &fx.app;
        let id = create_account(app, "offline-quota").await;
        let uri = format!("/api/v1/accounts/{id}/offline-quota");
        for verb in ["GET", "POST"] {
            for token in [None, Some("wrong")] {
                assert_eq!(admin_call(app.clone(), verb, &uri, token, None).await.0, 401);
            }
        }
        assert_eq!(admin_call(app.clone(), "GET", &format!("/api/v1/accounts/{}/offline-quota", uuid::Uuid::now_v7()), Some(TOKEN), None).await.0, 404);
        wire.reset().await;
        Mock::given(method("GET")).and(path("/open/offline/get_quota_info"))
            .and(wiremock::matchers::header("authorization", "Bearer AT-NEW"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(100)).set_body_json(json!({
                "state":true,"code":0,"data":{"count":"18446744073709551615","used":0,"surplus":100,
                    "package":[{"name":"会员配额","surplus":100,"expire_info":[{"surplus":100,"expire_time":1893456000}]},
                        {"name":"零额度套餐","count":0,"used":0,"surplus":0,"expire_info":null}],
                    "cookie":"SECRET-UPSTREAM-FIELD"}
            }))).expect(1).mount(&wire).await;
        // No event source has ever been configured. Concurrent reads coalesce.
        let (left, right) = tokio::join!(
            admin_call(app.clone(), "GET", &uri, Some(TOKEN), None),
            admin_call(app.clone(), "GET", &uri, Some(TOKEN), None)
        );
        assert_eq!(left.0, 200);
        assert_eq!(left, right);
        assert_eq!(left.1["quota"]["count"], "18446744073709551615");
        assert_eq!(left.1["quota"]["used"], "0");
        assert!(!left.1.to_string().contains("SECRET"));
        assert!(left.1["quota"]["package"][0]["expire_info"][0]["expires_at"].is_string());
        assert_eq!(left.1["quota"]["package"][1]["count"], "0");
        assert_eq!(left.1["quota"]["package"][1]["expire_info"], json!([]));
        assert_eq!(admin_call(app.clone(), "POST", &uri, Some(TOKEN), None).await, left);
        // Profile probes use their own cache and cannot invalidate the quota.
        assert!(admin_call(app.clone(), "GET", &format!("/api/v1/accounts/{id}/profile"), Some(TOKEN), None).await.1["error"].is_string());
        assert_eq!(admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await, left);
        let response = vane_server::admin::router(app.clone()).oneshot(http::Request::builder()
            .uri(&uri).header("authorization", format!("Bearer {TOKEN}"))
            .body(axum::body::Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.headers()["cache-control"], "no-store");
        wire.verify().await;
        wire.reset().await;
        // Even an expired, unreadable event credential must never be consulted.
        sqlx::query("INSERT INTO account_event_sources(account_id,cookie_enc,enabled,issue_code) VALUES($1,$2,false,'AUTH_REQUIRED')")
            .bind(id.as_uuid()).bind(b"unreadable-event-cookie".as_slice()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE accounts SET token_version=token_version+1 WHERE id=$1")
            .bind(id.as_uuid()).execute(&pool).await.unwrap();
        Mock::given(method("GET")).and(path("/open/offline/get_quota_info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":{"count":0,"used":0,"surplus":0,"package":[]}})))
            .expect(1).mount(&wire).await;
        let expired_cookie = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(expired_cookie.1["quota"]["surplus"], "0");
        assert!(expired_cookie.1["error"].is_null());
        wire.verify().await;
        wire.reset().await;
        sqlx::query("UPDATE accounts SET token_version=token_version+1 WHERE id=$1")
            .bind(id.as_uuid()).execute(&pool).await.unwrap();
        Mock::given(method("GET")).and(path("/open/offline/get_quota_info"))
            .respond_with(ResponseTemplate::new(400).set_body_string("SECRET-UPSTREAM-BODY"))
            .expect(1).mount(&wire).await;
        let failed = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert!(failed.1["quota"].is_null(), "reauthorization never reuses an old identity's quota");
        assert!(failed.1["error"].is_string());
        assert!(!failed.1.to_string().contains("SECRET"));
        assert_eq!(admin_call(app.clone(), "POST", &uri, Some(TOKEN), None).await, failed);
        wire.verify().await;
        wire.reset().await;
        for status in ["DISABLED", "REAUTH_REQUIRED"] {
            sqlx::query("UPDATE accounts SET status=$2,token_version=token_version+1 WHERE id=$1")
                .bind(id.as_uuid()).bind(status).execute(&pool).await.unwrap();
            let unavailable = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
            assert!(unavailable.1["quota"].is_null());
            assert!(unavailable.1["error"].as_str().unwrap().contains("账号不可用"));
        }
        assert!(wire.received_requests().await.unwrap().is_empty());
        app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn offline_quota_replays_expired_openapi_tokens_and_respects_shared_sync_cooldown() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        let id = create_account(&fx.app, "offline-refresh").await;
        sqlx::query("UPDATE accounts SET quota_config=quota_config || $2 WHERE id=$1")
            .bind(id.as_uuid())
            .bind(json!({"sync_cooldown_secs":317}))
            .execute(&pool)
            .await
            .unwrap();
        let uri = format!("/api/v1/accounts/{id}/offline-quota");
        fx.storage
            .queue_refresh(Ok(tokens("AT-ROTATED", "RT-ROTATED")));
        Mock::given(method("GET"))
            .and(path("/open/offline/get_quota_info"))
            .and(wiremock::matchers::header("authorization", "Bearer AT-NEW"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"state":false,"code":40140125})),
            )
            .expect(1)
            .mount(&wire)
            .await;
        Mock::given(method("GET"))
            .and(path("/open/offline/get_quota_info"))
            .and(wiremock::matchers::header(
                "authorization",
                "Bearer AT-ROTATED",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"state":true,"code":0,"data":{"count":100,"used":1,"surplus":99}}),
            ))
            .expect(1)
            .mount(&wire)
            .await;
        let result = admin_call(fx.app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(result.1["quota"]["surplus"], "99");
        assert_eq!(fx.storage.refresh_calls(), 1);
        wire.verify().await;
        wire.reset().await;
        // A new token version has a fresh cache; 429 activates the existing
        // sync cooldown and cannot be bypassed by a manual quota refresh.
        Mock::given(method("GET"))
            .and(path("/open/offline/get_quota_info"))
            .respond_with(ResponseTemplate::new(429))
            .expect(1)
            .mount(&wire)
            .await;
        let limited = admin_call(fx.app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert!(limited.1["quota"].is_null());
        assert!(limited.1["error"].is_string());
        assert_eq!(
            admin_call(fx.app.clone(), "POST", &uri, Some(TOKEN), None).await,
            limited
        );
        let (_, account) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/accounts/{id}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert!(account["quota_state"]["sync_cooldown_until"].is_string());
        let quota = accounts::quota_state(&pool, id).await.unwrap().unwrap();
        let remaining = quota.sync_cooldown_until.unwrap() - time::OffsetDateTime::now_utc();
        assert!(
            remaining > time::Duration::seconds(315) && remaining <= time::Duration::seconds(317),
            "{remaining:?}"
        );
        let memory_remaining = fx
            .app
            .governor
            .retry_after(id, vane_library_adapter::Domain::Sync)
            .unwrap();
        assert!(memory_remaining > Duration::from_secs(315));
        assert!(memory_remaining <= Duration::from_secs(317));
        assert!(quota.playback_cooldown_until.is_none());
        wire.verify().await;
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
