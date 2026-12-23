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
    let item = serde_json::json!({"Id":"42","MediaSources":[{"Id":"ms","Path":format!("http://core.fixture:19798/p/115/42/{key}.mkv")}]});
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
    assert!(
        vane_db::repos::account_auth::bind_identity(pool, account.id(), 1, "42")
            .await
            .unwrap()
    );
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
        user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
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
            user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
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

#[derive(serde::Deserialize)]
struct LiveMediaFixture {
    servers: Vec<LiveMediaServerFixture>,
}

#[derive(serde::Deserialize)]
struct LiveMediaServerFixture {
    kind: String,
    version: String,
    url: String,
    admin_token: String,
    item_id: String,
    media_source_id: Option<String>,
    play_key: String,
    no_library_token: String,
    visible_no_play_token: String,
    no_play_yes_download_token: String,
    play_no_download_token: String,
    disable_user_id: String,
    disable_user_token: String,
}

#[tokio::test]
#[ignore]
async fn live_media_servers_enforce_user_policy_cache_window_and_node_revocation() {
    let Ok(fixture_path) = std::env::var("VANE_LIVE_MEDIA_FIXTURE") else {
        eprintln!("VANE_LIVE_MEDIA_FIXTURE not set — skipping live media server permission test");
        return;
    };
    let raw = std::fs::read_to_string(&fixture_path).expect("read VANE_LIVE_MEDIA_FIXTURE");
    let live: LiveMediaFixture = serde_json::from_str(&raw).expect("parse VANE_LIVE_MEDIA_FIXTURE");
    let Some(admin) = pool().await else { return };
    let name = format!("vane_live_perm_{}", tag());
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
        exercise_live_media(&pool, live).await;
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

async fn exercise_live_media(pool: &PgPool, live: LiveMediaFixture) {
    let key = Arc::new(MasterKey::from_high_entropy([11; 32]));
    let account = account(pool, &key).await;
    assert!(
        vane_db::repos::account_auth::bind_identity(pool, account.id(), 1, "42")
            .await
            .unwrap()
    );
    let driver = MockDriver::shared();
    driver.default_download("https://cdn.example/live-verified", Some(7200));
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let mut tasks = Vec::new();
    for entry in live.servers {
        let pool = pool.clone();
        let key = key.clone();
        let account_id = account.id();
        let driver = driver.clone();
        let client = client.clone();
        tasks.push(tokio::spawn(async move {
            exercise_one_live_media(&pool, &key, account_id, driver, client, entry).await;
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
}

async fn exercise_one_live_media(
    pool: &PgPool,
    key: &Arc<MasterKey>,
    account_id: AccountId,
    driver: Arc<MockDriver>,
    client: reqwest::Client,
    entry: LiveMediaServerFixture,
) {
    let kind = match entry.kind.as_str() {
        "emby" => ServerKind::Emby,
        "jellyfin" => ServerKind::Jellyfin,
        other => panic!("unsupported live media kind: {other}"),
    };
    let task = TaskId::generate();
    active_file(pool, task, account_id, &entry.play_key).await;
    let host = format!("{}-live.fixture", entry.kind);
    let server = MediaServer::register(
        &format!("live-{}", entry.kind),
        kind,
        UpstreamUrl::new(&entry.url).unwrap(),
        SecretString::new(&entry.admin_token),
        Some(&host),
        None,
        vec![],
    )
    .unwrap();
    media_servers::insert(pool, &server, key).await.unwrap();
    media_servers::set_task_bindings(pool, task, &[(server.id(), None)])
        .await
        .unwrap();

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
    // Keep production default auth_ttl (45s), so user_policy_cache uses its real
    // 30s production cap (`auth_ttl.min(30s)`) while auth_cache stays at 45s.
    let core = Arc::new(
        ProxyState::new(
            ProxyConfig {
                internal_bases: vec![InternalBase::new("http://core.fixture:19798").unwrap()],
                ..Default::default()
            },
            vane_server::app::load_server_table(pool, key)
                .await
                .unwrap(),
            resolver,
        )
        .unwrap(),
    );
    let node = NodeId::new(&format!("edge-{}", entry.kind)).unwrap();
    let secret = format!("live-{}-edge-secret-v1", entry.kind);
    proxy_grants::create(
        pool,
        &node,
        &blake3::hash(secret.as_bytes()).to_hex(),
        &[server.id().as_uuid()],
    )
    .await
    .unwrap();
    let api = CoreSidecar::with_grants(
        core.clone(),
        pool.clone(),
        Arc::new(vane_server::nodes::NodeRegistry::default()),
        vane_server::logs::LogStore::new(NodeId::new("core").unwrap()),
    );
    let (core_url, core_worker) = serve(api.router()).await;
    let edge_remote = remote(&core_url, node.as_str(), &secret);
    let edge_sync = SnapshotSync::bootstrap(edge_remote).await.unwrap();
    assert_eq!(edge_sync.proxy().cfg().auth_ttl, Duration::from_secs(45));
    let (edge_url, edge_worker) = serve(edge_sync.proxy().proxy_router(8097)).await;

    let prefix = if kind == ServerKind::Emby {
        "/emby"
    } else {
        ""
    };
    let ms_query = entry
        .media_source_id
        .as_deref()
        .map(|id| format!("&MediaSourceId={id}"))
        .unwrap_or_default();
    let play_path = format!(
        "{prefix}/Videos/{}/stream?Static=true{ms_query}",
        entry.item_id
    );
    let download_path = format!("{prefix}/Items/{}/Download", entry.item_id);

    let req = |path: &str, token: &str| {
        let client = &client;
        let url = format!("{edge_url}{path}");
        let host = host.clone();
        let token = token.to_owned();
        async move {
            client
                .get(url)
                .header("host", host)
                .header("x-emby-token", token)
                .send()
                .await
                .unwrap()
        }
    };

    // 1. User without library visibility: refused by Layer-2 oracle (never 302).
    let no_lib_play = req(&play_path, &entry.no_library_token).await;
    assert!(
        matches!(no_lib_play.status().as_u16(), 403 | 404),
        "{} {}: no-library user got {}",
        entry.kind,
        entry.version,
        no_lib_play.status()
    );

    // 2. Visible item, playback disabled, download disabled -> 403 on both.
    let r = req(&play_path, &entry.visible_no_play_token).await;
    assert_eq!(
        r.status().as_u16(),
        403,
        "{} {}: visible_no_play play",
        entry.kind,
        entry.version
    );
    let r = req(&download_path, &entry.visible_no_play_token).await;
    assert_eq!(
        r.status().as_u16(),
        403,
        "{} {}: visible_no_play download",
        entry.kind,
        entry.version
    );

    // 3. Visible item, playback disabled, download allowed -> 403 play, 302 download.
    let r = req(&play_path, &entry.no_play_yes_download_token).await;
    assert_eq!(
        r.status().as_u16(),
        403,
        "{} {}: no_play_yes_download play",
        entry.kind,
        entry.version
    );
    let r = req(&download_path, &entry.no_play_yes_download_token).await;
    assert_eq!(
        r.status().as_u16(),
        302,
        "{} {}: no_play_yes_download download",
        entry.kind,
        entry.version
    );

    // 4. Playback allowed, download disabled -> 302 play, 403 download.
    let r = req(&play_path, &entry.play_no_download_token).await;
    assert_eq!(
        r.status().as_u16(),
        302,
        "{} {}: play_no_download play",
        entry.kind,
        entry.version
    );
    let r = req(&download_path, &entry.play_no_download_token).await;
    assert_eq!(
        r.status().as_u16(),
        403,
        "{} {}: play_no_download download",
        entry.kind,
        entry.version
    );

    // 5. Enabled user -> warm cache -> disable user on real server -> observe
    //    real production 30s user_policy_cache window (auth_cache stays warm at 45s).
    let warmed_at = tokio::time::Instant::now();
    let r = req(&play_path, &entry.disable_user_token).await;
    assert_eq!(
        r.status().as_u16(),
        302,
        "{} {}: pre-disable play",
        entry.kind,
        entry.version
    );
    let user_url = format!(
        "{}{prefix}/Users/{}",
        entry.url.trim_end_matches('/'),
        entry.disable_user_id
    );
    let (admin_auth_name, admin_auth_val) =
        vane_media::http::auth_header(kind, &entry.admin_token).unwrap();
    let mut user_obj: serde_json::Value = client
        .get(&user_url)
        .header(admin_auth_name, &admin_auth_val)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let policy = user_obj
        .get_mut("Policy")
        .and_then(serde_json::Value::as_object_mut)
        .expect("real server user must have Policy object");
    policy.insert("IsDisabled".into(), serde_json::Value::Bool(true));
    let disable_resp = client
        .post(format!("{user_url}/Policy"))
        .header(admin_auth_name, &admin_auth_val)
        .json(&policy)
        .send()
        .await
        .unwrap();
    assert!(
        disable_resp.status().is_success(),
        "{} {}: disabling user failed with {}",
        entry.kind,
        entry.version,
        disable_resp.status()
    );

    // Inside the 30s user_policy_cache window, the cached active policy still permits 302.
    let at_0s = req(&play_path, &entry.disable_user_token).await;
    assert_eq!(
        at_0s.status().as_u16(),
        302,
        "{} {}: expected cached 302 immediately after disable",
        entry.kind,
        entry.version
    );
    tokio::time::sleep_until(warmed_at + Duration::from_secs(28)).await;
    let at_28s = req(&play_path, &entry.disable_user_token).await;
    assert_eq!(
        at_28s.status().as_u16(),
        302,
        "{} {}: expected cached 302 at 28s (< 30s user_policy_cache TTL)",
        entry.kind,
        entry.version
    );
    // Just past 30s (still well under auth_cache's 45s TTL), user_policy_cache expires
    // and re-validates against the real media server, immediately refusing with 401/403.
    tokio::time::sleep_until(warmed_at + Duration::from_secs(31)).await;
    let at_31s = req(&play_path, &entry.disable_user_token).await;
    assert!(
        matches!(at_31s.status().as_u16(), 401 | 403),
        "{} {}: disabled user at 31s got {} (expected 401/403)",
        entry.kind,
        entry.version,
        at_31s.status()
    );
    eprintln!(
        "LIVE_VERIFIED kind={} version={} disabled_t0={} disabled_t28={} disabled_t31={}",
        entry.kind,
        entry.version,
        at_0s.status().as_u16(),
        at_28s.status().as_u16(),
        at_31s.status().as_u16()
    );

    // 6. Node revocation + re-resolve: warm play_no_download on edge, revoke node
    //    in DB, verify immediate rejection on re-resolve without waiting for proxy TTL.
    assert_eq!(
        req(&play_path, &entry.play_no_download_token)
            .await
            .status()
            .as_u16(),
        302
    );
    proxy_grants::replace(pool, &node, 1, false, &[server.id().as_uuid()])
        .await
        .unwrap();
    let after_revoke = req(&play_path, &entry.play_no_download_token).await;
    assert_ne!(
        after_revoke.status().as_u16(),
        302,
        "{} {}: revoked node must not issue 302",
        entry.kind,
        entry.version
    );
    // Re-enable and rotate token: old edge stays rejected, fresh edge succeeds.
    proxy_grants::replace(pool, &node, 2, true, &[server.id().as_uuid()])
        .await
        .unwrap();
    let rotated = format!("live-{}-edge-secret-v2", entry.kind);
    proxy_grants::rotate(pool, &node, 3, &blake3::hash(rotated.as_bytes()).to_hex())
        .await
        .unwrap();
    let old_edge_after_rotate = req(&play_path, &entry.play_no_download_token).await;
    assert_ne!(
        old_edge_after_rotate.status().as_u16(),
        302,
        "{} {}: rotated-out edge secret must not issue 302",
        entry.kind,
        entry.version
    );
    let rotated_remote = remote(&core_url, node.as_str(), &rotated);
    let rotated_sync = SnapshotSync::bootstrap(rotated_remote).await.unwrap();
    let (rotated_url, rotated_worker) = serve(rotated_sync.proxy().proxy_router(8097)).await;
    let fresh_res = client
        .get(format!("{rotated_url}{play_path}"))
        .header("host", &host)
        .header("x-emby-token", &entry.play_no_download_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        fresh_res.status().as_u16(),
        302,
        "{} {}: rotated node must resolve 302 again",
        entry.kind,
        entry.version
    );
    eprintln!(
        "LIVE_NODE_REVOCATION_VERIFIED kind={} version={} after_revoke={} after_rotate_old={} after_rotate_new={}",
        entry.kind,
        entry.version,
        after_revoke.status().as_u16(),
        old_edge_after_rotate.status().as_u16(),
        fresh_res.status().as_u16()
    );

    rotated_worker.abort();
    let _ = rotated_worker.await;
    edge_worker.abort();
    let _ = edge_worker.await;
    core_worker.abort();
    let _ = core_worker.await;
}
