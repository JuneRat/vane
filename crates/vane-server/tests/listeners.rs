#![allow(clippy::unwrap_used, clippy::expect_used)]
use async_trait::async_trait;
use std::{collections::HashSet, sync::Arc};
use vane_core::{entity::UpstreamUrl, ids::MediaServerId};
use vane_media::ServerKind;
use vane_proxy::{
    LinkResolver, MediaServerRoute, ProxyConfig, ProxyState, ResolveError, ResolveRequest,
    ResolvedLink, ServerTable,
};
use vane_server::listeners::ListenerManager;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};
struct Resolver;
#[async_trait]
impl LinkResolver for Resolver {
    async fn resolve(&self, _: ResolveRequest<'_>) -> Result<ResolvedLink, ResolveError> {
        Err(ResolveError::NotFound)
    }
}
async fn port() -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().port()
}
fn table(up: &str, port: u16) -> ServerTable {
    ServerTable::new(vec![MediaServerRoute {
        id: MediaServerId::generate(),
        kind: ServerKind::Emby,
        upstream: UpstreamUrl::new(up).unwrap(),
        route_host: None,
        listen_port: Some(port),
        resolver_host: None,
        resolver_allow_cidrs: vec![].into(),
        allowed_tasks: Arc::new(HashSet::new()),
        task_roots: vec![].into(),
        path_prefix_map: vec![].into(),
    }])
}
#[tokio::test]
async fn dedicated_ports_start_move_stop_and_retry_occupied_ports_without_restart() {
    let up = MockServer::start().await;
    Mock::given(path("/ping"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ready"))
        .mount(&up)
        .await;
    let a = port().await;
    let b = port().await;
    let state = Arc::new(
        ProxyState::new(
            ProxyConfig::default(),
            ServerTable::new(vec![]),
            Arc::new(Resolver),
        )
        .unwrap(),
    );
    let mut manager =
        ListenerManager::new(state.clone(), "127.0.0.1".parse().unwrap(), 8097, [19799]);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .unwrap();
    state.set_servers(table(&up.uri(), a));
    manager.reconcile().await;
    assert_eq!(manager.bound_ports(), vec![a]);
    assert_eq!(
        client
            .get(format!("http://127.0.0.1:{a}/ping"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "ready"
    );
    let occupied = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, b))
        .await
        .unwrap();
    state.set_servers(table(&up.uri(), b));
    manager.reconcile().await;
    assert!(manager.bound_ports().is_empty());
    assert!(
        client
            .get(format!("http://127.0.0.1:{a}/ping"))
            .send()
            .await
            .is_err()
    );
    drop(occupied);
    manager.reconcile().await;
    assert_eq!(manager.bound_ports(), vec![b]);
    assert_eq!(
        client
            .get(format!("http://127.0.0.1:{b}/ping"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    state.set_servers(ServerTable::new(vec![]));
    manager.reconcile().await;
    assert!(manager.bound_ports().is_empty());
    assert!(
        client
            .get(format!("http://127.0.0.1:{b}/ping"))
            .send()
            .await
            .is_err()
    );
    state.set_servers(table(&up.uri(), 19799));
    manager.reconcile().await;
    assert!(
        manager.bound_ports().is_empty(),
        "reserved control ports are never repurposed"
    );
}

async fn wait_port(port: u16, open: bool) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
                .await
                .is_ok()
                == open
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn watched_routes_rebind_automatically_and_shutdown_releases_the_port() {
    let state = Arc::new(
        ProxyState::new(
            ProxyConfig::default(),
            ServerTable::new(vec![]),
            Arc::new(Resolver),
        )
        .unwrap(),
    );
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let worker =
        ListenerManager::new(state.clone(), "127.0.0.1".parse().unwrap(), 8097, []).spawn(stopped);
    let a = port().await;
    state.set_servers(table("http://127.0.0.1:1", a));
    wait_port(a, true).await;
    let b = port().await;
    state.set_snapshot(ProxyConfig::default(), table("http://127.0.0.1:1", b));
    wait_port(a, false).await;
    wait_port(b, true).await;
    stop.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(6), worker)
        .await
        .unwrap()
        .unwrap();
    wait_port(b, false).await;
}
