//! Offline, deterministic protocol tests for the 115 Open Platform adapter.
//! Every host family is pointed at one wiremock server; mocks assert the exact
//! request shape the Wave 0 spike recorded.

use std::sync::Arc;

use time::OffsetDateTime;
use vane_core::{credentials::Credentials, enums::DriverKind, ids::FileId, secret::SecretString};
use vane_drivers::{
    DriverError, DriverRegistry, ErrorKind, Open115Driver, StorageDriver,
    open115::{Open115Bases, Pkce, PollStatus},
};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header, method, path, query_param, query_param_is_missing},
};

const APP_ID: u64 = 100197369;

#[cfg(test)]
mod support {
    use super::*;

    pub(crate) fn creds() -> Credentials {
        let now = OffsetDateTime::now_utc();
        Credentials::new(
            SecretString::new("ACCESS-TOKEN"),
            SecretString::new("REFRESH-TOKEN"),
            now + time::Duration::hours(2),
            now + time::Duration::days(365),
        )
        .unwrap()
    }

    pub(crate) fn driver(base: &str) -> Open115Driver {
        Open115Driver::with_bases(Open115Bases::all(base), 1000).unwrap()
    }
}

use support::*;

#[tokio::test]
async fn device_flow_runs_the_three_verified_steps() {
    let server = MockServer::start().await;
    let d = driver(&server.uri());

    // Step 1: form fields per the official doc.
    Mock::given(method("POST"))
        .and(path("/open/authDeviceCode"))
        .and(body_string_contains(format!("client_id={APP_ID}")))
        .and(body_string_contains("code_challenge_method=sha256"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": 1, "code": 0, "errno": 0, "error": "",
            "data": {"uid": "dev-uid", "time": 1795956037, "qrcode": "https://115.com/s/dev-uid", "sign": "sig"}
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (pkce, code) = d.start_device_auth(APP_ID).await.unwrap();
    assert_eq!(code.uid, "dev-uid");
    assert_eq!(
        code.time, "1795956037",
        "numeric `time` is carried as a string"
    );
    assert!(
        code.qrcode.starts_with("https://115.com/"),
        "qrcode is content, not an image"
    );
    assert_eq!(pkce.challenge, Pkce::challenge_for(pkce.verifier.expose()));
    assert!(!format!("{pkce:?}").contains(pkce.verifier.expose()));

    // Step 2: long-poll with uid/time/sign → scanned → confirmed.
    Mock::given(method("GET"))
        .and(path("/get/status/"))
        .and(query_param("uid", "dev-uid"))
        .and(query_param("time", "1795956037"))
        .and(query_param("sign", "sig"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"state": 1, "code": 0, "data": {"status": 1, "msg": "扫描成功"}}),
        ))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/get/status/"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"state": 1, "code": 0, "data": {"status": 2}})),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/get/status/"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"state": 1, "code": 0})),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/get/status/"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"state": 0, "code": 0})),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/get/status/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"state": 1, "data": {"status": -1, "msg": "二维码已过期"}}),
        ))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    assert_eq!(d.poll_device(&code).await.unwrap(), PollStatus::Scanned);
    assert_eq!(d.poll_device(&code).await.unwrap(), PollStatus::Confirmed);
    assert_eq!(d.poll_device(&code).await.unwrap(), PollStatus::Pending);
    assert_eq!(d.poll_device(&code).await.unwrap(), PollStatus::Invalid);
    assert_eq!(d.poll_device(&code).await.unwrap(), PollStatus::Expired);

    // Step 3: uid + the original verifier.
    let verifier = pkce.verifier.expose().to_owned();
    Mock::given(method("POST"))
        .and(path("/open/deviceCodeToToken"))
        .and(body_string_contains("uid=dev-uid"))
        .and(body_string_contains(format!("code_verifier={verifier}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": 1, "code": 0, "errno": 0, "error": "",
            "data": {"access_token": "AT", "refresh_token": "RT", "expires_in": 7200}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let tokens = d.exchange_device_token(&code, &pkce).await.unwrap();
    assert_eq!(tokens.expires_in, 7200);
    assert_eq!(tokens.access_token.expose(), "AT");
}

#[tokio::test]
async fn refresh_maps_the_deterministic_error_codes() {
    let server = MockServer::start().await;
    let d = driver(&server.uri());
    let rt = SecretString::new("REFRESH-TOKEN");

    let respond = |body: serde_json::Value| {
        Mock::given(method("POST"))
            .and(path("/open/refreshToken"))
            .and(body_string_contains("refresh_token=REFRESH-TOKEN"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
    };

    respond(serde_json::json!({"state": 1, "code": 0, "errno": 0, "error": "", "data": {"access_token": "NEW-AT", "refresh_token": "NEW-RT", "expires_in": 7200}}))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let t = d.refresh(&rt).await.unwrap();
    assert_eq!(
        (
            t.access_token.expose(),
            t.refresh_token.expose(),
            t.expires_in
        ),
        ("NEW-AT", "NEW-RT", 7200)
    );

    for (body, kind) in [
        (
            serde_json::json!({"state": 0, "code": 40140117, "errno": 40140117, "error": "刷新过于频繁，请稍后再试"}),
            ErrorKind::RefreshThrottled,
        ),
        (
            serde_json::json!({"state": 0, "code": 40140116, "errno": 40140116, "error": "refresh_token 无效（已解除授权）"}),
            ErrorKind::ReauthRequired,
        ),
        (
            serde_json::json!({"state": 0, "errno": 40140119, "error": "refresh_token 已过期"}),
            ErrorKind::ReauthRequired,
        ),
        (
            serde_json::json!({"state": 0, "errno": 40140120}),
            ErrorKind::ReauthRequired,
        ),
        (
            serde_json::json!({"state": 0, "errno": 40140137, "error": "终态"}),
            ErrorKind::ReauthRequired,
        ),
        (
            serde_json::json!({"state": 0, "errno": 40140118, "error": "开发者证件已过期"}),
            ErrorKind::AppMisconfigured,
        ),
        (
            serde_json::json!({"state": 0, "errno": 40140110, "error": "应用已过期"}),
            ErrorKind::AppMisconfigured,
        ),
        (
            serde_json::json!({"state": 0, "errno": 40140125, "error": "access_token 无效"}),
            ErrorKind::AuthExpired,
        ),
        (
            serde_json::json!({"state": 0, "errno": 40140121}),
            ErrorKind::RefreshFailed,
        ),
        (
            serde_json::json!({"state": 0, "errno": 40110000, "error": "请求异常需要重试"}),
            ErrorKind::Retryable,
        ),
        (
            serde_json::json!({"state": 0, "errno": 990002, "error": "参数错误。"}),
            ErrorKind::Permanent,
        ),
    ] {
        respond(body).up_to_n_times(1).mount(&server).await;
        let err = d.refresh(&rt).await.unwrap_err();
        assert!(
            matches!(err, DriverError::Upstream { kind: k, .. } if k == kind),
            "expected {kind:?}, got {err:?}"
        );
    }
    // Wave 0: the refresh endpoint is rate limited — never hammer it in tests.
    let err = d.refresh(&rt).await.unwrap_err();
    assert!(
        matches!(
            err,
            DriverError::Transport(_) | DriverError::Upstream { .. }
        ),
        "no mock left: {err:?}"
    );
}

#[tokio::test]
async fn listing_keeps_19_digit_ids_as_strings_and_filters_unfinished_rows() {
    let server = MockServer::start().await;
    let d = driver(&server.uri());
    let numeric_fid: u64 = 3531545733687674737; // serde_json infers i32 for bare literals
    Mock::given(method("GET"))
        .and(path("/open/ufile/files"))
        .and(query_param("cid", "0"))
        .and(query_param("offset", "0"))
        .and(query_param("limit", "1000"))
        .and(query_param("custom_order", "2"))
        .and(query_param("o", "user_utime"))
        .and(query_param("asc", "0"))
        .and(query_param("fc_mix", "0"))
        .and(query_param_is_missing("cur"))
        .and(header("Authorization", "Bearer ACCESS-TOKEN"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": true, "code": 0, "message": "", "count": "5", "offset": 0, "limit": "1000",
            "path": [{"name": "文件", "cid": 0}],
            "data": [
                {"fid": "2323423573680609857", "pid": "0", "fn": "Movie.mkv", "fc": "1", "fs": "34146283464", "sha1": "2CBBC874F1DF3C4A96F630B312FA4C279E5A59D7",
                 "pc": "dtctprlmfkl4exiok", "upt": 1767189969, "ico": "mkv", "isv": 1, "aid": "1", "fta": "1"},
                {"fid": numeric_fid, "pid": "0", "fn": "Folder", "fc": "0", "pc": "fcs7yr523ejnukrdyo", "upt": "1760160620", "aid": "1"},
                {"fid": "3000000000000000001", "pid": "0", "fn": "partial.mkv", "fc": "1", "fs": 5, "pc": "dpartial000000001", "aid": "1", "fta": "0"},
                {"fid": "3000000000000000002", "pid": "0", "fn": "recycled.mkv", "fc": "1", "fs": 5, "pc": "drecycled00000001", "aid": "7", "fta": "1"},
                {"fid": "3000000000000000003", "pid": "0", "fn": "weird.bin", "fc": "2", "fs": 5, "pc": "dweird0000000001", "aid": "1", "fta": "1"}
            ]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let page = d
        .list_dir(&creds(), &FileId::new("0").unwrap(), 0, 1000)
        .await
        .unwrap();
    assert_eq!(
        page.entries.len(),
        2,
        "unfinished, recycled and undocumented-category rows are dropped"
    );
    let movie = &page.entries[0];
    assert_eq!(
        movie.file_id.as_str(),
        "2323423573680609857",
        "19-digit id survives as an exact string"
    );
    assert_eq!(movie.size_bytes, 34146283464u64);
    assert_eq!(
        movie.play_key.as_ref().map(|k| k.as_str()),
        Some("dtctprlmfkl4exiok")
    );
    assert_eq!(
        movie.sha1.as_ref().map(|s| s.as_str()),
        Some("2cbbc874f1df3c4a96f630b312fa4c279e5a59d7"),
        "sha1 is lower-cased"
    );
    assert_eq!(movie.mtime.map(|t| t.unix_timestamp()), Some(1767189969));
    assert_eq!(movie.ext.as_ref().map(|e| e.as_str()), Some("mkv"));
    let folder = &page.entries[1];
    assert!(folder.is_dir && folder.size_bytes == 0 && folder.ext.is_none());
    assert_eq!(
        folder.file_id.as_str(),
        "3531545733687674737",
        "numeric fid is read as its exact decimal"
    );
    assert_eq!(page.total_count, Some(5));
    // A full page means there may be more; a short page ends the listing.
    assert_eq!(
        page.next_offset, None,
        "2 usable rows < limit 1000 → exhausted (page_len is the raw count)"
    );
}

#[tokio::test]
async fn listing_errors_follow_the_state_machine() {
    let server = MockServer::start().await;
    let d = driver(&server.uri());
    for (status, body, kind, why) in [
        (
            200,
            serde_json::json!({"state": 0, "code": 40140125, "error": "access_token 无效"}),
            ErrorKind::AuthExpired,
            "access_token invalid",
        ),
        (
            200,
            serde_json::json!({"state": false, "code": 40140116, "message": "refresh_token 无效"}),
            ErrorKind::ReauthRequired,
            "refresh_token invalid",
        ),
        (
            200,
            serde_json::json!({"state": false, "code": 0, "message": ""}),
            ErrorKind::Permanent,
            "failure state with code 0 is never a success",
        ),
        (
            429,
            serde_json::json!({"state": false, "code": 429, "message": "请求过于频繁"}),
            ErrorKind::RateLimited,
            "HTTP 429",
        ),
        (
            503,
            serde_json::json!({"state": false, "code": 503}),
            ErrorKind::Retryable,
            "a gateway 5xx is transient even when it echoes a code",
        ),
    ] {
        Mock::given(method("GET"))
            .and(path("/open/ufile/files"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let err = d
            .list_dir(&creds(), &FileId::new("0").unwrap(), 0, 10)
            .await
            .unwrap_err();
        assert!(
            matches!(err, DriverError::Upstream { kind: k, .. } if k == kind),
            "{why}: {err:?}"
        );
    }
}

#[tokio::test]
async fn download_url_passes_the_user_agent_byte_for_byte_and_parses_expiry() {
    let server = MockServer::start().await;
    let d = driver(&server.uri());
    let expires = 1795963673i64;
    Mock::given(method("POST"))
        .and(path("/open/ufile/downurl"))
        .and(header("User-Agent", "Lavf/61.7.100"))
        .and(header("Authorization", "Bearer ACCESS-TOKEN"))
        .and(body_string_contains("pick_code=dtctprlmfkl4exiok"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": true, "code": 0, "message": "",
            "data": {"2323423573680609857": {
                "file_name": "肖申克的救赎 (1993).mkv", "file_size": "34146283464", "pick_code": "dtctprlmfkl4exiok",
                "sha1": "2CBBC874F1DF3C4A96F630B312FA4C279E5A59D7",
                "url": {"url": format!("https://cdnfhnfile.115cdn.net/x.mkv?t={expires}&u=325350384&s=abc&d=vip&k=def&us=ghi&uc=10&v=1")}
            }}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let link = d
        .download_url(
            &creds(),
            &vane_core::ids::PlayKey::new("dtctprlmfkl4exiok").unwrap(),
            "Lavf/61.7.100",
        )
        .await
        .unwrap();
    assert_eq!(link.expires_at.map(|t| t.unix_timestamp()), Some(expires));
    assert!(link.url.starts_with("https://cdnfhnfile.115cdn.net/"));
    assert_eq!(link.size_bytes, 34146283464u64);

    // A different UA is a different request (the mock for Lavf no longer matches → 404 from wiremock).
    let err = d
        .download_url(
            &creds(),
            &vane_core::ids::PlayKey::new("dtctprlmfkl4exiok").unwrap(),
            "Mozilla/5.0",
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Permanent);
}

#[tokio::test]
async fn search_by_sha1_uses_long_field_names_and_scopes_to_root() {
    let server = MockServer::start().await;
    let d = driver(&server.uri());
    Mock::given(method("GET"))
        .and(path("/open/ufile/search"))
        .and(query_param("search_value", "35d66e35932bf2d4193751afb183af906d720469"))
        .and(query_param("cid", "2930832186240190539"))
        .and(query_param("fc", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": true, "code": 0, "count": 1,
            "data": [{"file_id": "3573046917887689733", "user_id": "325350384", "sha1": "35D66E35932BF2D4193751AFB183AF906D720469",
                      "file_name": "_vane_spike_resume.docx", "file_size": "12127", "pick_code": "d05dcvdgx13i5xlr9",
                      "parent_id": "0", "area_id": "1", "file_category": "1", "ico": "docx"}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let hits = d
        .search_by_sha1(
            &creds(),
            &vane_core::ids::Sha1Hex::new("35d66e35932bf2d4193751afb183af906d720469").unwrap(),
            &FileId::new("2930832186240190539").unwrap(),
            20,
        )
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].file_id.as_str(), "3573046917887689733");
    assert_eq!(hits[0].ext.as_ref().map(|e| e.as_str()), Some("docx"));
}

#[tokio::test]
async fn search_retries_one_empty_body_and_fails_closed_on_the_second() {
    let server = MockServer::start().await;
    let d = driver(&server.uri());
    let sha1 = vane_core::ids::Sha1Hex::new("35d66e35932bf2d4193751afb183af906d720469").unwrap();
    let root = FileId::new("2930832186240190539").unwrap();

    // Wave 0: the first answer is 200 with an empty body, the retry answers.
    Mock::given(method("GET"))
        .and(path("/open/ufile/search"))
        .respond_with(ResponseTemplate::new(200))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/open/ufile/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": true, "code": 0, "data": []
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let hits = d.search_by_sha1(&creds(), &sha1, &root, 20).await.unwrap();
    assert!(
        hits.is_empty(),
        "an explicit empty result page is a valid answer"
    );
    assert_eq!(
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == "/open/ufile/search")
            .count(),
        2,
        "exactly one retry"
    );

    // Two empty bodies in a row: a protocol error, never "no results" (the
    // delete re-validation would otherwise treat a glitch as proof of absence).
    for _ in 0..2 {
        Mock::given(method("GET"))
            .and(path("/open/ufile/search"))
            .respond_with(ResponseTemplate::new(200).set_body_string("  "))
            .up_to_n_times(1)
            .mount(&server)
            .await;
    }
    let err = d
        .search_by_sha1(&creds(), &sha1, &root, 20)
        .await
        .unwrap_err();
    assert!(matches!(err, DriverError::Protocol(_)), "{err:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}

#[test]
fn registry_resolves_open115_and_capabilities_are_declared() {
    let mut reg = DriverRegistry::empty();
    let d = driver("http://unused");
    assert_eq!(d.kind(), DriverKind::Open115);
    assert!(
        d.capabilities().download_url_ua_bound
            && d.capabilities().search_by_sha1
            && d.capabilities().pick_code_is_play_key
    );
    reg.register(Arc::new(d));
    assert_eq!(reg.kinds(), vec![DriverKind::Open115]);
    assert!(reg.get(DriverKind::Open115).is_some());
    assert_eq!(
        reg.get(DriverKind::Open115).unwrap().kind(),
        DriverKind::Open115
    );
}

#[tokio::test]
async fn transport_failures_are_retryable_and_redacted() {
    let d = driver("http://127.0.0.1:9"); // nothing listens here
    let err = d.probe(&creds()).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Retryable);
    assert!(
        !err.to_string().contains("ACCESS-TOKEN"),
        "transport errors must not leak tokens: {err}"
    );
}
