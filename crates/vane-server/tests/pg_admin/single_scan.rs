use super::*;
use serde_json::{Value, json};
use uuid::Uuid;
use vane_core::crypto::RowAad;
use vane_db::repos::{account_auth, events};
use vane_drivers::drive115::openapi::Pkce;
use vane_library::enums::EventIssue;
use wiremock::matchers::query_param;
const START: &str = "/api/v1/accounts/115/combined-auth";

async fn setup(pool: &PgPool, ttl: Duration) -> (Fixture, Arc<MockServer>) {
    fixture_with_sessions(
        pool,
        |_| Box::pin(async {}),
        Some(vane_server::combined_auth::Sessions::with_timing(
            ttl,
            Duration::from_millis(20),
        )),
    )
    .await
}
async fn flow(wire: &MockServer, cookie_user: &str, open_user: &str, pending: bool) {
    Mock::given(path("/api/1.0/web/1.0/token/")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"data":{
        "uid":"cookie-ticket-secret","time":1,"sign":"cookie-sign-secret","qrcode":"https://115.com/cookie-scan"}
    }))).with_priority(10).mount(wire).await;
    Mock::given(path("/get/status/"))
        .and(query_param("uid", "cookie-ticket-secret"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"state":true,"data":{"status":if pending {0}else{2}}})),
        )
        .with_priority(10)
        .mount(wire)
        .await;
    Mock::given(path("/app/1.0/alipaymini/1.0/login/qrcode/")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"data":{"cookie":{
        "UID":format!("{cookie_user}_A1"),"CID":"private-c","SEID":"private-s","KID":"private-k"}
    }}))).with_priority(10).mount(wire).await;
    Mock::given(path("/android/behavior/detail"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"state":true,"data":{"list":[]}})),
        )
        .with_priority(10)
        .mount(wire)
        .await;
    Mock::given(path("/open/authDeviceCode")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":{
        "uid":"open-ticket-secret","time":2,"sign":"open-sign-secret","qrcode":"https://115.com/never-show-open-qr"}
    }))).with_priority(10).mount(wire).await;
    for endpoint in ["/api/2.0/prompt.php", "/api/2.0/slogin.php"] {
        Mock::given(method("GET"))
            .and(path(endpoint))
            .and(query_param("uid", "open-ticket-secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0})))
            .with_priority(10)
            .mount(wire)
            .await;
    }
    Mock::given(path("/open/deviceCodeToToken"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"state":true,"code":0,"data":{
                "access_token":"AT-DUAL","refresh_token":"RT-DUAL","expires_in":7200}
            }),
        ))
        .with_priority(10)
        .mount(wire)
        .await;
    Mock::given(path("/open/user/info"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"state":true,"code":0,"data":{"user_id":open_user}})),
        )
        .with_priority(10)
        .mount(wire)
        .await;
}
async fn start(app: &Arc<vane_server::App>, name: &str, target: Option<AccountId>) -> Value {
    let (code, view) = admin_call(
        app.clone(),
        "POST",
        START,
        Some(TOKEN),
        Some(json!({"account_name":name,"target_account_id":target.map(|i|i.as_uuid())})),
    )
    .await;
    assert_eq!(code, 200, "{view}");
    view
}
fn path_for(view: &Value) -> String {
    format!("{START}/{}", view["session_id"].as_str().unwrap())
}
async fn wait(app: &Arc<vane_server::App>, uri: &str, states: &[&str]) -> Value {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let (code, view) = admin_call(app.clone(), "GET", uri, Some(TOKEN), None).await;
        if code == 200 && states.contains(&view["state"].as_str().unwrap_or("")) {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "waiting for {states:?}: {code} {view}"
        );
        assert!(
            !["failed", "expired"].contains(&view["state"].as_str().unwrap_or("")),
            "unexpected {view}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
fn safe(view: &Value) {
    for secret in [
        "private-",
        "AT-DUAL",
        "RT-DUAL",
        "cookie-ticket-secret",
        "cookie-sign-secret",
        "open-ticket-secret",
        "open-sign-secret",
        "never-show-open-qr",
    ] {
        assert!(!view.to_string().contains(secret), "leaked {secret}");
    }
}

#[tokio::test]
#[ignore]
async fn single_scan_pins_app_id_checks_pkce_and_commits_separate_envelopes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = setup(&pool, Duration::from_secs(30)).await;
        flow(&wire, "9223372036854775807", "9223372036854775807", true).await;
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                START,
                None,
                Some(json!({"account_name":"dual"}))
            )
            .await
            .0,
            401
        );
        let defaults = "/api/v1/settings/115/default-limits";
        let (status, mut draft) =
            admin_call(fx.app.clone(), "GET", defaults, Some(TOKEN), None).await;
        assert_eq!(status, 200);
        draft["limits"]["list_qps"] = json!(0.5);
        let (status, mut saved) = admin_call(
            fx.app.clone(),
            "PUT",
            defaults,
            Some(TOKEN),
            Some(draft.clone()),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            admin_call(fx.app.clone(), "PUT", defaults, Some(TOKEN), Some(draft))
                .await
                .0,
            409
        );
        let first = start(&fx.app, "dual", None).await;
        let uri = path_for(&first);
        let pending = wait(&fx.app, &uri, &["pending"]).await;
        safe(&pending);
        assert_eq!(pending["qrcode_content"], "https://115.com/cookie-scan");
        assert!(
            accounts::get_by_name(&pool, "dual")
                .await
                .unwrap()
                .is_none()
        );
        let (l, r) = tokio::join!(
            admin_call(fx.app.clone(), "GET", &uri, Some(TOKEN), None),
            admin_call(fx.app.clone(), "GET", &uri, Some(TOKEN), None)
        );
        assert_eq!(l, r);
        admin_call(
            fx.app.clone(),
            "PUT",
            "/api/v1/settings/115",
            Some(TOKEN),
            Some(json!({"app_id":"77"})),
        )
        .await;
        Mock::given(path("/get/status/"))
            .and(query_param("uid", "cookie-ticket-secret"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"state":true,"data":{"status":2}})),
            )
            .mount(&wire)
            .await;
        let done = wait(&fx.app, &uri, &["authorized"]).await;
        safe(&done);
        assert_eq!(done["app_id"], first["app_id"]);
        assert!(done["qrcode_content"].is_null());
        let id =
            AccountId::from_uuid(Uuid::parse_str(done["account_id"].as_str().unwrap()).unwrap());
        assert_eq!(
            account_auth::identity(&pool, id).await.unwrap().as_deref(),
            Some("9223372036854775807")
        );
        let row = accounts::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(row.quota_params().unwrap().list_qps, 0.5);
        saved["limits"]["list_qps"] = json!(1);
        assert_eq!(
            admin_call(fx.app.clone(), "PUT", defaults, Some(TOKEN), Some(saved))
                .await
                .0,
            200
        );
        assert_eq!(
            accounts::get(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .quota_params()
                .unwrap()
                .list_qps,
            0.5
        );
        let original = row.clone();
        assert_eq!(
            row.into_domain(&fx.app.key)
                .unwrap()
                .credentials()
                .access_token()
                .expose(),
            "AT-DUAL"
        );
        let event = events::source(&pool, id).await.unwrap().unwrap();
        assert!(event.enabled);
        let cookie = fx
            .app
            .key
            .open(&event.cookie_enc, &RowAad::EventCookie(id))
            .unwrap();
        assert!(String::from_utf8(cookie).unwrap().contains("KID=private-k"));
        assert!(
            fx.app
                .key
                .open(&event.cookie_enc, &RowAad::Account(id))
                .is_err()
        );
        assert!(
            fx.app
                .key
                .open(&original.credentials_enc, &RowAad::EventCookie(id))
                .is_err()
        );
        let requests = wire.received_requests().await.unwrap();
        let form = |endpoint: &str| -> std::collections::BTreeMap<String, String> {
            let body = &requests
                .iter()
                .find(|r| r.url.path() == endpoint)
                .unwrap()
                .body;
            let mut url = reqwest::Url::parse("https://example.invalid").unwrap();
            url.set_query(Some(std::str::from_utf8(body).unwrap()));
            url.query_pairs().into_owned().collect()
        };
        assert_eq!(form("/open/authDeviceCode")["client_id"], first["app_id"]);
        assert_eq!(form("/open/deviceCodeToToken")["uid"], "open-ticket-secret");
        assert_eq!(
            Pkce::challenge_for(&form("/open/deviceCodeToToken")["code_verifier"]),
            form("/open/authDeviceCode")["code_challenge"]
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.url.path() == "/app/1.0/alipaymini/1.0/login/qrcode/")
                .count(),
            1
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("{uri}/retry"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            409
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn single_scan_invalid_app_id_is_visible_and_requires_a_new_session_after_settings_change() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = setup(&pool, Duration::from_secs(30)).await;
        let mut last_uri = String::new();
        for (stage, code, status) in [
            ("/open/authDeviceCode", 40140106, 200),
            ("/api/2.0/prompt.php", 40140110, 403),
            ("/api/2.0/slogin.php", 40140109, 200),
            ("/open/deviceCodeToToken", 40140118, 200),
        ] {
            wire.reset().await;
            flow(&wire, "42", "42", false).await;
            Mock::given(path(stage))
                .respond_with(ResponseTemplate::new(status).set_body_json(
                    json!({"state":false,"code":code,"message":"private-invalid-app-response"}),
                ))
                .expect(1)
                .mount(&wire)
                .await;
            let uri = path_for(&start(&fx.app, "invalid-app", None).await);
            let failed = wait(&fx.app, &uri, &["partial"]).await;
            safe(&failed);
            assert_eq!(failed["cookie_ready"], true);
            assert_eq!(failed["openapi_ready"], false);
            assert_eq!(failed["can_retry"], false);
            assert_eq!(failed["error_code"], "app_id_invalid");
            let error = failed["error"].as_str().unwrap();
            assert!(
                error.contains("App ID")
                    && error.contains("全局设置")
                    && error.contains("重新生成")
            );
            assert!(
                accounts::get_by_name(&pool, "invalid-app")
                    .await
                    .unwrap()
                    .is_none()
            );
            wire.verify().await;
            let calls = wire.received_requests().await.unwrap().len();
            assert_eq!(
                admin_call(
                    fx.app.clone(),
                    "POST",
                    &format!("{uri}/retry"),
                    Some(TOKEN),
                    None
                )
                .await
                .0,
                409
            );
            assert_eq!(wire.received_requests().await.unwrap().len(), calls);
            last_uri = uri.clone();
            if stage != "/open/deviceCodeToToken" {
                admin_call(fx.app.clone(), "DELETE", &uri, Some(TOKEN), None).await;
            }
        }
        admin_call(
            fx.app.clone(),
            "PUT",
            "/api/v1/settings/115",
            Some(TOKEN),
            Some(json!({"app_id":"77"})),
        )
        .await;
        let (_, old) = admin_call(fx.app.clone(), "GET", &last_uri, Some(TOKEN), None).await;
        assert_eq!(old["app_id"], "100197369");
        assert_eq!(old["error_code"], "app_id_invalid");
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("{last_uri}/retry"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            409
        );
        admin_call(fx.app.clone(), "DELETE", &last_uri, Some(TOKEN), None).await;
        wire.reset().await;
        flow(&wire, "42", "42", false).await;
        let fresh = start(&fx.app, "invalid-app", None).await;
        assert_eq!(fresh["app_id"], "77");
        let authorized = wait(&fx.app, &path_for(&fresh), &["authorized"]).await;
        assert!(authorized["error_code"].is_null());
        assert!(
            wire.received_requests()
                .await
                .unwrap()
                .iter()
                .any(|r| r.url.path() == "/open/authDeviceCode"
                    && String::from_utf8_lossy(&r.body).contains("client_id=77"))
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn single_scan_partial_openapi_failure_retries_without_another_phone_scan() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = setup(&pool, Duration::from_secs(30)).await;
        flow(&wire, "42", "42", false).await;
        Mock::given(path("/open/authDeviceCode"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"state":false,"code":40110000,"message":"private-token"}),
                ),
            )
            .up_to_n_times(1)
            .mount(&wire)
            .await;
        let uri = path_for(&start(&fx.app, "partial", None).await);
        let partial = wait(&fx.app, &uri, &["partial"]).await;
        safe(&partial);
        assert_eq!(partial["cookie_ready"], true);
        assert_eq!(partial["openapi_ready"], false);
        assert_eq!(partial["can_retry"], true);
        assert!(
            accounts::get_by_name(&pool, "partial")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("{uri}/retry"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            200
        );
        wait(&fx.app, &uri, &["authorized"]).await;
        let requests = wire.received_requests().await.unwrap();
        for path in [
            "/api/1.0/web/1.0/token/",
            "/app/1.0/alipaymini/1.0/login/qrcode/",
        ] {
            assert_eq!(requests.iter().filter(|r| r.url.path() == path).count(), 1);
        }
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.url.path() == "/open/authDeviceCode")
                .count(),
            2
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn single_scan_persistence_failure_rolls_back_and_retries_only_the_same_credentials() {
    event_cases::with_event_database(|pool|async move {
        let (fx,wire)=setup(&pool,Duration::from_secs(30)).await;flow(&wire,"42","42",false).await;
        sqlx::raw_sql("CREATE FUNCTION reject_cookie() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'private-db-error'; END $$; CREATE TRIGGER reject_cookie BEFORE INSERT ON account_event_sources FOR EACH ROW EXECUTE FUNCTION reject_cookie();").execute(&pool).await.unwrap();
        let uri=path_for(&start(&fx.app,"rollback",None).await);let partial=wait(&fx.app,&uri,&["partial"]).await;safe(&partial);
        assert_eq!(partial["openapi_ready"],true);assert!(accounts::get_by_name(&pool,"rollback").await.unwrap().is_none());
        let before=wire.received_requests().await.unwrap().len();
        sqlx::raw_sql("DROP TRIGGER reject_cookie ON account_event_sources; DROP FUNCTION reject_cookie();").execute(&pool).await.unwrap();
        admin_call(fx.app.clone(),"POST",&format!("{uri}/retry"),Some(TOKEN),None).await;
        let done=wait(&fx.app,&uri,&["authorized"]).await;
        assert_eq!(wire.received_requests().await.unwrap().len(),before,"saving retries never issue OAuth or Cookie requests");
        let id=AccountId::from_uuid(Uuid::parse_str(done["account_id"].as_str().unwrap()).unwrap());
        let row=accounts::get(&pool,id).await.unwrap().unwrap();let creds=row.clone().into_domain(&fx.app.key).unwrap().credentials().clone();
        let expected=account_auth::Expected{token_version:0,event_generation:None};
        assert_eq!(account_auth::save(&pool,&fx.app.key,account_auth::Write::Existing{id,credentials:&creds,expected:&expected},"42",None,Uuid::parse_str(done["session_id"].as_str().unwrap()).unwrap()).await.unwrap(),account_auth::Saved::Applied);
        assert_eq!(accounts::get(&pool,id).await.unwrap().unwrap().token_version,row.token_version);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

async fn confirm(wire: &MockServer) {
    Mock::given(path("/get/status/"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"state":true,"data":{"status":2}})),
        )
        .mount(wire)
        .await;
}
async fn pinned(fx: &Fixture, pool: &PgPool) -> AccountId {
    let now = time::OffsetDateTime::now_utc();
    let credentials = vane_cloud::credentials::Credentials::new(
        vane_core::secret::SecretString::new("AT-OLD"),
        vane_core::secret::SecretString::new("RT-OLD"),
        now + time::Duration::hours(2),
        now + time::Duration::days(365),
    )
    .unwrap();
    let account = vane_cloud::account::Account::register(
        "original",
        vane_core::enums::DriverKind::Open115,
        credentials,
    )
    .unwrap();
    let id = account.id();
    accounts::insert(pool, &account, &fx.app.key).await.unwrap();
    let version = accounts::get(pool, id)
        .await
        .unwrap()
        .unwrap()
        .token_version;
    assert!(
        account_auth::bind_identity(pool, id, version, "42")
            .await
            .unwrap()
    );
    let cookie = fx
        .app
        .key
        .seal(
            b"UID=42_A1; CID=old-c; SEID=old-s; KID=old-k",
            &RowAad::EventCookie(id),
        )
        .unwrap();
    events::save_cookie(pool, id, &cookie).await.unwrap();
    id
}

#[tokio::test]
#[ignore]
async fn single_scan_rejects_mismatched_new_and_existing_identities_without_writes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = setup(&pool, Duration::from_secs(30)).await;
        flow(&wire, "42", "43", false).await;
        let uri = path_for(&start(&fx.app, "mismatch", None).await);
        let failed = wait(&fx.app, &uri, &["failed"]).await;
        safe(&failed);
        assert_eq!(failed["can_retry"], false);
        assert_eq!(failed["cookie_ready"], false);
        assert!(
            accounts::get_by_name(&pool, "mismatch")
                .await
                .unwrap()
                .is_none()
        );
        wire.reset().await;
        flow(&wire, "43", "43", false).await;
        let id = pinned(&fx, &pool).await;
        let original = accounts::get(&pool, id).await.unwrap().unwrap();
        let event = events::source(&pool, id).await.unwrap().unwrap();
        let uri = path_for(&start(&fx.app, "alias", Some(id)).await);
        wait(&fx.app, &uri, &["failed"]).await;
        assert_eq!(
            accounts::get(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .credentials_enc,
            original.credentials_enc
        );
        assert_eq!(
            events::source(&pool, id).await.unwrap().unwrap().cookie_enc,
            event.cookie_enc
        );
        assert!(
            wire.received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| r.url.path() != "/open/authDeviceCode"),
            "wrong Cookie identity must be rejected before OAuth"
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn single_scan_reauth_detects_token_and_event_generation_changes() {
    for change in ["token", "event", "none"] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = setup(&pool, Duration::from_secs(30)).await;
            flow(&wire, "42", "42", true).await;
            let id = pinned(&fx, &pool).await;
            let before = accounts::get(&pool, id).await.unwrap().unwrap();
            let uri = path_for(&start(&fx.app, "ignored alias", Some(id)).await);
            wait(&fx.app, &uri, &["pending"]).await;
            match change {
                "token" => {
                    sqlx::query("UPDATE accounts SET token_version=token_version+1 WHERE id=$1")
                        .bind(id.as_uuid())
                        .execute(&pool)
                        .await
                        .unwrap();
                }
                "event" => {
                    events::save_cookie(&pool, id, b"concurrent-envelope")
                        .await
                        .unwrap();
                }
                _ => {}
            }
            confirm(&wire).await;
            let done = wait(
                &fx.app,
                &uri,
                &[if change == "none" {
                    "authorized"
                } else {
                    "failed"
                }],
            )
            .await;
            safe(&done);
            let row = accounts::get(&pool, id).await.unwrap().unwrap();
            assert_eq!(row.name, "original");
            if change == "none" {
                assert_eq!(row.token_version, before.token_version + 1);
                assert_eq!(
                    row.into_domain(&fx.app.key)
                        .unwrap()
                        .credentials()
                        .access_token()
                        .expose(),
                    "AT-DUAL"
                );
            } else {
                assert_eq!(row.credentials_enc, before.credentials_enc);
            }
            if change == "event" {
                assert_eq!(
                    events::source(&pool, id).await.unwrap().unwrap().cookie_enc,
                    b"concurrent-envelope"
                );
            }
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn single_scan_cancellation_expiry_duplicate_capacity_and_retry_bounds() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = setup(&pool, Duration::from_secs(30)).await;
        flow(&wire, "42", "42", true).await;
        let first = start(&fx.app, "cancel", None).await;
        let uri = path_for(&first);
        wait(&fx.app, &uri, &["pending"]).await;
        let duplicate = admin_call(
            fx.app.clone(),
            "POST",
            START,
            Some(TOKEN),
            Some(json!({"account_name":"cancel"})),
        )
        .await;
        assert_eq!(duplicate.0, 409);
        let (status, cancelled) =
            admin_call(fx.app.clone(), "DELETE", &uri, Some(TOKEN), None).await;
        assert_eq!(status, 200);
        safe(&cancelled);
        assert!(cancelled["qrcode_content"].is_null());
        confirm(&wire).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            admin_call(fx.app.clone(), "GET", &uri, Some(TOKEN), None)
                .await
                .1["state"],
            "cancelled"
        );
        assert!(
            accounts::get_by_name(&pool, "cancel")
                .await
                .unwrap()
                .is_none()
        );
        wire.reset().await;
        flow(&wire, "42", "42", false).await;
        Mock::given(path("/open/authDeviceCode"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&wire)
            .await;
        let uri = path_for(&start(&fx.app, "retry", None).await);
        for attempt in 1..=3 {
            let partial = wait(&fx.app, &uri, &["partial"]).await;
            assert_eq!(partial["can_retry"], attempt < 3);
            let status = admin_call(
                fx.app.clone(),
                "POST",
                &format!("{uri}/retry"),
                Some(TOKEN),
                None,
            )
            .await
            .0;
            assert_eq!(status, if attempt < 3 { 200 } else { 409 });
        }
        assert_eq!(
            wire.received_requests()
                .await
                .unwrap()
                .iter()
                .filter(|r| r.url.path() == "/app/1.0/alipaymini/1.0/login/qrcode/")
                .count(),
            1
        );
        for i in 2..32 {
            start(&fx.app, &format!("capacity-{i}"), None).await;
        }
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                START,
                Some(TOKEN),
                Some(json!({"account_name":"overflow"}))
            )
            .await
            .0,
            429
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
    event_cases::with_event_database(|pool| async move {
        let (fx,wire)=setup(&pool,Duration::from_millis(150)).await;
        flow(&wire,"42","42",false).await;
        Mock::given(path("/open/deviceCodeToToken")).respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(1)).set_body_json(json!({"state":true,"data":{"access_token":"AT-DUAL","refresh_token":"RT-DUAL","expires_in":7200}}))).mount(&wire).await;
        let uri=path_for(&start(&fx.app,"expire",None).await);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(admin_call(fx.app.clone(),"GET",&uri,Some(TOKEN),None).await.0,404);
        assert!(accounts::get_by_name(&pool,"expire").await.unwrap().is_none());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn single_scan_cookie_expiry_keeps_openapi_credentials_and_calls_independent() {
    use vane_core::ids::{FileId, PlayKey};
    use vane_drivers::StorageDriver;
    event_cases::with_event_database(|pool| async move {
        let (fx,wire)=setup(&pool,Duration::from_secs(30)).await;flow(&wire,"42","42",false).await;
        let uri=path_for(&start(&fx.app,"independent",None).await);
        let done=wait(&fx.app,&uri,&["authorized"]).await;
        let id=AccountId::from_uuid(Uuid::parse_str(done["account_id"].as_str().unwrap()).unwrap());
        let row=accounts::get(&pool,id).await.unwrap().unwrap();
        let source=events::source(&pool,id).await.unwrap().unwrap();
        Mock::given(path("/android/behavior/detail")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":false,"errno":99}))).mount(&wire).await;
        let cookie=vane_drivers::drive115::web::WebCookie::new("UID=42_A1; CID=bad; SEID=bad; KID=bad").unwrap();
        assert_eq!(fx.app.web115.page(&cookie,0).await.unwrap_err(),vane_drivers::drive115::web::WebError::Auth);
        events::poll_failed(&pool,id,source.generation,EventIssue::Auth).await.unwrap();
        assert!(!events::source(&pool,id).await.unwrap().unwrap().enabled);
        assert_eq!(accounts::get(&pool,id).await.unwrap().unwrap().credentials_enc,row.credentials_enc);
        let creds=row.into_domain(&fx.app.key).unwrap().credentials().clone();
        for (endpoint,body) in [
            ("/open/ufile/files",json!({"state":true,"data":[],"count":0})),
            ("/open/ufile/downurl",json!({"state":true,"data":{"1":{"url":{"url":"https://cdn.example/video"}}}})),
            ("/open/refreshToken",json!({"state":true,"data":{"access_token":"AT-NEXT","refresh_token":"RT-NEXT","expires_in":7200}})),
        ] {Mock::given(path(endpoint)).respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(&wire).await;}
        assert_eq!(fx.app.open115.probe(&creds).await.unwrap().user_id,"42");
        fx.app.open115.list_dir(&creds,&FileId::new("0").unwrap(),0,100).await.unwrap();
        fx.app.open115.download_url(&creds,&PlayKey::new("pickcode").unwrap(),"player").await.unwrap();
        fx.app.open115.refresh(creds.refresh_token()).await.unwrap();
        for r in wire.received_requests().await.unwrap().iter().filter(|r|r.url.path().starts_with("/open/")) {assert!(!r.headers.contains_key("cookie"));}
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn single_scan_saving_is_not_cancelled_or_evicted_at_the_session_deadline() {
    use tower::ServiceExt;
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = setup(&pool, Duration::from_secs(2)).await;
        flow(&wire, "42", "42", true).await;
        let id = pinned(&fx, &pool).await;
        let uri = path_for(&start(&fx.app, "original", Some(id)).await);
        wait(&fx.app, &uri, &["pending"]).await;
        let response = vane_server::admin::router(fx.app.clone())
            .oneshot(
                http::Request::builder()
                    .uri(&uri)
                    .header("authorization", format!("Bearer {TOKEN}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()["cache-control"], "no-store");
        for (method, path) in [
            ("GET", uri.clone()),
            ("DELETE", uri.clone()),
            ("POST", format!("{uri}/retry")),
        ] {
            assert_eq!(
                admin_call(fx.app.clone(), method, &path, None, None)
                    .await
                    .0,
                401
            );
        }
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM accounts WHERE id=$1 FOR UPDATE")
            .bind(id.as_uuid())
            .execute(&mut *blocker)
            .await
            .unwrap();
        confirm(&wire).await;
        wait(&fx.app, &uri, &["saving"]).await;
        assert_eq!(
            admin_call(fx.app.clone(), "DELETE", &uri, Some(TOKEN), None)
                .await
                .0,
            409
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
        // Starting a different session must not prune the in-flight COMMIT.
        start(&fx.app, "another", None).await;
        assert_eq!(
            admin_call(fx.app.clone(), "GET", &uri, Some(TOKEN), None)
                .await
                .1["state"],
            "saving"
        );
        blocker.rollback().await.unwrap();
        wait(&fx.app, &uri, &["authorized"]).await;
        assert_eq!(
            events::source(&pool, id).await.unwrap().unwrap().generation,
            2
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn single_scan_identity_pin_also_guards_legacy_openapi_reauth_and_keeps_cookie() {
    for user in ["42", "43"] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = setup(&pool, Duration::from_secs(30)).await;
            mount_instant_flow(&wire).await;
            Mock::given(path("/open/user/info"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"state":true,"data":{"user_id":user}})),
                )
                .mount(&wire)
                .await;
            let id = pinned(&fx, &pool).await;
            let before = accounts::get(&pool, id).await.unwrap().unwrap();
            let cookie = events::source(&pool, id).await.unwrap().unwrap().cookie_enc;
            let (status, first) = admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/accounts/115/device-code",
                Some(TOKEN),
                Some(json!({"account_name":"original","target_account_id":id.as_uuid()})),
            )
            .await;
            assert_eq!(status, 200);
            let sid = first["session_id"].as_str().unwrap();
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                let (_, result) = admin_call(
                    fx.app.clone(),
                    "POST",
                    "/api/v1/accounts/115/poll",
                    Some(TOKEN),
                    Some(json!({"session_id":sid})),
                )
                .await;
                if ["exchanged", "failed"].contains(&result["state"].as_str().unwrap_or("")) {
                    assert_eq!(
                        result["state"],
                        if user == "42" { "exchanged" } else { "failed" }
                    );
                    break;
                }
                assert!(Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let after = accounts::get(&pool, id).await.unwrap().unwrap();
            assert_eq!(
                after.token_version,
                before.token_version + if user == "42" { 1 } else { 0 }
            );
            assert_eq!(
                events::source(&pool, id).await.unwrap().unwrap().cookie_enc,
                cookie
            );
            // The unverified repository path cannot bypass the pin either.
            let credentials = after
                .into_domain(&fx.app.key)
                .unwrap()
                .credentials()
                .clone();
            assert_eq!(
                accounts::reauthorize(&pool, id, &credentials, &fx.app.key)
                    .await
                    .unwrap(),
                accounts::Reauth::NotFound
            );
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn single_scan_independent_cookie_update_accepts_its_own_oauth_refresh() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = setup(&pool, Duration::from_secs(30)).await;
        let id = pinned(&fx, &pool).await;
        fx.storage
            .queue_refresh(Ok(tokens("AT-REFRESHED", "RT-REFRESHED")));
        Mock::given(path("/open/user/info"))
            .and(wiremock::matchers::header("authorization", "Bearer AT-OLD"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"state":false,"code":40140125})),
            )
            .mount(&wire)
            .await;
        Mock::given(path("/open/user/info"))
            .and(wiremock::matchers::header(
                "authorization",
                "Bearer AT-REFRESHED",
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"state":true,"data":{"user_id":"42"}})),
            )
            .mount(&wire)
            .await;
        Mock::given(path("/android/behavior/detail"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"state":true,"data":{"list":[]}})),
            )
            .mount(&wire)
            .await;
        let before = accounts::get(&pool, id)
            .await
            .unwrap()
            .unwrap()
            .token_version;
        let (status, body) = admin_call(
            fx.app.clone(),
            "PUT",
            &format!("/api/v1/accounts/{id}/events"),
            Some(TOKEN),
            Some(json!({"cookie":"UID=42_A1; CID=new; SEID=new; KID=new"})),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            accounts::get(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .token_version,
            before + 1
        );
        assert_eq!(
            events::source(&pool, id).await.unwrap().unwrap().generation,
            2
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
