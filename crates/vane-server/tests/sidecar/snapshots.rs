use super::*;
use std::time::Instant;
use vane_server::sidecar::{SNAPSHOT_MAX_AGE, SnapshotHealth};

#[tokio::test]
async fn node_presence_confirms_only_the_snapshot_installed_before_its_next_poll() {
    let f = fixture("http://media.fixture:8096", ServerKind::Emby);
    let core = f.core.clone();
    let api = CoreSidecar::new(
        f.core,
        Arc::new(|| Some(SecretString::new("dedicated-sidecar"))),
    );
    let (url, worker) = serve(api.router()).await;
    let mut cfg = bootstrap(&url);
    cfg.sidecar_token = SecretString::new("dedicated-sidecar");
    let sync = SnapshotSync::bootstrap(RemoteLinkResolver::new(cfg).unwrap())
        .await
        .unwrap();
    let first = api.nodes.active().remove(0);
    assert!(first.applied_snapshot_etag.is_none());
    assert!(!sync.poll().await.unwrap());
    assert_eq!(
        api.nodes.active()[0].applied_snapshot_etag.as_ref(),
        Some(&first.snapshot_etag)
    );
    let mut cfg = (*core.cfg()).clone();
    cfg.head_passthrough = !cfg.head_passthrough;
    core.set_config(cfg);
    assert!(sync.poll().await.unwrap());
    let changed = api.nodes.active().remove(0);
    assert_ne!(changed.snapshot_etag, first.snapshot_etag);
    assert_eq!(
        changed.applied_snapshot_etag.as_ref(),
        Some(&first.snapshot_etag)
    );
    assert!(!sync.poll().await.unwrap());
    assert_eq!(
        api.nodes.active()[0].applied_snapshot_etag.as_ref(),
        Some(&changed.snapshot_etag)
    );
    let mut headers = reqwest::header::HeaderMap::new();
    headers.append(
        reqwest::header::IF_NONE_MATCH,
        changed.snapshot_etag.parse().unwrap(),
    );
    headers.append(
        reqwest::header::IF_NONE_MATCH,
        first.snapshot_etag.parse().unwrap(),
    );
    reqwest::Client::new()
        .get(format!("{url}/internal/v1/proxy/snapshot"))
        .bearer_auth("dedicated-sidecar")
        .header("x-vane-node-id", first.node_id.as_str())
        .headers(headers)
        .send()
        .await
        .unwrap();
    assert!(api.nodes.active()[0].applied_snapshot_etag.is_none());
    worker.abort();
}

fn snapshot(revision: u64, head_passthrough: bool) -> Snapshot {
    let f = fixture("http://media.fixture:8096", ServerKind::Emby);
    let mut value = Snapshot::capture(&f.core);
    value.config_revision = revision;
    value.policy.head_passthrough = head_passthrough;
    value
}

async fn install(server: &MockServer, revision: u64, head_passthrough: bool, etag: Option<&str>) {
    server.reset().await;
    let mut response =
        ResponseTemplate::new(200).set_body_json(snapshot(revision, head_passthrough));
    if let Some(etag) = etag {
        response = response.insert_header("etag", etag);
    }
    Mock::given(method("GET"))
        .and(path("/internal/v1/proxy/snapshot"))
        .respond_with(response)
        .mount(server)
        .await;
}

#[tokio::test]
async fn bootstrap_preserves_revision_across_304_and_rejects_the_first_rollback() {
    let server = MockServer::start().await;
    install(&server, 100, false, Some("\"100\"")).await;
    let health = Arc::new(SnapshotHealth::default());
    let sync = SnapshotSync::bootstrap_with_health(
        RemoteLinkResolver::new(bootstrap(&server.uri())).unwrap(),
        health.clone(),
    )
    .await
    .unwrap();
    assert_eq!(sync.proxy().snapshot().config_revision, 100);
    assert!(!sync.proxy().cfg().head_passthrough);
    assert!(health.ready_at(Instant::now()));

    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/internal/v1/proxy/snapshot"))
        .and(header("if-none-match", "\"100\""))
        .respond_with(ResponseTemplate::new(304).insert_header("etag", "\"100\""))
        .expect(1)
        .mount(&server)
        .await;
    assert!(!sync.poll().await.unwrap());
    assert_eq!(sync.proxy().snapshot().config_revision, 100);
    server.verify().await;

    health.mark(Instant::now() - SNAPSHOT_MAX_AGE);
    install(&server, 80, true, Some("\"80\"")).await;
    assert!(sync.poll().await.is_err());
    assert_eq!(sync.proxy().snapshot().config_revision, 100);
    assert!(!sync.proxy().cfg().head_passthrough);
    assert!(!health.ready_at(Instant::now()));

    install(&server, 101, true, Some("\"101\"")).await;
    assert!(sync.poll().await.unwrap());
    assert_eq!(sync.proxy().snapshot().config_revision, 101);
    assert!(sync.proxy().cfg().head_passthrough);
    assert!(health.ready_at(Instant::now()));
}

#[tokio::test]
async fn rejected_snapshot_keeps_the_applied_etag_and_does_not_renew_health() {
    let server = MockServer::start().await;
    install(&server, 90, false, Some("\"90\"")).await;
    let health = Arc::new(SnapshotHealth::default());
    let sync = SnapshotSync::bootstrap_with_health(
        RemoteLinkResolver::new(bootstrap(&server.uri())).unwrap(),
        health.clone(),
    )
    .await
    .unwrap();
    install(&server, 100, false, Some("\"100\"")).await;
    assert!(sync.poll().await.unwrap());
    health.mark(Instant::now() - SNAPSHOT_MAX_AGE);

    install(&server, 80, true, Some("\"80\"")).await;
    assert!(sync.poll().await.is_err());
    assert_eq!(sync.proxy().snapshot().config_revision, 100);
    assert!(!sync.proxy().cfg().head_passthrough);
    assert!(!health.ready_at(Instant::now()));

    // Even a 304 must refer to the representation used in the condition.
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/internal/v1/proxy/snapshot"))
        .and(header("if-none-match", "\"100\""))
        .respond_with(ResponseTemplate::new(304).insert_header("etag", "\"80\""))
        .expect(1)
        .mount(&server)
        .await;
    assert!(sync.poll().await.is_err());
    assert!(!health.ready_at(Instant::now()));
    server.verify().await;

    // When core again confirms the installed snapshot, health can recover.
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/internal/v1/proxy/snapshot"))
        .and(header("if-none-match", "\"100\""))
        .respond_with(ResponseTemplate::new(304).insert_header("etag", "\"100\""))
        .expect(1)
        .mount(&server)
        .await;
    assert!(!sync.poll().await.unwrap());
    assert!(health.ready_at(Instant::now()));
    server.verify().await;

    install(&server, 101, true, Some("\"101\"")).await;
    assert!(sync.poll().await.unwrap());
    assert_eq!(sync.proxy().snapshot().config_revision, 101);
    assert!(sync.proxy().cfg().head_passthrough);
}

#[tokio::test]
async fn unconditional_304_cannot_confirm_a_snapshot_without_an_etag() {
    let server = MockServer::start().await;
    install(&server, 90, false, None).await;
    let health = Arc::new(SnapshotHealth::default());
    let sync = SnapshotSync::bootstrap_with_health(
        RemoteLinkResolver::new(bootstrap(&server.uri())).unwrap(),
        health.clone(),
    )
    .await
    .unwrap();
    health.mark(Instant::now() - SNAPSHOT_MAX_AGE);
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/internal/v1/proxy/snapshot"))
        .respond_with(ResponseTemplate::new(304))
        .mount(&server)
        .await;
    assert!(sync.poll().await.is_err());
    assert!(!health.ready_at(Instant::now()));
    let requests = server.received_requests().await.unwrap();
    let get = requests.iter().find(|r| r.method == "GET").unwrap();
    assert!(!get.headers.contains_key("if-none-match"));
    install(&server, 100, true, None).await;
    assert!(sync.poll().await.unwrap());
    assert_eq!(sync.proxy().snapshot().config_revision, 100);
    assert!(health.ready_at(Instant::now()));
}

#[tokio::test]
async fn concurrent_polls_chain_conditions_from_the_last_installed_snapshot() {
    let server = MockServer::start().await;
    install(&server, 90, false, Some("\"90\"")).await;
    let sync = SnapshotSync::bootstrap(RemoteLinkResolver::new(bootstrap(&server.uri())).unwrap())
        .await
        .unwrap();
    server.reset().await;
    for (before, after) in [(90, 100), (100, 101)] {
        Mock::given(method("GET"))
            .and(path("/internal/v1/proxy/snapshot"))
            .and(header("if-none-match", format!("\"{before}\"")))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("etag", format!("\"{after}\""))
                    .set_body_json(snapshot(after, false)),
            )
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
    }
    let (first, second) = tokio::join!(sync.poll(), sync.poll());
    assert!(first.unwrap());
    assert!(second.unwrap());
    assert_eq!(sync.proxy().snapshot().config_revision, 101);
    server.verify().await;
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/internal/v1/proxy/snapshot"))
        .and(header("if-none-match", "\"101\""))
        .respond_with(ResponseTemplate::new(304))
        .expect(1)
        .mount(&server)
        .await;
    assert!(!sync.poll().await.unwrap());
    server.verify().await;
}
