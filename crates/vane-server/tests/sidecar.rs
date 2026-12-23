#![allow(clippy::unwrap_used, clippy::expect_used)]
use vane_media::ServerKind;
#[path = "sidecar/capacity.rs"]
mod capacity_cases;
mod common;
#[path = "sidecar/snapshots.rs"]
mod snapshot_cases;
use common::*;
use std::{collections::HashSet, sync::Arc, time::Duration};
use vane_core::{
    config::{ConfigLayer, ProxyBootstrapConfig},
    entity::UpstreamUrl,
    enums::{DriverKind, QuotaClass},
    ids::{AccountId, MediaServerId, PlayKey, TaskId},
    path::normalize_local_root,
    secret::SecretString,
    strm::InternalBase,
};
use vane_drivers::{DriverRegistry, StorageDriver};
use vane_library_adapter::{ManualClock, QuotaGovernor};
use vane_proxy::{
    LinkResolver, MediaServerRoute, ProxyConfig, ProxyState, ResolveError, ResolveRequest,
    ServerTable,
};
use vane_server::{
    DirectLinkResolver, OrchestratorConfig, ResolverConfig, TokenOrchestrator,
    sidecar::{CoreSidecar, PendingPlaybacks, RemoteLinkResolver, Snapshot, SnapshotSync},
};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

async fn serve(router: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (url, task)
}

#[tokio::test]
async fn web_logs_capture_real_proxy_rejections_and_validate_sidecar_reports() {
    use tower::ServiceExt;
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::prelude::*;
    use vane_core::node::NodeId;
    use vane_server::logs::{LogStore, Query};
    let f = fixture("http://media.fixture:8096", ServerKind::Emby);
    let edge = LogStore::new(NodeId::new("edge-a").unwrap());
    let subscriber = tracing_subscriber::registry().with(edge.layer());
    let response = f
        .core
        .proxy_router(8097)
        .oneshot(
            axum::http::Request::builder()
                .uri("/Videos/private-item/stream?private=secret")
                .header("Host", "media.fixture")
                .header("Cookie", "private-cookie")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .with_subscriber(subscriber)
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
    let logs = LogStore::new(NodeId::new("core").unwrap());
    let api = CoreSidecar::with_logs(
        f.core,
        Arc::new(|| Some(SecretString::new("private-sidecar"))),
        Arc::new(vane_server::nodes::NodeRegistry::default()),
        logs.clone(),
    );
    let (url, worker) = serve(api.router()).await;
    let client = reqwest::Client::new();
    let endpoint = format!("{url}/internal/v1/proxy/logs");
    let body = serde_json::to_value(edge.report()).unwrap();
    assert!(!body.to_string().contains("private"));
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth("admin")
            .json(&body)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert!(logs.page(&Query::default()).items.is_empty());
    let mut cfg = bootstrap(&url);
    cfg.sidecar_token = SecretString::new("private-sidecar");
    let remote = RemoteLinkResolver::new(cfg).unwrap();
    remote.report_logs(&edge).await.unwrap();
    remote.report_logs(&edge).await.unwrap();
    let page = logs.page(&Query::default());
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].node_id.as_str(), "edge-a");
    assert_eq!(page.items[0].entry.fields["status"], "401");
    for bad in [
        serde_json::json!({"node_id":"edge-a","items":[{"message":"private-cookie"}]}),
        {
            let mut v = body.clone();
            v["items"][0]["fields"]["url"] = "https://cdn.example/?token=private".into();
            v
        },
        {
            let mut v = body.clone();
            v["items"] = serde_json::json!(vec![v["items"][0].clone(); 201]);
            v
        },
    ] {
        let response = client
            .post(&endpoint)
            .bearer_auth("private-sidecar")
            .json(&bad)
            .send()
            .await
            .unwrap();
        assert!(response.status().is_client_error());
        assert!(!response.text().await.unwrap().contains("private"));
    }
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth("private-sidecar")
            .header("Content-Type", "application/json")
            .body(" ".repeat(1024 * 1024 + 1))
            .send()
            .await
            .unwrap()
            .status(),
        413
    );
    assert_eq!(logs.page(&Query::default()).items.len(), 1);
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let reporting = vane_server::sidecar::spawn_log_reporter(remote, edge, stop_rx);
    stop_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(1), reporting)
        .await
        .unwrap()
        .unwrap();
    worker.abort();
}

#[tokio::test]
async fn usage_reports_require_sidecar_auth_replace_counts_and_bound_payloads() {
    let f = fixture("http://media.fixture:8096", ServerKind::Emby);
    let api = CoreSidecar::new(
        f.core,
        Arc::new(|| Some(SecretString::new("dedicated-sidecar"))),
    );
    let (url, worker) = serve(api.router()).await;
    let endpoint = format!("{url}/internal/v1/proxy/usage");
    let client = reqwest::Client::new();
    let mut row = serde_json::json!({"server_id":MediaServerId::generate().to_string(),"task_id":f.task.to_string(),"redirects":"9007199254740993","origins":"1","transcodes":"2"});
    let body = serde_json::json!({"node_id":"edge-a","items":[row.clone()]});
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth("admin-token")
            .json(&body)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert!(api.nodes.usage().is_empty());
    for count in ["9007199254740993", "9007199254740994"] {
        row["redirects"] = count.into();
        assert_eq!(
            client
                .post(&endpoint)
                .bearer_auth("dedicated-sidecar")
                .json(&serde_json::json!({"node_id":"edge-a","items":[row.clone()]}))
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
        assert_eq!(api.nodes.usage()[0].1[0].redirects, count);
    }
    let duplicate = serde_json::json!({"node_id":"edge-a","items":[row.clone(),row.clone()]});
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth("dedicated-sidecar")
            .json(&duplicate)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    row["redirects"] = "secret-token-value".into();
    let invalid = serde_json::json!({"node_id":"edge-a","items":[row]});
    let response = client
        .post(&endpoint)
        .bearer_auth("dedicated-sidecar")
        .json(&invalid)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    assert!(
        !response
            .text()
            .await
            .unwrap()
            .contains("secret-token-value")
    );
    let items:Vec<_>=(0..1024).map(|_|serde_json::json!({"server_id":MediaServerId::generate().to_string(),"task_id":null,"redirects":"9007199254740993","origins":"9007199254740993","transcodes":"9007199254740993"})).collect();
    let mut large = serde_json::json!({"node_id":"edge-b","items":items});
    assert!(serde_json::to_vec(&large).unwrap().len() > 128 * 1024);
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth("dedicated-sidecar")
            .json(&large)
            .send()
            .await
            .unwrap()
            .status(),
        204,
        "route limit accepts a complete bounded snapshot"
    );
    let extra = large["items"][0].clone();
    large["items"].as_array_mut().unwrap().push(extra);
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth("dedicated-sidecar")
            .json(&large)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let invalid =
        serde_json::json!({"node_id":"edge-a","items":[],"secret-token-value":"do-not-echo"});
    let response = client
        .post(&endpoint)
        .bearer_auth("dedicated-sidecar")
        .json(&invalid)
        .send()
        .await
        .unwrap();
    assert!(
        !response
            .text()
            .await
            .unwrap()
            .contains("secret-token-value")
    );
    worker.abort();
}
fn bootstrap(url: &str) -> ProxyBootstrapConfig {
    ProxyBootstrapConfig::resolve(ConfigLayer {
        core_url: Some(url.into()),
        sidecar_token: Some(SecretString::new("dedicated-sidecar")),
        ..Default::default()
    })
    .unwrap()
}

#[tokio::test]
async fn resolve_version_mismatch_never_retries_with_legacy_scope() {
    let core = MockServer::start().await;
    let server = MediaServerId::generate();
    Mock::given(method("POST"))
        .and(path("/internal/v1/proxy/resolve"))
        .and(wiremock::matchers::body_partial_json(serde_json::json!({
            "version": 2, "media_server_id": server.as_uuid()})))
        .respond_with(ResponseTemplate::new(422))
        .expect(1)
        .mount(&core)
        .await;
    let remote = RemoteLinkResolver::new(bootstrap(&core.uri())).unwrap();
    let tasks = HashSet::from([TaskId::generate()]);
    let key = PlayKey::new("fixture_key").unwrap();
    let result = remote
        .resolve(ResolveRequest {
            user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
            driver: DriverKind::Open115,
            play_key: &key,
            media_server_id: Some(server),
            allowed_tasks: Some(&tasks),
            user_agent: "UA",
            client_ip: None,
            class: QuotaClass::Playback,
        })
        .await;
    assert!(matches!(result, Err(ResolveError::Upstream(_))));
}
struct Fixture {
    core: Arc<ProxyState>,
    driver: Arc<MockDriver>,
    task: TaskId,
    key: PlayKey,
    classes: Arc<std::sync::Mutex<Vec<QuotaClass>>>,
}
struct ObservedResolver {
    inner: Arc<DirectLinkResolver>,
    classes: Arc<std::sync::Mutex<Vec<QuotaClass>>>,
}
#[async_trait::async_trait]
impl LinkResolver for ObservedResolver {
    async fn resolve(
        &self,
        req: ResolveRequest<'_>,
    ) -> Result<vane_proxy::ResolvedLink, ResolveError> {
        self.classes.lock().unwrap().push(req.class);
        self.inner.resolve(req).await
    }
}
fn fixture(upstream: &str, kind: ServerKind) -> Fixture {
    let account = AccountId::generate();
    let task = TaskId::generate();
    let key = PlayKey::new("sidecar_play_key").unwrap();
    let driver = MockDriver::shared();
    *driver.default_download.lock().unwrap() = Some(Download::Ok {
        url: "https://cdn.example/movie.mkv",
        expires_in_secs: Some(3600),
    });
    let store = MemoryStore::arc(creds("private-access-token", "private-refresh-token", 3600));
    let dir = MockDirectory::arc(vec![MockDirectory::active(account)]);
    let lookup = MockLookup::arc();
    lookup.add(key.as_str(), account, task);
    let mut drivers = DriverRegistry::empty();
    drivers.register(driver.clone() as Arc<dyn StorageDriver>);
    let tokens = Arc::new(TokenOrchestrator::new(
        store,
        drivers.clone(),
        dir.clone(),
        None,
        Arc::new(QuotaGovernor::new(ManualClock::shared())),
        OrchestratorConfig::default(),
    ));
    let resolver = Arc::new(
        DirectLinkResolver::new(lookup, dir, tokens, drivers, ResolverConfig::default()).unwrap(),
    );
    let route = MediaServerRoute {
        id: MediaServerId::generate(),
        kind,
        upstream: UpstreamUrl::new(upstream).unwrap(),
        route_host: Some("media.fixture".into()),
        listen_port: None,
        resolver_host: Some("resolver.fixture".into()),
        resolver_allow_cidrs: Arc::from([]),
        allowed_tasks: Arc::new(HashSet::from([task])),
        task_roots: vec![(task, normalize_local_root("/media").unwrap())].into(),
        path_prefix_map: Arc::from([]),
    };
    let classes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let resolver = Arc::new(ObservedResolver {
        inner: resolver,
        classes: classes.clone(),
    });
    let core = Arc::new(
        ProxyState::new(
            ProxyConfig {
                internal_bases: vec![InternalBase::new("http://core.fixture:19798").unwrap()],
                ..Default::default()
            },
            ServerTable::new(vec![route]),
            resolver,
        )
        .unwrap(),
    );
    Fixture {
        core,
        driver,
        task,
        key,
        classes,
    }
}

#[tokio::test]
async fn dedicated_auth_etag_validated_refresh_and_sanitized_errors() {
    let f = fixture("http://media.fixture:8096", ServerKind::Emby);
    let token = Arc::new(std::sync::Mutex::new(None));
    let api = CoreSidecar::new(f.core.clone(), {
        let token = token.clone();
        Arc::new(move || token.lock().unwrap().clone())
    });
    let (url, task) = serve(api.router()).await;
    let client = reqwest::Client::new();
    for (endpoint, post) in [
        ("snapshot", false),
        ("resolve", true),
        ("playback-active", true),
    ] {
        let endpoint = format!("{url}/internal/v1/proxy/{endpoint}");
        let r = if post {
            client.post(&endpoint).json(&serde_json::json!({}))
        } else {
            client.get(&endpoint)
        };
        assert_eq!(
            r.bearer_auth("admin-token").send().await.unwrap().status(),
            404
        );
    }
    *token.lock().unwrap() = Some(SecretString::new("dedicated-sidecar"));
    for token in ["wrong-token", "admin-token"] {
        assert_eq!(
            client
                .get(format!("{url}/internal/v1/proxy/snapshot"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    let response = client
        .get(format!("{url}/internal/v1/proxy/snapshot"))
        .bearer_auth("dedicated-sidecar")
        .send()
        .await
        .unwrap();
    let etag = response.headers()["etag"].to_str().unwrap().to_owned();
    let json: serde_json::Value = response.json().await.unwrap();
    let body = json.to_string();
    for secret in [
        "api_key",
        "credentials",
        "database_url",
        "private-access-token",
        "private-refresh-token",
        "dedicated-sidecar",
        "admin_token",
    ] {
        assert!(!body.contains(secret), "snapshot leaked {secret}");
    }
    assert!(
        serde_json::from_value::<Snapshot>(json.clone())
            .unwrap()
            .checked()
            .is_ok()
    );
    assert_eq!(
        client
            .get(format!("{url}/internal/v1/proxy/snapshot"))
            .bearer_auth("dedicated-sidecar")
            .header("if-none-match", &etag)
            .send()
            .await
            .unwrap()
            .status(),
        304
    );
    let remote = RemoteLinkResolver::new(bootstrap(&url)).unwrap();
    let sync = SnapshotSync::bootstrap(remote.clone()).await.unwrap();
    assert!(!sync.poll().await.unwrap());
    let mut route = (*f.core.servers().servers()[0]).clone();
    route.resolver_host = Some("new.resolver".into());
    f.core.set_servers(ServerTable::new(vec![route]));
    assert!(sync.poll().await.unwrap());
    assert_eq!(
        sync.proxy().servers().servers()[0].resolver_host.as_deref(),
        Some("new.resolver")
    );
    let mut invalid = json;
    invalid["servers"][0]["upstream"] = serde_json::json!("http://user:secret@host");
    assert!(
        serde_json::from_value::<Snapshot>(invalid)
            .unwrap()
            .checked()
            .is_err()
    );
    task.abort();
    let req = ResolveRequest {
        user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
        driver: DriverKind::Open115,
        play_key: &f.key,
        media_server_id: None,
        allowed_tasks: None,
        user_agent: "UA",
        client_ip: None,
        class: QuotaClass::Background,
    };
    let error = remote.resolve(req).await.unwrap_err();
    assert!(matches!(error, ResolveError::Upstream(_)));
    assert!(!error.to_string().contains(&url));
}

#[tokio::test]
async fn both_dialects_direct_play_scope_transcode_and_cross_node_activity() {
    for kind in [ServerKind::Emby, ServerKind::Jellyfin] {
        let media = MockServer::start().await;
        crate::common::allow_playback(&media).await;
        let f = fixture(&media.uri(), kind);
        let prefix = if kind == ServerKind::Emby {
            "/emby"
        } else {
            ""
        };
        let item = serde_json::json!({"Id":"42","Path":"/media/Movie.strm","MediaSources":[{"Id":"ms","Path":"http://core.fixture:19798/p/115/42/sidecar_play_key.mkv"}]});
        let (oracle, visible, hidden) = if kind == ServerKind::Emby {
            (
                "/emby/Items",
                serde_json::json!({"TotalRecordCount":1,"Items":[item]}),
                serde_json::json!({"TotalRecordCount":0,"Items":[]}),
            )
        } else {
            ("/Items/42", item, serde_json::json!({}))
        };
        let (allowed_name, allowed_val) = vane_media::http::auth_header(kind, "allowed").unwrap();
        let (forbidden_name, forbidden_val) =
            vane_media::http::auth_header(kind, "forbidden").unwrap();
        Mock::given(method("GET"))
            .and(path(oracle))
            .and(header(allowed_name, allowed_val.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(&visible))
            .mount(&media)
            .await;
        Mock::given(method("GET"))
            .and(path(oracle))
            .and(header(forbidden_name, forbidden_val.as_str()))
            .respond_with(
                ResponseTemplate::new(if kind == ServerKind::Emby { 200 } else { 404 })
                    .set_body_json(&hidden),
            )
            .mount(&media)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{prefix}/Videos/42/stream")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"transcoded".to_vec()))
            .mount(&media)
            .await;
        let api = CoreSidecar::new(
            f.core.clone(),
            Arc::new(|| Some(SecretString::new("dedicated-sidecar"))),
        );
        let (core_url, core_task) = serve(api.router()).await;
        let remote = RemoteLinkResolver::new(bootstrap(&core_url)).unwrap();
        let sync = SnapshotSync::bootstrap(remote.clone()).await.unwrap();
        let edge = sync.proxy();
        let pending = Arc::new(PendingPlaybacks::default());
        edge.playback().set_observer(pending.clone());
        let (edge_url, edge_task) = serve(edge.proxy_router(8097)).await;
        let (p_url, p_task) = serve(f.core.p_router(vane_proxy::PRouteScope::Configured)).await;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let stream = format!("{edge_url}{prefix}/Videos/42/stream?Static=true&MediaSourceId=ms");
        let denied = client
            .get(&stream)
            .header("host", "media.fixture")
            .header("x-emby-token", "forbidden")
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), 404);
        assert!(f.driver.download_calls().is_empty());
        let allowed = client
            .get(&stream)
            .header("host", "media.fixture")
            .header("x-emby-token", "allowed")
            .header("user-agent", "player UA")
            .send()
            .await
            .unwrap();
        assert_eq!(allowed.status(), 302);
        assert_eq!(
            allowed.headers()["location"],
            "https://cdn.example/movie.mkv"
        );
        assert_eq!(
            f.driver.download_calls(),
            vec!["sidecar_play_key|player UA"]
        );
        assert!(edge.playback().is_active(&f.key));
        assert!(!f.core.playback().is_active(&f.key));
        pending.report(&remote).await.unwrap();
        assert!(f.core.playback().is_active(&f.key));
        let p = client
            .get(format!("{p_url}/p/115/42/{}.mkv", f.key))
            .header("user-agent", "Lavf/60")
            .send()
            .await
            .unwrap();
        assert_eq!(p.status(), 302);
        assert_eq!(
            *f.classes.lock().unwrap(),
            vec![QuotaClass::Playback, QuotaClass::Playback]
        );
        let transcode = client
            .get(format!("{edge_url}{prefix}/Videos/42/stream?Static=false"))
            .header("host", "media.fixture")
            .header("x-emby-token", "allowed")
            .send()
            .await
            .unwrap();
        assert_eq!(transcode.status(), 200);
        assert_eq!(transcode.text().await.unwrap(), "transcoded");
        let empty = HashSet::from([TaskId::generate()]);
        assert_eq!(
            remote
                .resolve(ResolveRequest {
                    user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
                    driver: DriverKind::Open115,
                    play_key: &f.key,
                    media_server_id: Some(f.core.servers().servers()[0].id),
                    allowed_tasks: Some(&empty),
                    user_agent: "UA",
                    client_ip: None,
                    class: QuotaClass::Playback
                })
                .await
                .unwrap_err(),
            ResolveError::NotFound
        );
        assert!(f.task != *empty.iter().next().unwrap());
        core_task.abort();
        let response = client
            .get(&stream)
            .header("host", "media.fixture")
            .header("x-emby-token", "allowed")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 502);
        edge_task.abort();
        p_task.abort();
    }
}

#[tokio::test]
async fn snapshot_sidecar_keeps_websocket_frames_bidirectional() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!("http://{}", listener.local_addr().unwrap());
    let upstream_task = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut bytes = Vec::new();
                while !bytes.ends_with(b"\r\n\r\n") {
                    bytes.push(stream.read_u8().await.unwrap());
                }
                stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: abc\r\n\r\n").await.unwrap();
                let mut frame = [0u8; 8];
                stream.read_exact(&mut frame).await.unwrap();
                assert_eq!(frame, [0x81, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2]);
                stream.write_all(&[0x81, 2, b'o', b'k']).await.unwrap();
            });
        }
    });
    let f = fixture(&upstream, ServerKind::Jellyfin);
    let (url, core_task) = serve(
        CoreSidecar::new(
            f.core,
            Arc::new(|| Some(SecretString::new("dedicated-sidecar"))),
        )
        .router(),
    )
    .await;
    let sync = SnapshotSync::bootstrap(RemoteLinkResolver::new(bootstrap(&url)).unwrap())
        .await
        .unwrap();
    let (url, edge_task) = serve(sync.proxy().proxy_router(8097)).await;
    for path in ["/socket", "/embywebsocket"] {
        let mut stream = tokio::net::TcpStream::connect(url.trim_start_matches("http://"))
            .await
            .unwrap();
        stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: media.fixture\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        assert!(head.starts_with(b"HTTP/1.1 101"));
        stream
            .write_all(&[0x81, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2])
            .await
            .unwrap();
        let mut frame = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(3), stream.read_exact(&mut frame))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame, [0x81, 2, b'o', b'k']);
    }
    core_task.abort();
    edge_task.abort();
    upstream_task.abort();
}

struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[tokio::test]
async fn proxy_subprocess_needs_no_database_and_reports_activity_to_core() {
    let media = MockServer::start().await;
    crate::common::allow_playback(&media).await;
    let f = fixture(&media.uri(), ServerKind::Emby);
    Mock::given(method("GET")).and(path("/emby/Items")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"TotalRecordCount":1,"Items":[{"Id":"42","Path":"/media/Movie.strm","MediaSources":[{"Id":"ms","Path":"http://core.fixture:19798/p/115/42/sidecar_play_key.mkv"}]}]}))).mount(&media).await;
    let (core_url, core_task) = serve(
        CoreSidecar::new(
            f.core.clone(),
            Arc::new(|| Some(SecretString::new("dedicated-sidecar"))),
        )
        .router(),
    )
    .await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let config_dir = tempfile::tempdir().unwrap();
    let config_path = config_dir.path().join("empty.toml");
    std::fs::write(&config_path, "").unwrap();
    let child = std::process::Command::new(env!("CARGO_BIN_EXE_vane"))
        .args([
            "proxy",
            "--config",
            config_path.to_str().unwrap(),
            "--core-url",
            &core_url,
            "--sidecar-token",
            "dedicated-sidecar",
            "--proxy-listen",
            &addr.to_string(),
            "--sidecar-poll-secs",
            "1",
            "--metrics-listen",
            "127.0.0.1:0",
        ])
        .env_clear()
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut child = ChildGuard(child);
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "stateless proxy exited before readiness"
            );
            if let Ok(r) = client
                .get(format!("http://{addr}/emby/Videos/42/stream?Static=true"))
                .header("host", "media.fixture")
                .header("x-emby-token", "allowed")
                .send()
                .await
            {
                assert_eq!(r.status(), 302);
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !f.core.playback().is_active(&f.key) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let mut previous = None;
    for _ in 0..2 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut route = (*f.core.servers().servers()[0]).clone();
        route.listen_port = Some(port);
        f.core.set_servers(ServerTable::new(vec![route]));
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(response) = client
                    .get(format!(
                        "http://127.0.0.1:{port}/emby/Videos/42/stream?Static=true"
                    ))
                    .header("host", "media.fixture")
                    .header("x-emby-token", "allowed")
                    .send()
                    .await
                {
                    assert_eq!(response.status(), 302);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        if let Some(old) = previous {
            assert!(
                tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, old))
                    .await
                    .is_err()
            );
        }
        previous = Some(port);
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "listen_port changes keep the process alive"
        );
    }
    let mut route = (*f.core.servers().servers()[0]).clone();
    route.listen_port = None;
    f.core.set_servers(ServerTable::new(vec![route]));
    tokio::time::timeout(Duration::from_secs(5), async {
        while tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, previous.unwrap()))
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let (p_url, p_task) = serve(f.core.p_router(vane_proxy::PRouteScope::Configured)).await;
    assert_eq!(
        client
            .get(format!("{p_url}/p/115/42/{}.mkv", f.key))
            .header("user-agent", "Lavf/60")
            .send()
            .await
            .unwrap()
            .status(),
        302
    );
    assert!(
        f.classes
            .lock()
            .unwrap()
            .iter()
            .all(|c| *c == QuotaClass::Playback)
    );
    assert!(
        std::process::Command::new("/bin/kill")
            .args(["-HUP", &child.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(child.0.try_wait().unwrap().is_none());
    assert!(
        std::process::Command::new("/bin/kill")
            .args(["-TERM", &child.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    tokio::time::timeout(Duration::from_secs(7), async {
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    core_task.abort();
    p_task.abort();
}

#[tokio::test]
async fn two_proxies_share_one_core_singleflight_and_upstream_changes_drop_cached_authority() {
    let media = MockServer::start().await;
    crate::common::allow_playback(&media).await;
    let f = fixture(&media.uri(), ServerKind::Emby);
    f.driver.queue_download(Download::Delay(
        Duration::from_millis(50),
        Box::new(Download::Ok {
            url: "https://cdn.example/one.mkv",
            expires_in_secs: Some(3600),
        }),
    ));
    let (url, core_task) = serve(
        CoreSidecar::new(
            f.core.clone(),
            Arc::new(|| Some(SecretString::new("dedicated-sidecar"))),
        )
        .router(),
    )
    .await;
    let a = RemoteLinkResolver::new(bootstrap(&url)).unwrap();
    let b = RemoteLinkResolver::new(bootstrap(&url)).unwrap();
    let tasks = HashSet::from([f.task]);
    let request = || ResolveRequest {
        user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
        driver: DriverKind::Open115,
        play_key: &f.key,
        media_server_id: Some(f.core.servers().servers()[0].id),
        allowed_tasks: Some(&tasks),
        user_agent: "same UA",
        client_ip: None,
        class: QuotaClass::Playback,
    };
    let (one, two) = tokio::join!(a.resolve(request()), b.resolve(request()));
    assert_eq!(one.unwrap(), two.unwrap());
    assert_eq!(f.driver.download_calls().len(), 1);
    Mock::given(method("GET")).and(path("/emby/Items")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"TotalRecordCount":1,"Items":[{"Id":"42","Path":"/media/Movie.strm","MediaSources":[{"Id":"ms","Path":"http://core.fixture:19798/p/115/42/sidecar_play_key.mkv"}]}]}))).mount(&media).await;
    let sync = SnapshotSync::bootstrap(a).await.unwrap();
    let (edge_url, edge_task) = serve(sync.proxy().proxy_router(8097)).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let stream = format!("{edge_url}/emby/Videos/42/stream?Static=true");
    let play = || {
        client
            .get(&stream)
            .header("host", "media.fixture")
            .header("x-emby-token", "allowed")
            .header("user-agent", "same UA")
    };
    assert_eq!(play().send().await.unwrap().status(), 302);
    let denied = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&denied)
        .await;
    let mut route = (*f.core.servers().servers()[0]).clone();
    route.upstream = UpstreamUrl::new(&denied.uri()).unwrap();
    f.core.set_servers(ServerTable::new(vec![route]));
    assert!(sync.poll().await.unwrap());
    assert_eq!(play().send().await.unwrap().status(), 403);
    assert_eq!(f.driver.download_calls().len(), 1);
    core_task.abort();
    edge_task.abort();
}

#[tokio::test]
async fn heartbeat_presence_and_proxy_operations_use_independent_authentication() {
    use vane_server::{
        nodes::NodeRegistry,
        sidecar::{ProxyOperations, SNAPSHOT_MAX_AGE, SnapshotHealth},
    };
    let f = fixture("http://media.fixture", ServerKind::Emby);
    let nodes = Arc::new(NodeRegistry::default());
    let api = CoreSidecar::with_nodes(
        f.core,
        Arc::new(|| Some(SecretString::new("dedicated-sidecar"))),
        nodes.clone(),
    );
    let (url, core_task) = serve(api.router()).await;
    let mut cfg = bootstrap(&url);
    cfg.node_id = vane_core::node::NodeId::new("edge-1").unwrap();
    cfg.metrics_token = Some(SecretString::new("metrics-only"));
    let remote = RemoteLinkResolver::new(cfg.clone()).unwrap();
    let health = Arc::new(SnapshotHealth::default());
    let operations = ProxyOperations::new(remote.clone(), health.clone());
    let (ops_url, ops_task) = serve(operations.router()).await;
    let client = reqwest::Client::new();
    assert_eq!(
        client
            .get(format!("{ops_url}/healthz"))
            .send()
            .await
            .unwrap()
            .status(),
        503
    );
    for token in ["dedicated-sidecar", "admin-token", "wrong"] {
        assert_eq!(
            client
                .get(format!("{ops_url}/metrics"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    let sync = SnapshotSync::bootstrap_with_health(remote.clone(), health.clone())
        .await
        .unwrap();
    assert_eq!(
        client
            .get(format!("{ops_url}/healthz"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let active = nodes.active();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].node_id.as_str(), "edge-1");
    assert!(active[0].snapshot_etag.starts_with('"'));
    let seen = active[0].last_seen_at;
    let proxy = sync.proxy();
    operations.attach_proxy(proxy.clone());
    proxy.usage().record(
        proxy.servers().servers()[0].id,
        Some(f.task),
        vane_proxy::usage::Action::Redirect,
    );
    assert!(!sync.poll().await.unwrap());
    assert!(nodes.active()[0].last_seen_at >= seen);
    assert_eq!(nodes.usage()[0].1[0].redirects, "1");
    assert!(!sync.poll().await.unwrap());
    assert_eq!(
        nodes.usage()[0].1[0].redirects,
        "1",
        "polls replace cumulative snapshots"
    );
    let metrics = client
        .get(format!("{ops_url}/metrics"))
        .bearer_auth("metrics-only")
        .send()
        .await
        .unwrap();
    assert!(
        metrics.headers()["content-type"]
            .to_str()
            .unwrap()
            .contains("version=0.0.4")
    );
    let text = metrics.text().await.unwrap();
    assert!(text.contains("vane_node_info{node_id=\"edge-1\",role=\"proxy\"} 1"));
    assert!(text.contains("vane_proxy_snapshot_age_seconds"));
    assert!(text.contains("vane_proxy_snapshot_sync_total{outcome=\"not_modified\"}"));
    assert!(text.contains("vane_instance_playback_requests_total{"));
    for secret in [
        "metrics-only",
        "dedicated-sidecar",
        "database_url",
        "play_key=",
        "client_ip=",
        "file_id=",
    ] {
        assert!(!text.contains(secret));
    }
    assert_eq!(
        client
            .get(format!("{url}/internal/v1/proxy/snapshot"))
            .header("x-vane-node-id", "stranger")
            .bearer_auth("wrong")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(nodes.active().len(), 1);
    assert_eq!(
        client
            .get(format!("{url}/internal/v1/proxy/snapshot"))
            .header("x-vane-node-id", "bad/node")
            .bearer_auth("dedicated-sidecar")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(nodes.active().len(), 1);
    let now = std::time::Instant::now();
    health.mark(now - SNAPSHOT_MAX_AGE);
    assert_eq!(
        client
            .get(format!("{ops_url}/healthz"))
            .send()
            .await
            .unwrap()
            .status(),
        503
    );
    cfg.metrics_unauthenticated = true;
    remote.reload(cfg);
    assert_eq!(
        client
            .get(format!("{ops_url}/metrics"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    core_task.abort();
    ops_task.abort();
}
