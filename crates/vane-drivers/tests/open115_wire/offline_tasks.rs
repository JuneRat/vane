use super::*;
use serde_json::json;
use vane_cloud::enums::{OfflineClearScope, OfflineTaskStatus};
use vane_drivers::downloads::CloudDownloads;

use vane_core::ids::OfflineTaskHash;
use vane_drivers::drive115::openapi::offline_tasks::OfflineLinks;

const HASH: &str = "0123456789abcdef0123456789abcdef012";

#[tokio::test]
async fn reads_preserve_auth_recovery_while_writes_treat_all_5xx_as_uncertain() {
    let wire = MockServer::start().await;
    let driver = driver(&wire.uri());
    Mock::given(path("/open/offline/get_task_list"))
        .respond_with(
            ResponseTemplate::new(503)
                .set_body_json(json!({"state":false,"code":40140125,"message":"SECRET"})),
        )
        .mount(&wire)
        .await;
    let error = driver.offline_tasks(&creds(), 1).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AuthExpired);
    assert!(!format!("{error:?}").contains("SECRET"));
    let input = OfflineLinks::new(
        vec!["https://example.com".into()],
        FileId::new("0").unwrap(),
    )
    .unwrap();
    Mock::given(path("/open/offline/add_task_urls"))
        .respond_with(
            ResponseTemplate::new(503)
                .set_body_json(json!({"state":false,"code":40140125,"message":"SECRET"})),
        )
        .expect(1)
        .mount(&wire)
        .await;
    let error = driver.offline_add(&creds(), &input).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Retryable);
    assert!(!format!("{error:?}").contains("SECRET"));
    wire.verify().await;
    wire.reset().await;
    Mock::given(path("/open/offline/add_task_urls"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "/unexpected")
                .set_body_json(json!({"state":true,"code":0})),
        )
        .expect(1)
        .mount(&wire)
        .await;
    assert!(matches!(
        driver.offline_add(&creds(), &input).await.unwrap_err(),
        DriverError::Protocol(_)
    ));
    assert_eq!(wire.received_requests().await.unwrap().len(), 1);
}

#[test]
fn validates_supported_sources_and_rejects_ambiguous_or_unbounded_batches() {
    let sources = [
        "https://user:PRIVATE@example.com/file?signature=SECRET",
        "http://example.com/file",
        "ftp://example.com/file",
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        "magnet:?xt=urn:btih:ABCDEFGHIJKLMNOPQRSTUVWXYZ234567",
        "magnet:?xt=urn:btmh:12200123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "ed2k://|file|test.mkv|123|0123456789abcdef0123456789abcdef|/",
    ];
    let input = OfflineLinks::new(
        sources.iter().map(|s| format!("  {s}  ")).collect(),
        FileId::new("0").unwrap(),
    )
    .unwrap();
    assert!(!format!("{input:?}").contains("PRIVATE"));
    assert!(!format!("{input:?}").contains("SECRET"));
    for source in [
        "",
        "https://",
        "javascript:alert(1)",
        "https://example.com/a b",
        "https://example.com/\0",
        "https://example.com/a\nhttps://example.com/b",
        "magnet:?xt=urn:btih:",
        "magnet:?xt=urn:btih:invalid",
        "ed2k://|file|a|0|invalid|/",
        "ed2k://|file|a|1|0123456789abcdef0123456789abcdef|",
    ] {
        assert!(
            OfflineLinks::new(vec![source.into()], FileId::new("0").unwrap()).is_err(),
            "{source:?}"
        );
    }
    for urls in [
        vec![],
        vec!["https://example.com".into(); 116],
        vec!["https://example.com".into(); 2],
        vec![
            "https://example.com/a".into(),
            " https://example.com/a ".into(),
        ],
        vec![format!("https://example.com/{}", "x".repeat(4096))],
        (0..100)
            .map(|n| format!("https://example.com/{n}/{}", "x".repeat(2000)))
            .collect(),
    ] {
        assert!(OfflineLinks::new(urls, FileId::new("0").unwrap()).is_err());
    }
}

#[tokio::test]
async fn list_preserves_fractional_progress_large_ids_and_canonical_statuses() {
    let wire = MockServer::start().await;
    let statuses = [-1, 0, 1, 2, 77];
    Mock::given(method("GET")).and(path("/open/offline/get_task_list"))
        .and(query_param("page", "2")).and(header("authorization", "Bearer ACCESS-TOKEN"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":{
            "page":"2", "page_count":25, "count":"731", "tasks": statuses.iter().enumerate().map(|(n,status)| json!({
                "info_hash":if n == 0 {HASH.to_owned()} else {format!("{n:040x}")}, "name":"测试", "status":status,
                "percentDone":if n==0 {json!(14.16)} else {json!("0")}, "size":u64::MAX,
                "file_id":"9007199254740993", "wp_path_id":9007199254740995u64,
                "add_time":0, "last_update":"1796400000", "url":"https://SECRET.example.com", "access_token":"PRIVATE"
            })).collect::<Vec<_>>()
        }}))).expect(1).mount(&wire).await;
    let page = driver(&wire.uri())
        .offline_tasks(&creds(), 2)
        .await
        .unwrap();
    assert_eq!((page.page, page.page_count, page.count), (2, 25, 731));
    assert_eq!(
        page.tasks.iter().map(|t| t.status).collect::<Vec<_>>(),
        vec![
            OfflineTaskStatus::Failed,
            OfflineTaskStatus::Pending,
            OfflineTaskStatus::Downloading,
            OfflineTaskStatus::Completed,
            OfflineTaskStatus::Unknown
        ]
    );
    assert_eq!(page.tasks[0].info_hash.as_str(), HASH);
    assert_eq!(page.tasks[1].info_hash.as_str().len(), 40);
    assert_eq!(page.tasks[0].percent_done, Some(14.16));
    assert_eq!(page.tasks[1].percent_done, Some(0.0));
    assert_eq!(page.tasks[0].size, Some(u64::MAX));
    assert_eq!(
        page.tasks[0].file_id.as_ref().unwrap().as_str(),
        "9007199254740993"
    );
    assert_eq!(
        page.tasks[0].wp_path_id.as_ref().unwrap().as_str(),
        "9007199254740995"
    );
    assert!(!format!("{page:?}").contains("SECRET"));
    assert!(!format!("{page:?}").contains("PRIVATE"));
    assert!(
        !wire.received_requests().await.unwrap()[0]
            .headers
            .contains_key("cookie")
    );
}

#[tokio::test]
async fn add_sends_multipart_and_correlates_partial_results_without_echoing_sources() {
    let wire = MockServer::start().await;
    let urls = vec![
        "https://example.com/a?signature=SECRET".to_owned(),
        "https://example.com/b".to_owned(),
    ];
    Mock::given(method("POST"))
        .and(path("/open/offline/add_task_urls"))
        .and(header("authorization", "Bearer ACCESS-TOKEN"))
        .and(body_string_contains(format!(
            "name=\"urls\"\r\n\r\n{}\r\n",
            urls.join("\n")
        )))
        .and(body_string_contains(
            "name=\"wp_path_id\"\r\n\r\n9007199254740993\r\n",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"state":true,"code":0,"data":[
                {"state":false,"code":1000012,"message":"SECRET","url":urls[1]},
                {"state":true,"code":0,"info_hash":HASH,"url":urls[0]}
            ]}),
        ))
        .expect(1)
        .mount(&wire)
        .await;
    let input = OfflineLinks::new(urls, FileId::new("9007199254740993").unwrap()).unwrap();
    let result = driver(&wire.uri())
        .offline_add(&creds(), &input)
        .await
        .unwrap();
    assert_eq!(
        (result[0].index, result[0].success, result[0].code),
        (0, true, 0)
    );
    assert_eq!(
        (result[1].index, result[1].success, result[1].code),
        (1, false, 1000012)
    );
    assert_eq!(result[0].info_hash.as_ref().unwrap().as_str(), HASH);
    assert!(!format!("{result:?}").contains("SECRET"));
    let request = &wire.received_requests().await.unwrap()[0];
    assert!(
        request.headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("multipart/form-data; boundary=")
    );
    assert!(!request.headers.contains_key("cookie"));
}

#[tokio::test]
async fn deletion_and_clear_can_only_keep_downloaded_files() {
    let wire = MockServer::start().await;
    for (endpoint, field, value) in [
        ("del_task", "del_source_file", "0"),
        ("clear_task", "flag", "0"),
        ("clear_task", "flag", "2"),
    ] {
        Mock::given(method("POST"))
            .and(path(format!("/open/offline/{endpoint}")))
            .and(body_string_contains(format!(
                "name=\"{field}\"\r\n\r\n{value}\r\n"
            )))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"state":true,"code":0,"data":[]})),
            )
            .expect(1)
            .mount(&wire)
            .await;
    }
    let driver = driver(&wire.uri());
    driver
        .offline_delete(&creds(), &OfflineTaskHash::new(HASH).unwrap())
        .await
        .unwrap();
    driver
        .offline_clear(&creds(), OfflineClearScope::Completed)
        .await
        .unwrap();
    driver
        .offline_clear(&creds(), OfflineClearScope::Failed)
        .await
        .unwrap();
    let requests = wire.received_requests().await.unwrap();
    assert!(
        String::from_utf8_lossy(&requests[0].body)
            .contains(&format!("name=\"info_hash\"\r\n\r\n{HASH}\r\n"))
    );
    for request in requests {
        assert_eq!(request.headers["authorization"], "Bearer ACCESS-TOKEN");
        assert!(
            request.headers["content-type"]
                .to_str()
                .unwrap()
                .starts_with("multipart/form-data; boundary=")
        );
        assert!(!request.headers.contains_key("cookie"));
    }
}

#[tokio::test]
async fn malformed_task_pages_and_results_fail_closed_with_safe_errors() {
    let wire = MockServer::start().await;
    let driver = driver(&wire.uri());
    let task = json!({"info_hash":HASH,"status":1});
    let data = json!({"page":1,"page_count":1,"count":1,"tasks":[task]});
    let mut pages = vec![
        json!([]),
        json!({}),
        json!({"page":2,"page_count":1,"count":1,"tasks":[]}),
    ];
    for (field, value) in [
        ("info_hash", json!("invalid")),
        ("percentDone", json!(101)),
        ("percentDone", json!("NaN")),
        ("size", json!("18446744073709551616")),
        ("file_id", json!(-1)),
        ("name", json!("x".repeat(1025))),
    ] {
        let mut bad = data.clone();
        bad["tasks"][0][field] = value;
        pages.push(bad);
    }
    let mut duplicate = data.clone();
    duplicate["tasks"] = json!([task, task]);
    pages.push(duplicate);
    let mut oversized = data;
    oversized["tasks"] = json!(vec![task; 1001]);
    pages.push(oversized);
    for page in pages {
        wire.reset().await;
        Mock::given(path("/open/offline/get_task_list"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"state":true,"code":0,"data":page})),
            )
            .mount(&wire)
            .await;
        assert!(matches!(
            driver.offline_tasks(&creds(), 1).await.unwrap_err(),
            DriverError::Protocol(_)
        ));
    }
    let source = "https://example.com/SECRET";
    let input = OfflineLinks::new(vec![source.into()], FileId::new("0").unwrap()).unwrap();
    for rows in [
        json!([]),
        json!([{"state":true,"url":"https://unknown.example/SECRET"}]),
        json!([{"state":true,"url":source,"info_hash":"bad"}]),
        json!([{"state":true,"url":source},{"state":true,"url":source}]),
        json!([null]),
        json!([{"url":source,"code":0}]),
    ] {
        wire.reset().await;
        Mock::given(path("/open/offline/add_task_urls"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"state":true,"code":0,"data":rows})),
            )
            .mount(&wire)
            .await;
        let error = driver.offline_add(&creds(), &input).await.unwrap_err();
        assert!(matches!(error, DriverError::Protocol(_)));
        assert!(!format!("{error:?}").contains("SECRET"));
    }
    wire.reset().await;
    Mock::given(path("/open/offline/add_task_urls"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"state":false,"code":40140125,"message":"SECRET"})),
        )
        .mount(&wire)
        .await;
    let error = driver.offline_add(&creds(), &input).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AuthExpired);
    assert!(!format!("{error:?}").contains("SECRET"));
    wire.reset().await;
    for page in [0, 1_000_001] {
        assert!(driver.offline_tasks(&creds(), page).await.is_err());
    }
    assert!(wire.received_requests().await.unwrap().is_empty());
}
