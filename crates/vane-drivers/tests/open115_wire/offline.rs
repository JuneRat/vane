use super::*;
use serde_json::json;
use vane_drivers::downloads::CloudDownloads;

#[tokio::test]
async fn offline_quota_uses_bearer_only_and_decodes_packages_without_precision_loss() {
    let wire = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/open/offline/get_quota_info"))
        .and(header("authorization", "Bearer ACCESS-TOKEN"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "state":true, "code":0, "data":{
                "count":18446744073709551615u64, "used":"0", "surplus":"9007199254740993",
                "package":[{"name":"会员配额", "count":"100", "used":30, "surplus":70,
                    "expire_info":[{"surplus":"20", "expire_time":"1796342400"}, {"surplus":50,"expire_time":0}]}],
                "access_token":"SHOULD-NOT-BE-RETAINED"
            }
        }))).expect(1).mount(&wire).await;
    let quota = driver(&wire.uri()).offline_quota(&creds()).await.unwrap();
    assert_eq!(quota.count, Some(u64::MAX));
    assert_eq!(quota.used, Some(0));
    assert_eq!(quota.surplus, Some(9007199254740993));
    assert_eq!(quota.package[0].name.as_deref(), Some("会员配额"));
    assert_eq!(
        quota.package[0].expire_info[0].expire_time,
        Some(1796342400)
    );
    assert!(!format!("{quota:?}").contains("SHOULD-NOT-BE-RETAINED"));
    let requests = wire.received_requests().await.unwrap();
    assert!(requests[0].url.query().is_none());
    assert!(requests[0].body.is_empty());
    assert!(!requests[0].headers.contains_key("cookie"));
}

#[tokio::test]
async fn offline_quota_accepts_null_expiry_lists_from_zero_allowance_packages() {
    let wire = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/open/offline/get_quota_info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "state":true, "code":0, "data":{
                "count":1500, "used":6, "surplus":1494,
                "package":[
                    {"name":"零额度套餐", "count":0, "used":0, "surplus":0, "expire_info":null},
                    {"name":"会员配额", "count":1500, "used":6, "surplus":1494,
                        "expire_info":[{"surplus":1494, "expire_time":1798732800}]},
                    {"count":0, "expire_info":[]},
                    {"count":0}
                ]
            }
        })))
        .expect(1)
        .mount(&wire)
        .await;
    let quota = driver(&wire.uri()).offline_quota(&creds()).await.unwrap();
    assert_eq!(
        (quota.count, quota.used, quota.surplus),
        (Some(1500), Some(6), Some(1494))
    );
    assert_eq!(quota.package.len(), 4);
    for index in [0, 2, 3] {
        assert_eq!(quota.package[index].count, Some(0));
        assert!(quota.package[index].expire_info.is_empty());
    }
    assert_eq!(quota.package[1].expire_info.len(), 1);
    assert_eq!(quota.package[1].expire_info[0].surplus, Some(1494));
    assert_eq!(
        quota.package[1].expire_info[0].expire_time,
        Some(1798732800)
    );
}

#[tokio::test]
async fn offline_quota_distinguishes_zero_unknown_and_malformed_data() {
    let wire = MockServer::start().await;
    let driver = driver(&wire.uri());
    for (data, count) in [
        (
            json!({"count":0,"used":0,"surplus":0,"package":[]}),
            Some(0),
        ),
        (
            json!({"used":null,"package":[{"name":null,"expire_info":[{}]}]}),
            None,
        ),
    ] {
        wire.reset().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"state":true,"code":0,"data":data})),
            )
            .mount(&wire)
            .await;
        let quota = driver.offline_quota(&creds()).await.unwrap();
        assert_eq!(quota.count, count);
        if count.is_none() {
            assert!(quota.used.is_none() && quota.surplus.is_none());
            assert!(quota.package[0].expire_info[0].expire_time.is_none());
        }
    }
    for data in [
        json!(null),
        json!([]),
        json!({"count":-1}),
        json!({"used":1.5}),
        json!({"count":"18446744073709551616"}),
        json!({"surplus":{"access_token":"SECRET"}}),
        json!({"package":[[]]}),
        json!({"package":[{"expire_info":[[]]}]}),
        json!({"package":[{"expire_info":{}}]}),
        json!({"package":[{"expire_info":"SECRET"}]}),
        json!({"package": [ {"name": "x".repeat(257)} ]}),
        json!({"package": vec![json!({});129]}),
        json!({"package":[{"expire_info":vec![json!({});1025]}]}),
    ] {
        wire.reset().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"state":true,"code":0,"data":data})),
            )
            .mount(&wire)
            .await;
        let error = driver.offline_quota(&creds()).await.unwrap_err();
        assert!(matches!(error, DriverError::Protocol(_)));
        assert!(!error.to_string().contains("SECRET"));
    }
}

#[tokio::test]
async fn offline_quota_preserves_existing_auth_rate_limit_and_business_error_mapping() {
    let wire = MockServer::start().await;
    for (status, code, kind) in [
        (200, 40140125, ErrorKind::AuthExpired),
        (200, 40140116, ErrorKind::ReauthRequired),
        (429, 0, ErrorKind::RateLimited),
        (200, 990002, ErrorKind::Permanent),
        (503, 0, ErrorKind::Retryable),
    ] {
        wire.reset().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!({"state":false,"code":code})),
            )
            .mount(&wire)
            .await;
        assert_eq!(
            driver(&wire.uri())
                .offline_quota(&creds())
                .await
                .unwrap_err()
                .kind(),
            kind
        );
    }
}
