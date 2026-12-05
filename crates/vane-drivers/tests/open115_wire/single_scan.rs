#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use serde_json::json;
use vane_drivers::open115::{
    DeviceCode,
    events::{EventClient, EventCookie, EventError},
};

fn cookie() -> EventCookie {
    EventCookie::new("UID=42_A1; CID=private-c; SEID=private-s; KID=private-k").unwrap()
}
fn code() -> DeviceCode {
    DeviceCode {
        uid: "open-ticket".into(),
        time: "1".into(),
        sign: "secret-sign".into(),
        qrcode: "https://115.com/open-ticket".into(),
    }
}

#[tokio::test]
async fn cookie_confirms_exact_openapi_ticket_without_bearer_or_pkce_disclosure() {
    let wire = MockServer::start().await;
    for endpoint in ["/api/2.0/prompt.php", "/api/2.0/slogin.php"] {
        Mock::given(method("GET"))
            .and(path(endpoint))
            .and(header("cookie", cookie().secret().expose()))
            .and(query_param("uid", "open-ticket"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0})))
            .expect(1)
            .mount(&wire)
            .await;
    }
    let client = EventClient::with_bases(&wire.uri(), &wire.uri(), &wire.uri()).unwrap();
    client.confirm_openapi(&cookie(), &code()).await.unwrap();
    let requests = wire.received_requests().await.unwrap();
    assert_eq!(requests[0].url.path(), "/api/2.0/prompt.php");
    assert_eq!(requests[1].url.path(), "/api/2.0/slogin.php");
    assert_eq!(requests[0].url.query_pairs().count(), 1);
    assert_eq!(
        requests[1]
            .url
            .query_pairs()
            .collect::<std::collections::BTreeMap<_, _>>(),
        [
            ("key".into(), "open-ticket".into()),
            ("uid".into(), "open-ticket".into()),
            ("client".into(), "0".into())
        ]
        .into_iter()
        .collect()
    );
    for req in &requests {
        assert!(!req.headers.contains_key("authorization"));
        assert!(!req.url.as_str().contains("secret-sign"));
        assert!(req.body.is_empty());
    }
}

#[tokio::test]
async fn automatic_confirmation_fails_closed_and_never_follows_redirects() {
    let wire = MockServer::start().await;
    let client = EventClient::with_bases(&wire.uri(), &wire.uri(), &wire.uri()).unwrap();
    for (status, body, expected) in [
        (200, json!({"data":{}}), EventError::Protocol),
        (
            200,
            json!({"state":false,"errno":99,"error":"private-cookie"}),
            EventError::Auth,
        ),
        (200, json!({"state":true,"errno":99}), EventError::Protocol),
        (
            200,
            json!({"state":true,"code":"private-token"}),
            EventError::Protocol,
        ),
        (429, json!({}), EventError::RateLimited),
        (302, json!({}), EventError::Transport),
    ] {
        wire.reset().await;
        Mock::given(path("/api/2.0/prompt.php"))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("location", format!("{}/must-not-follow", wire.uri()))
                    .set_body_json(body),
            )
            .mount(&wire)
            .await;
        let error = client
            .confirm_openapi(&cookie(), &code())
            .await
            .unwrap_err();
        assert_eq!(error, expected);
        assert!(!error.to_string().contains("private"));
        assert_eq!(wire.received_requests().await.unwrap().len(), 1);
    }
    wire.reset().await;
    Mock::given(path("/api/2.0/prompt.php"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 2 * 1024 * 1024 + 1]))
        .mount(&wire)
        .await;
    assert_eq!(
        client
            .confirm_openapi(&cookie(), &code())
            .await
            .unwrap_err(),
        EventError::Protocol
    );
}

#[tokio::test]
async fn cookie_confirmation_reports_invalid_app_ids_without_misdiagnosing_cookie_expiry() {
    let wire = MockServer::start().await;
    let client = EventClient::with_bases(&wire.uri(), &wire.uri(), &wire.uri()).unwrap();
    for endpoint in ["/api/2.0/prompt.php", "/api/2.0/slogin.php"] {
        for (status, state, field, business_code) in [
            (200, json!(false), "code", json!(40140106)),
            (400, json!(0), "errno", json!("40140107")),
            (403, json!(false), "code", json!(40140108)),
            (200, json!(true), "errno", json!(40140109)),
            (200, json!("0"), "code", json!("40140110")),
            (200, json!(false), "errno", json!(40140118)),
        ] {
            wire.reset().await;
            if endpoint.ends_with("slogin.php") {
                Mock::given(path("/api/2.0/prompt.php"))
                    .respond_with(
                        ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0})),
                    )
                    .expect(1)
                    .mount(&wire)
                    .await;
            }
            let mut body = json!({"state":state,"message":"private-cookie-and-ticket"});
            body[field] = business_code;
            Mock::given(path(endpoint))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .expect(1)
                .mount(&wire)
                .await;
            let error = client
                .confirm_openapi(&cookie(), &code())
                .await
                .unwrap_err();
            assert_eq!(error, EventError::AppMisconfigured);
            assert!(!format!("{error} {error:?}").contains("private"));
            let requests = wire.received_requests().await.unwrap();
            assert_eq!(
                requests.len(),
                if endpoint.ends_with("slogin.php") {
                    2
                } else {
                    1
                }
            );
            wire.verify().await;
        }
    }
}
