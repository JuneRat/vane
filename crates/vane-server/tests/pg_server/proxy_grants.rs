use super::*;
use std::process::{Command, Stdio};
use vane_core::{
    config::{ConfigLayer, ProxyBootstrapConfig},
    entity::UpstreamUrl,
    enums::QuotaClass,
    node::NodeId,
    secret::SecretString,
    strm::InternalBase,
};
use vane_db::repos::{media_servers, proxy_grants};
use vane_media::{MediaServer, ServerKind};
use vane_proxy::{ProxyConfig, ProxyState};
use vane_server::sidecar::{CoreSidecar, RemoteLinkResolver, SnapshotSync};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

async fn serve(router: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, handle)
}
fn remote(url: &str, node: &str, token: &str) -> Arc<RemoteLinkResolver> {
    RemoteLinkResolver::new(
        ProxyBootstrapConfig::resolve(ConfigLayer {
            core_url: Some(url.into()),
            node_id: Some(node.into()),
            sidecar_token: Some(SecretString::new(token)),
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap()
}
async fn mounted_media(key: &str) -> MockServer {
    let media = MockServer::start().await;
    crate::common::allow_playback(&media).await;
    let item = serde_json::json!({"Id":"42","MediaSources":[{"Id":"ms","Path":format!("http://core.fixture:19798/p/115/{key}.mkv")}]});
    for (token, items) in [("allowed", vec![item]), ("forbidden", vec![])] {
        Mock::given(method("GET"))
            .and(path("/emby/Items"))
            .and(header("x-emby-token", token))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"TotalRecordCount":items.len(),"Items":items}),
                ),
            )
            .mount(&media)
            .await;
    }
    media
}

struct ProxyProcess {
    child: std::process::Child,
    play: String,
    health: String,
}
impl Drop for ProxyProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl ProxyProcess {
    fn start(core: &str, node: &str, token: &str, config: &std::path::Path) -> Self {
        let address = || {
            std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .to_string()
        };
        let play = address();
        let health = address();
        let child = Command::new(env!("CARGO_BIN_EXE_vane"))
            .args([
                "proxy",
                "--config",
                config.to_str().unwrap(),
                "--core-url",
                core,
                "--sidecar-token",
                token,
                "--node-id",
                node,
                "--proxy-listen",
                &play,
                "--metrics-listen",
                &health,
                "--sidecar-poll-secs",
                "1",
            ])
            .env_clear()
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            child,
            play,
            health,
        }
    }
    async fn ready(&mut self, client: &reqwest::Client) {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                assert!(
                    self.child.try_wait().unwrap().is_none(),
                    "isolated proxy exited"
                );
                if client
                    .get(format!("http://{}/healthz", self.health))
                    .send()
                    .await
                    .is_ok_and(|response| response.status() == 200)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
    }
}

async fn process_routes(client: &reqwest::Client, proxies: &mut [ProxyProcess]) {
    for (index, proxy) in proxies.iter_mut().enumerate() {
        proxy.ready(client).await;
        for (host, status) in [(index, 302), (1 - index, 404)] {
            let response = client
                .get(format!(
                    "http://{}/emby/Videos/42/stream?Static=true&MediaSourceId=ms",
                    proxy.play
                ))
                .header("host", format!("media-{host}.fixture"))
                .header("x-emby-token", "allowed")
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                status,
                "each process must reload only its persisted scope"
            );
            if status == 302 {
                assert_eq!(
                    response.headers()["location"],
                    "https://cdn.example/granted"
                );
            }
        }
    }
}

#[tokio::test]
#[ignore]
async fn two_proxy_grants_isolate_playback_share_explicitly_and_fence_revocation() {
    let Some(admin) = pool().await else { return };
    let name = format!("vane_grants_{}", tag());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let options = admin.connect_options().as_ref().clone().database(&name);
    let outcome = tokio::spawn(async move {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_with(options)
            .await
            .unwrap();
        migrate(&pool).await.unwrap();
        exercise(&pool).await;
        pool.close().await;
    })
    .await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    if let Err(error) = outcome {
        std::panic::resume_unwind(error.into_panic());
    }
}

async fn exercise(pool: &PgPool) {
    let key = Arc::new(MasterKey::from_high_entropy([9; 32]));
    let account = account(pool, &key).await;
    let tasks = [TaskId::generate(), TaskId::generate()];
    let keys = [
        PlayKey::new("grant_movie_a").unwrap(),
        PlayKey::new("grant_movie_b").unwrap(),
    ];
    for index in 0..2 {
        active_file(pool, tasks[index], account.id(), keys[index].as_str()).await;
    }
    let media = [
        mounted_media(keys[0].as_str()).await,
        mounted_media(keys[1].as_str()).await,
    ];
    let servers: Vec<_> = (0..2)
        .map(|i| {
            MediaServer::register(
                &format!("emby-{i}"),
                ServerKind::Emby,
                UpstreamUrl::new(&media[i].uri()).unwrap(),
                SecretString::new("admin-only-fixture"),
                Some(&format!("media-{i}.fixture")),
                None,
                vec![],
            )
            .unwrap()
        })
        .collect();
    for i in 0..2 {
        media_servers::insert(pool, &servers[i], &key)
            .await
            .unwrap();
        media_servers::set_task_bindings(pool, tasks[i], &[(servers[i].id(), None)])
            .await
            .unwrap();
    }
    let driver = MockDriver::shared();
    driver.default_download("https://cdn.example/granted", Some(7200));
    let directory = Arc::new(PgAccountDirectory::new(pool.clone()));
    let mut drivers = DriverRegistry::empty();
    drivers.register(driver.clone() as Arc<dyn StorageDriver>);
    let tokens = Arc::new(TokenOrchestrator::new(
        Arc::new(PgCredentialStore::new(pool.clone(), key.clone())),
        drivers.clone(),
        directory.clone(),
        Some(vane_db::PgLockManager::new(pool)),
        Arc::new(QuotaGovernor::new(SystemClock::shared())),
        OrchestratorConfig::default(),
    ));
    let resolver = Arc::new(
        DirectLinkResolver::new(
            Arc::new(PgManagedLookup::new(pool.clone())),
            directory,
            tokens,
            drivers,
            ResolverConfig::default(),
        )
        .unwrap(),
    );
    let core = Arc::new(
        ProxyState::new(
            ProxyConfig {
                internal_bases: vec![InternalBase::new("http://core.fixture:19798").unwrap()],
                ..Default::default()
            },
            vane_server::app::load_server_table(pool, &key)
                .await
                .unwrap(),
            resolver.clone(),
        )
        .unwrap(),
    );
    let nodes = [
        NodeId::new("edge-a").unwrap(),
        NodeId::new("edge-b").unwrap(),
    ];
    let secrets = ["edge-a-fixture-secret", "edge-b-fixture-secret"];
    for i in 0..2 {
        proxy_grants::create(
            pool,
            &nodes[i],
            &blake3::hash(secrets[i].as_bytes()).to_hex(),
            &[servers[i].id().as_uuid()],
        )
        .await
        .unwrap();
    }
    let api = CoreSidecar::with_grants(
        core.clone(),
        pool.clone(),
        Arc::new(vane_server::nodes::NodeRegistry::default()),
        vane_server::logs::LogStore::new(NodeId::new("core").unwrap()),
    );
    let (url, serving) = serve(api.router()).await;
    let remotes = [
        remote(&url, nodes[0].as_str(), secrets[0]),
        remote(&url, nodes[1].as_str(), secrets[1]),
    ];
    let syncs = [
        SnapshotSync::bootstrap(remotes[0].clone()).await.unwrap(),
        SnapshotSync::bootstrap(remotes[1].clone()).await.unwrap(),
    ];
    for i in 0..2 {
        assert_eq!(syncs[i].proxy().servers().servers().len(), 1);
        assert_eq!(syncs[i].proxy().servers().servers()[0].id, servers[i].id());
        assert_eq!(
            *syncs[i].proxy().servers().servers()[0].allowed_tasks,
            HashSet::from([tasks[i]])
        );
        assert_eq!(syncs[i].proxy().servers().servers()[0].task_roots.len(), 1);
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut edge_workers = Vec::new();
    for (i, sync) in syncs.iter().enumerate() {
        let (edge, worker) = serve(sync.proxy().proxy_router(8097)).await;
        edge_workers.push(worker);
        for (token, status) in [("forbidden", 404), ("allowed", 302)] {
            let response = client
                .get(format!(
                    "{edge}/emby/Videos/42/stream?Static=true&MediaSourceId=ms"
                ))
                .header("host", format!("media-{i}.fixture"))
                .header("x-emby-token", token)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            if status == 302 {
                assert_eq!(
                    response.headers()["location"],
                    "https://cdn.example/granted"
                );
            }
        }
    }
    let allowed = HashSet::from(tasks);
    let request = |i: usize| ResolveRequest {
        driver: DriverKind::Open115,
        play_key: &keys[i],
        media_server_id: Some(servers[i].id()),
        allowed_tasks: Some(&allowed),
        user_agent: "UA",
        client_ip: None,
        class: QuotaClass::Playback,
    };
    assert_eq!(
        remotes[0].resolve(request(1)).await.unwrap_err(),
        ResolveError::NotFound
    );
    assert_eq!(
        remotes[1].resolve(request(0)).await.unwrap_err(),
        ResolveError::NotFound
    );
    assert!(
        SnapshotSync::bootstrap(remote(&url, "edge-b", secrets[0]))
            .await
            .is_err(),
        "node header cannot borrow another credential"
    );
    let mut shared = request(0);
    shared.media_server_id = None;
    shared.allowed_tasks = None;
    assert_eq!(
        remotes[0].resolve(shared).await.unwrap_err(),
        ResolveError::NotFound
    );
    // Explicit sharing admits the second node to the first instance.
    assert!(
        proxy_grants::replace(
            pool,
            &nodes[1],
            1,
            true,
            &[servers[0].id().as_uuid(), servers[1].id().as_uuid()]
        )
        .await
        .unwrap()
    );
    assert!(syncs[1].poll().await.unwrap());
    assert_eq!(syncs[1].proxy().servers().servers().len(), 2);
    remotes[1].resolve(request(0)).await.unwrap();
    // A current scope removal denies the old edge snapshot and a warm core cache.
    assert!(
        proxy_grants::replace(pool, &nodes[1], 2, true, &[servers[1].id().as_uuid()])
            .await
            .unwrap()
    );
    assert_eq!(
        remotes[1].resolve(request(0)).await.unwrap_err(),
        ResolveError::NotFound
    );
    media_servers::set_task_bindings(pool, tasks[0], &[])
        .await
        .unwrap();
    assert_eq!(
        remotes[0].resolve(request(0)).await.unwrap_err(),
        ResolveError::NotFound
    );
    media_servers::set_task_bindings(pool, tasks[0], &[(servers[0].id(), None)])
        .await
        .unwrap();
    // Revoke while a CDN call is waiting. The returned URL stays inside core.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    driver.queue_download(Download::Gate(
        gate.clone(),
        Box::new(Download::Ok {
            url: "https://cdn.example/held",
            expires_in_secs: Some(7200),
        }),
    ));
    let before = driver.download_calls().len();
    let call = remotes[0].clone();
    let play_key = keys[0].clone();
    let instance = servers[0].id();
    let scope = allowed.clone();
    let pending = tokio::spawn(async move {
        call.resolve(ResolveRequest {
            driver: DriverKind::Open115,
            play_key: &play_key,
            media_server_id: Some(instance),
            allowed_tasks: Some(&scope),
            user_agent: "held-UA",
            client_ip: None,
            class: QuotaClass::Playback,
        })
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while driver.download_calls().len() == before {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        proxy_grants::replace(pool, &nodes[0], 1, false, &[servers[0].id().as_uuid()])
            .await
            .unwrap()
    );
    gate.add_permits(1);
    assert_eq!(pending.await.unwrap().unwrap_err(), ResolveError::NotFound);
    assert!(syncs[0].poll().await.is_err());
    assert!(
        proxy_grants::replace(pool, &nodes[0], 2, true, &[servers[0].id().as_uuid()])
            .await
            .unwrap()
    );
    assert!(
        proxy_grants::rotate(
            pool,
            &nodes[0],
            3,
            &blake3::hash(b"rotated-fixture").to_hex()
        )
        .await
        .unwrap()
    );
    assert!(
        syncs[0].poll().await.is_err(),
        "old credential stays revoked"
    );
    let fresh = remote(&url, "edge-a", "rotated-fixture");
    SnapshotSync::bootstrap(fresh.clone()).await.unwrap();
    fresh.resolve(request(0)).await.unwrap();
    for worker in edge_workers {
        worker.abort();
        let _ = worker.await;
    }
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("proxy.toml");
    std::fs::write(&config, "").unwrap();
    let process_tokens = ["rotated-fixture", secrets[1]];
    let grant_state: Vec<(String, bool, i64)> =
        sqlx::query_as("SELECT node_id,enabled,generation FROM proxy_grants ORDER BY node_id")
            .fetch_all(pool)
            .await
            .unwrap();
    let mut processes: Vec<_> = (0..2)
        .map(|i| ProxyProcess::start(&url, nodes[i].as_str(), process_tokens[i], &config))
        .collect();
    process_routes(&client, &mut processes).await;
    let cached_calls = driver.download_calls().len();
    drop(processes);
    serving.abort();
    let _ = serving.await;
    assert!(
        fresh.resolve(request(0)).await.is_err(),
        "core outage is controlled failure"
    );
    // Rebuild the core HTTP state from committed bindings and restart both
    // independent proxy binaries. The existing restore drill covers dump/restore.
    let restarted = Arc::new(
        ProxyState::new(
            ProxyConfig {
                internal_bases: vec![InternalBase::new("http://core.fixture:19798").unwrap()],
                ..Default::default()
            },
            vane_server::app::load_server_table(pool, &key)
                .await
                .unwrap(),
            resolver,
        )
        .unwrap(),
    );
    let api = CoreSidecar::with_grants(
        restarted,
        pool.clone(),
        Arc::new(vane_server::nodes::NodeRegistry::default()),
        vane_server::logs::LogStore::new(NodeId::new("core").unwrap()),
    );
    let listener = tokio::net::TcpListener::bind(url.trim_start_matches("http://"))
        .await
        .unwrap();
    let serving = tokio::spawn(async move { axum::serve(listener, api.router()).await.unwrap() });
    let mut processes: Vec<_> = (0..2)
        .map(|i| ProxyProcess::start(&url, nodes[i].as_str(), process_tokens[i], &config))
        .collect();
    process_routes(&client, &mut processes).await;
    let after: Vec<(String, bool, i64)> =
        sqlx::query_as("SELECT node_id,enabled,generation FROM proxy_grants ORDER BY node_id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        after, grant_state,
        "restart must not regenerate or widen grants"
    );
    assert_eq!(
        driver.download_calls().len(),
        cached_calls,
        "restarted proxies still use the core CDN cache"
    );
    drop(processes);
    serving.abort();
    let _ = serving.await;
}
