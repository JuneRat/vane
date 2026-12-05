use super::*;
use vane_server::sidecar::{SNAPSHOT_BODY_LIMIT, SNAPSHOT_MAX_AGE, SnapshotHealth};

#[tokio::test]
async fn forty_instances_share_a_thousand_roots_over_real_snapshot_http() {
    let f = fixture("http://media.fixture:8096", ServerKind::Emby);
    let mut snapshot = Snapshot::capture(&f.core);
    let base = snapshot.servers[0].clone();
    snapshot.task_roots = (0..1000)
        .map(|i| {
            (
                uuid::Uuid::now_v7(),
                format!("/media/{i}/quoted-\"-\\-长路径-{}", "x".repeat(100)),
            )
        })
        .collect();
    snapshot.servers = (0..40)
        .map(|i| {
            let mut route = base.clone();
            route.id = uuid::Uuid::now_v7();
            route.route_host = Some(format!("media-{i}.fixture"));
            route.resolver_host = None;
            route.allowed_tasks = vec![snapshot.task_roots[i].0];
            route
        })
        .collect();
    let expected = snapshot.task_roots.clone();
    let (_, table) = snapshot.checked().unwrap();
    f.core.set_servers(table);
    let captured = Snapshot::capture(&f.core);
    let bytes = captured.encoded().unwrap();
    assert!(bytes.len() < 300_000, "{}", bytes.len());
    assert_eq!(captured.task_roots.len(), 1000);
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        json["servers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("task_roots").is_none())
    );
    let api = CoreSidecar::new(
        f.core,
        Arc::new(|| Some(SecretString::new("dedicated-sidecar"))),
    );
    let (url, worker) = serve(api.router()).await;
    let edge = SnapshotSync::bootstrap(RemoteLinkResolver::new(bootstrap(&url)).unwrap())
        .await
        .unwrap();
    let routes = edge.proxy().servers();
    assert_eq!(routes.servers().len(), 40);
    for route in routes.servers() {
        assert_eq!(route.allowed_tasks.len(), 1);
        assert_eq!(route.task_roots.len(), 1000);
        assert!(Arc::ptr_eq(
            &route.task_roots,
            &routes.servers()[0].task_roots
        ));
    }
    for (id, path) in expected {
        assert!(
            routes.servers()[0]
                .task_roots
                .iter()
                .any(|(actual, root)| actual.as_uuid() == id && root.as_str() == path)
        );
    }
    worker.abort();
    let _ = worker.await;
}

#[tokio::test]
async fn snapshot_size_boundary_is_shared_and_oversize_never_confirms_presence_or_health() {
    let f = fixture("http://media.fixture:8096", ServerKind::Emby);
    let mut exact = Snapshot::capture(&f.core);
    let size = exact.encoded().unwrap().len();
    exact.task_roots[0]
        .1
        .push_str(&"x".repeat(SNAPSHOT_BODY_LIMIT - size));
    assert_eq!(exact.encoded().unwrap().len(), SNAPSHOT_BODY_LIMIT);
    let (_, table) = exact.clone().checked().unwrap();
    f.core.set_servers(table);
    let api = CoreSidecar::new(
        f.core.clone(),
        Arc::new(|| Some(SecretString::new("dedicated-sidecar"))),
    );
    let (url, worker) = serve(api.router()).await;
    let client = reqwest::Client::new();
    let endpoint = format!("{url}/internal/v1/proxy/snapshot");
    let response = client
        .get(&endpoint)
        .bearer_auth("dedicated-sidecar")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().len(), SNAPSHOT_BODY_LIMIT);
    let health = Arc::new(SnapshotHealth::default());
    let edge = SnapshotSync::bootstrap_with_health(
        RemoteLinkResolver::new(bootstrap(&url)).unwrap(),
        health.clone(),
    )
    .await
    .unwrap();
    health.mark(std::time::Instant::now() - SNAPSHOT_MAX_AGE);
    let mut route = (*f.core.servers().servers()[0]).clone();
    route.task_roots = vec![(
        f.task,
        normalize_local_root(&(exact.task_roots[0].1.clone() + "x")).unwrap(),
    )]
    .into();
    f.core.set_servers(ServerTable::new(vec![route]));
    exact.task_roots[0].1.push('x');
    assert!(exact.encoded().is_err());
    assert!(exact.clone().checked().is_err());
    let response = client
        .get(&endpoint)
        .bearer_auth("dedicated-sidecar")
        .header("x-vane-node-id", "oversize-node")
        .header("if-none-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 503);
    assert!(response.headers().get("etag").is_none());
    assert!(
        !api.nodes
            .active()
            .iter()
            .any(|n| n.node_id.as_str() == "oversize-node")
    );
    assert!(edge.poll().await.is_err());
    assert!(!health.ready_at(std::time::Instant::now()));
    // An older or faulty producer sending an oversized 200 is rejected too.
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/internal/v1/proxy/snapshot"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&exact))
        .mount(&mock)
        .await;
    assert!(
        SnapshotSync::bootstrap(RemoteLinkResolver::new(bootstrap(&mock.uri())).unwrap())
            .await
            .is_err()
    );
    worker.abort();
    let _ = worker.await;
}

#[tokio::test]
async fn conflicting_roots_missing_roots_and_legacy_wire_are_rejected() {
    let f = fixture("http://media.fixture:8096", ServerKind::Emby);
    let snapshot = Snapshot::capture(&f.core);
    let mut duplicate = snapshot.clone();
    duplicate.task_roots.push(duplicate.task_roots[0].clone());
    assert!(duplicate.checked().is_err());
    let mut missing = snapshot.clone();
    missing.task_roots.clear();
    assert!(missing.checked().is_err());
    let mut old = snapshot.clone();
    old.version = 1;
    assert!(old.checked().is_err());
    let mut legacy = serde_json::to_value(&snapshot).unwrap();
    let roots = legacy
        .as_object_mut()
        .unwrap()
        .remove("task_roots")
        .unwrap();
    legacy["servers"][0]["task_roots"] = roots;
    legacy["version"] = 1.into();
    assert!(serde_json::from_value::<Snapshot>(legacy).is_err());
    let one = (*f.core.servers().servers()[0]).clone();
    let mut two = one.clone();
    two.id = MediaServerId::generate();
    two.route_host = Some("second.fixture".into());
    two.resolver_host = None;
    two.task_roots = vec![(f.task, normalize_local_root("/different").unwrap())].into();
    f.core.set_servers(ServerTable::new(vec![one, two]));
    let bad = Snapshot::capture(&f.core);
    assert_eq!(bad.task_roots.len(), 2);
    assert!(bad.checked().is_err());
}
