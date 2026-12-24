use super::*;
use serde_json::json;
use vane_drivers::downloads::CloudDownloads;
use vane_drivers::drive115::openapi::organizer_write::OrganizerWrite;

#[tokio::test]
async fn singleton_organizer_writes_use_exact_multipart_fields_and_preserve_large_ids() {
    let wire = MockServer::start().await;
    let driver = driver(&wire.uri());
    let id = FileId::new("9007199254740993").unwrap();
    for (request, endpoint, fields, reply) in [
        (
            OrganizerWrite::CreateDirectory {
                parent: id.clone(),
                name: "旅行".into(),
            },
            "/open/folder/add",
            vec![("pid", "9007199254740993"), ("file_name", "旅行")],
            json!({"state":true,"data":{"file_id":9007199254740995_u64}}),
        ),
        (
            OrganizerWrite::MoveFile {
                id: id.clone(),
                parent: FileId::new("9007199254740995").unwrap(),
            },
            "/open/ufile/move",
            vec![
                ("file_ids", "9007199254740993"),
                ("to_cid", "9007199254740995"),
            ],
            json!({"state":true}),
        ),
        (
            OrganizerWrite::Recycle {
                id: id.clone(),
                parent: FileId::new("9007199254740995").unwrap(),
            },
            "/open/ufile/delete",
            vec![
                ("file_ids", "9007199254740993"),
                ("parent_id", "9007199254740995"),
            ],
            json!({"state":true}),
        ),
        (
            OrganizerWrite::RenameFile {
                id: id.clone(),
                name: "旅行-字幕.mp4".into(),
            },
            "/open/ufile/update",
            vec![
                ("file_id", "9007199254740993"),
                ("file_name", "旅行-字幕.mp4"),
            ],
            json!({"state":true}),
        ),
    ] {
        Mock::given(method("POST"))
            .and(path(endpoint))
            .and(header("authorization", "Bearer ACCESS-TOKEN"))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply))
            .expect(1)
            .mount(&wire)
            .await;
        let receipt = driver.organizer_write(&creds(), &request).await.unwrap();
        assert_eq!(
            receipt.created_id.as_ref().map(|id| id.as_str()),
            matches!(request, OrganizerWrite::CreateDirectory { .. }).then_some("9007199254740995")
        );
        let requests = wire.received_requests().await.unwrap();
        let last = requests.last().unwrap();
        let body = String::from_utf8(last.body.clone()).unwrap();
        assert!(
            last.headers["content-type"]
                .to_str()
                .unwrap()
                .starts_with("multipart/form-data; boundary=")
        );
        assert_eq!(body.matches("Content-Disposition").count(), fields.len());
        for (key, value) in fields {
            assert!(
                body.contains(&format!("name=\"{key}\"\r\n\r\n{value}\r\n")),
                "{body}"
            );
        }
        assert!(!body.contains("ACCESS-TOKEN"));
    }
}

#[tokio::test]
async fn write_errors_are_typed_sanitized_and_never_retried_by_transport() {
    for (status, body, kind) in [
        (
            200,
            json!({"state":false,"code":20004,"message":"secret-body"}),
            Some(ErrorKind::Permanent),
        ),
        (
            200,
            json!({"state":false,"code":40140125,"message":"secret-body"}),
            Some(ErrorKind::AuthExpired),
        ),
        (
            429,
            json!({"message":"secret-body"}),
            Some(ErrorKind::RateLimited),
        ),
        (
            503,
            json!({"state":false,"code":503,"message":"secret-body"}),
            Some(ErrorKind::Retryable),
        ),
        (
            200,
            json!({"state":false,"code":0,"message":"secret-body"}),
            Some(ErrorKind::Permanent),
        ),
        (
            200,
            json!({"data":{"file_id":"99"}}),
            Some(ErrorKind::Permanent),
        ),
    ] {
        let wire = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .expect(1)
            .mount(&wire)
            .await;
        let error = driver(&wire.uri())
            .organizer_write(
                &creds(),
                &OrganizerWrite::RenameFile {
                    id: FileId::new("88").unwrap(),
                    name: "旅行.mp4".into(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(Some(error.kind()), kind);
        assert!(!error.to_string().contains("secret-body"));
        assert_eq!(wire.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn successful_create_requires_explicit_valid_unreused_id() {
    for reply in [
        json!({"state":true}),
        json!({"state":true,"data":{"cid":"99"}}),
        json!({"state":true,"data":{"file_id":"0"}}),
        json!({"state":true,"data":{"file_id":"088"}}),
        json!({"state":true,"data":{"file_id":"88"}}),
        json!({"state":true,"data":{"file_id":9.1}}),
    ] {
        let wire = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply))
            .expect(1)
            .mount(&wire)
            .await;
        assert!(matches!(
            driver(&wire.uri())
                .organizer_write(
                    &creds(),
                    &OrganizerWrite::CreateDirectory {
                        parent: FileId::new("88").unwrap(),
                        name: "旅行".into()
                    }
                )
                .await,
            Err(DriverError::Protocol(_))
        ));
    }
}

#[tokio::test]
async fn malformed_bodies_and_redirects_stop_without_following_or_exposing_content() {
    for response in [
        ResponseTemplate::new(200).set_body_string("secret-body"),
        ResponseTemplate::new(302)
            .insert_header("Location", "/must-not-follow")
            .set_body_json(json!({"state":true})),
    ] {
        let wire = MockServer::start().await;
        Mock::given(path("/open/ufile/update"))
            .respond_with(response)
            .expect(1)
            .mount(&wire)
            .await;
        let error = driver(&wire.uri())
            .organizer_write(
                &creds(),
                &OrganizerWrite::RenameFile {
                    id: FileId::new("88").unwrap(),
                    name: "旅行.mp4".into(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(error, DriverError::Protocol(_)));
        assert!(!error.to_string().contains("secret-body"));
        assert_eq!(wire.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn illegal_names_and_noncanonical_ids_fail_before_http() {
    let wire = MockServer::start().await;
    for n in [
        "",
        "../bad",
        "x/y",
        "x\\y",
        "x:bad",
        " x",
        "x.",
        "x\nsecret",
    ] {
        assert!(
            driver(&wire.uri())
                .organizer_write(
                    &creds(),
                    &OrganizerWrite::RenameFile {
                        id: FileId::new("88").unwrap(),
                        name: n.into()
                    }
                )
                .await
                .is_err()
        );
    }
    assert!(FileId::new("arbitrary").is_err());
    for id in ["0", "088"] {
        assert!(
            driver(&wire.uri())
                .organizer_write(
                    &creds(),
                    &OrganizerWrite::MoveFile {
                        id: FileId::new(id).unwrap(),
                        parent: FileId::new("99").unwrap()
                    }
                )
                .await
                .is_err()
        );
    }
    assert!(wire.received_requests().await.unwrap().is_empty());
}

#[cfg(feature = "test-hooks")]
#[test]
fn offline_gate_rejects_dns_real_hosts_embedded_credentials_and_paths() {
    assert!(driver("http://127.0.0.1:32123").has_loopback_test_bases());
    for url in [
        "http://localhost:32123",
        "https://127.0.0.1:32123",
        "http://example.com",
        "http://127.0.0.1/path",
        "http://127.0.0.1?token=x",
        "http://127.0.0.1#frag",
        "http://user:secret@127.0.0.1",
        "http://[::1]:32123",
    ] {
        assert!(!driver(url).has_loopback_test_bases(), "{url}");
    }
    assert!(!Open115Driver::new().unwrap().has_loopback_test_bases());
}

#[tokio::test(start_paused = true)]
async fn business_recheck_happens_after_wire_wait_and_refusal_sends_nothing() {
    use vane_drivers::traffic::Traffic;
    let driver = driver("http://127.0.0.1:9");
    let traffic = Traffic::new(Default::default());
    driver.set_traffic(traffic.clone());
    let mut permits = Vec::new();
    for _ in 0..vane_core::resources::ResourceParams::default().cloud_background_in_flight {
        permits.push(traffic.acquire().await.unwrap());
    }
    let release = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert_eq!(traffic.snapshot().background_waiting, 1);
        drop(permits);
    });
    let start = tokio::time::Instant::now();
    let result = driver
        .organizer_write_checked(
            &creds(),
            &OrganizerWrite::RenameFile {
                id: FileId::new("88").unwrap(),
                name: "new.mp4".into(),
            },
            || async {
                assert!(start.elapsed() >= std::time::Duration::from_secs(1));
                Err(DriverError::Protocol("cancelled after waiting".into()))
            },
        )
        .await;
    release.await.unwrap();
    // A connection to this unused port would instead report a transport error.
    assert!(matches!(result, Err(DriverError::Protocol(_))));
}

#[tokio::test]
async fn shared_closed_gate_blocks_openapi_auth_events_and_writes_before_http() {
    use vane_drivers::drive115::web::WebClient;
    use vane_drivers::traffic::Traffic;
    let wire = MockServer::start().await;
    let traffic = Traffic::new(Default::default());
    traffic.close();
    let driver = driver(&wire.uri());
    driver.set_traffic(traffic.clone());
    let events = WebClient::with_bases(&wire.uri(), &wire.uri(), &wire.uri()).unwrap();
    events.set_traffic(traffic);
    assert!(matches!(
        driver.probe(&creds()).await,
        Err(DriverError::AdmissionDenied)
    ));
    assert!(matches!(
        driver.start_device_auth(APP_ID).await,
        Err(DriverError::AdmissionDenied)
    ));
    assert!(matches!(
        driver.refresh(&SecretString::new("test-refresh")).await,
        Err(DriverError::AdmissionDenied)
    ));
    assert!(matches!(
        driver.offline_quota(&creds()).await,
        Err(DriverError::AdmissionDenied)
    ));
    assert!(
        driver
            .list_dir(&creds(), &FileId::new("0").unwrap(), 0, 10)
            .await
            .is_err()
    );
    assert!(
        driver
            .organizer_write(
                &creds(),
                &OrganizerWrite::RenameFile {
                    id: FileId::new("88").unwrap(),
                    name: "new.mp4".into()
                }
            )
            .await
            .is_err()
    );
    assert!(events.qr_start().await.is_err());
    assert!(wire.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn batch_writes_use_one_form_with_canonical_distinct_ids() {
    let wire = MockServer::start().await;
    let driver = driver(&wire.uri());
    let parent = FileId::new("80").unwrap();
    let ids = vec![
        FileId::new("9007199254740993").unwrap(),
        FileId::new("9007199254740995").unwrap(),
    ];
    for (action, endpoint, destination) in [
        (
            OrganizerWrite::MoveBatch {
                ids: ids.clone(),
                parent: parent.clone(),
            },
            "/open/ufile/move",
            "to_cid",
        ),
        (
            OrganizerWrite::RecycleBatch {
                ids: ids.clone(),
                parent: parent.clone(),
            },
            "/open/ufile/delete",
            "parent_id",
        ),
    ] {
        Mock::given(method("POST"))
            .and(path(endpoint))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":[]})),
            )
            .expect(1)
            .mount(&wire)
            .await;
        driver.organizer_write(&creds(), &action).await.unwrap();
        let requests = wire.received_requests().await.unwrap();
        let body = std::str::from_utf8(&requests.last().unwrap().body).unwrap();
        assert!(body.contains("name=\"file_ids\"\r\n\r\n9007199254740993,9007199254740995\r\n"));
        assert!(body.contains(&format!("name=\"{destination}\"\r\n\r\n80\r\n")));
    }
    for invalid in [
        vec![],
        vec![parent.clone()],
        vec![ids[0].clone(); 2],
        vec![FileId::new("0").unwrap()],
    ] {
        assert!(
            driver
                .organizer_write(
                    &creds(),
                    &OrganizerWrite::RecycleBatch {
                        ids: invalid,
                        parent: parent.clone()
                    }
                )
                .await
                .is_err()
        );
    }
    assert_eq!(wire.received_requests().await.unwrap().len(), 2);
}
