use super::*;

#[tokio::test]
#[ignore]
async fn proxy_grant_api_requires_admin_hides_credentials_and_serializes_updates() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let uri = "/api/v1/proxy-grants";
        let body = serde_json::json!({"node_id":"edge-a","server_ids":[]});
        assert_eq!(
            admin_call(fx.app.clone(), "POST", uri, None, Some(body.clone()))
                .await
                .0,
            401
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                uri,
                Some(TOKEN),
                Some(serde_json::json!({"node_id":"bad node","server_ids":[]}))
            )
            .await
            .0,
            400
        );
        let (code, created) =
            admin_call(fx.app.clone(), "POST", uri, Some(TOKEN), Some(body.clone())).await;
        assert_eq!(code, 201, "{created}");
        let token = created["token"].as_str().unwrap();
        assert!(token.starts_with("vane_proxy_"));
        assert_eq!(
            admin_call(fx.app.clone(), "POST", uri, Some(TOKEN), Some(body))
                .await
                .0,
            409
        );
        let (code, list) = admin_call(fx.app.clone(), "GET", uri, Some(TOKEN), None).await;
        assert_eq!(code, 200);
        assert_eq!(list[0]["node_id"], "edge-a");
        assert!(!list.to_string().contains(token));
        assert!(!list.to_string().contains("token_hash"));
        let endpoint = "/api/v1/proxy-grants/edge-a";
        let update = serde_json::json!({"generation":1,"enabled":false,"server_ids":[]});
        let (left, right) = tokio::join!(
            admin_call(
                fx.app.clone(),
                "PUT",
                endpoint,
                Some(TOKEN),
                Some(update.clone())
            ),
            admin_call(fx.app.clone(), "PUT", endpoint, Some(TOKEN), Some(update))
        );
        assert!(matches!((left.0, right.0), (204, 409) | (409, 204)));
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/proxy-grants/edge-a/rotate",
                Some(TOKEN),
                Some(serde_json::json!({"generation":1}))
            )
            .await
            .0,
            409
        );
        let (code, rotated) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/proxy-grants/edge-a/rotate",
            Some(TOKEN),
            Some(serde_json::json!({"generation":2})),
        )
        .await;
        assert_eq!(code, 200);
        assert_ne!(rotated["token"], created["token"]);
        let hash: String =
            sqlx::query_scalar("SELECT token_hash FROM proxy_grants WHERE node_id='edge-a'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            hash,
            blake3::hash(rotated["token"].as_str().unwrap().as_bytes())
                .to_hex()
                .to_string()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
