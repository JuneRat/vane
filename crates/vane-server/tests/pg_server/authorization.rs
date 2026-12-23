use super::*;
use axum::{http::StatusCode, response::IntoResponse};
use std::sync::atomic::{AtomicBool, Ordering};
use vane_core::{
    config::{ConfigLayer, ProxyBootstrapConfig},
    entity::UpstreamUrl,
    enums::QuotaClass,
    ids::MediaServerId,
    isolation::ResolverIsolationMode,
    secret::SecretString,
    strm::InternalBase,
};
use vane_db::repos::media_servers;
use vane_media::{MediaServer, ServerKind};
use vane_proxy::{ProxyConfig, ProxyState};
use vane_server::sidecar::{CoreSidecar, RemoteLinkResolver, SnapshotSync};

#[tokio::test]
#[ignore]
async fn committed_authorization_overrides_stale_snapshots_cache_and_inflight_requests() {
    let Some(admin) = pool().await else { return };
    let name = format!("vane_authorization_{}", tag());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let options = admin.connect_options().as_ref().clone().database(&name);
    let result = tokio::spawn(async move {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_with(options)
            .await
            .unwrap();
        migrate(&pool).await.unwrap();
        exercise(pool.clone()).await;
        pool.close().await;
    })
    .await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error.into_panic());
    }
}

async fn exercise(pool: PgPool) {
    let key = Arc::new(MasterKey::from_high_entropy([9; 32]));
    let account = account(&pool, &key).await;
    assert!(
        vane_db::repos::account_auth::bind_identity(&pool, account.id(), 1, "42")
            .await
            .unwrap()
    );
    let task = TaskId::generate();
    let pk = PlayKey::new("authorization_test_key").unwrap();
    active_file(&pool, task, account.id(), pk.as_str()).await;
    let server = MediaServer::register(
        "one",
        ServerKind::Emby,
        UpstreamUrl::new("http://media.fixture:8096").unwrap(),
        SecretString::new("fixture-key"),
        Some("media.fixture"),
        None,
        vec![],
    )
    .unwrap();
    let other = MediaServer::register(
        "two",
        ServerKind::Emby,
        UpstreamUrl::new("http://media2.fixture:8096").unwrap(),
        SecretString::new("fixture-key"),
        Some("media2.fixture"),
        None,
        vec![],
    )
    .unwrap();
    for s in [&server, &other] {
        media_servers::insert(&pool, s, &key).await.unwrap();
    }
    media_servers::set_task_bindings(&pool, task, &[(server.id(), None)])
        .await
        .unwrap();
    let driver = MockDriver::shared();
    driver.default_download("https://cdn.example/authorized", Some(7200));
    let directory = Arc::new(PgAccountDirectory::new(pool.clone()));
    let mut drivers = DriverRegistry::empty();
    drivers.register(driver.clone() as Arc<dyn StorageDriver>);
    let tokens = Arc::new(TokenOrchestrator::new(
        Arc::new(PgCredentialStore::new(pool.clone(), key.clone())),
        drivers.clone(),
        directory.clone(),
        Some(vane_db::PgLockManager::new(&pool)),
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
    let cfg = ProxyConfig {
        internal_bases: vec![InternalBase::new("http://core.fixture:19798").unwrap()],
        ..Default::default()
    };
    let core = Arc::new(
        ProxyState::new(
            cfg,
            vane_server::app::load_server_table(&pool, &key)
                .await
                .unwrap(),
            resolver,
        )
        .unwrap(),
    );
    let failed_snapshot = Arc::new(AtomicBool::new(false));
    let flag = failed_snapshot.clone();
    let router = CoreSidecar::new(
        core.clone(),
        Arc::new(|| Some(SecretString::new("sidecar-fixture"))),
    )
    .router()
    .layer(axum::middleware::from_fn(
        move |req: axum::extract::Request, next: axum::middleware::Next| {
            let flag = flag.clone();
            async move {
                if req.uri().path().ends_with("/snapshot") && flag.load(Ordering::SeqCst) {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    next.run(req).await
                }
            }
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let serving = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let remote = RemoteLinkResolver::new(
        ProxyBootstrapConfig::resolve(ConfigLayer {
            core_url: Some(url.clone()),
            sidecar_token: Some(SecretString::new("sidecar-fixture")),
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    let sync = SnapshotSync::bootstrap(remote.clone()).await.unwrap();
    let tasks = (*sync
        .proxy()
        .servers()
        .servers()
        .iter()
        .find(|s| s.id == server.id())
        .unwrap()
        .allowed_tasks)
        .clone();
    let request = |id: Option<MediaServerId>| ResolveRequest {
        user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
        driver: DriverKind::Open115,
        play_key: &pk,
        media_server_id: id,
        allowed_tasks: Some(&tasks),
        user_agent: "UA",
        client_ip: None,
        class: QuotaClass::Playback,
    };
    remote.resolve(request(Some(server.id()))).await.unwrap();
    remote.resolve(request(Some(server.id()))).await.unwrap();
    assert_eq!(
        driver.download_calls().len(),
        1,
        "second request uses CDN cache"
    );
    assert_eq!(
        remote.resolve(request(Some(other.id()))).await.unwrap_err(),
        ResolveError::NotFound
    );
    let empty = HashSet::new();
    let mut empty_request = request(Some(server.id()));
    empty_request.allowed_tasks = Some(&empty);
    assert_eq!(
        remote.resolve(empty_request).await.unwrap_err(),
        ResolveError::NotFound
    );
    assert!(
        remote.resolve(request(None)).await.is_err(),
        "scope requires an instance"
    );

    failed_snapshot.store(true, Ordering::SeqCst);
    assert!(sync.poll().await.is_err());
    // Commit revocation, then fail actual route reconstruction. Both the core
    // and edge deliberately retain their old tables; the database is decisive.
    media_servers::set_task_bindings(&pool, task, &[])
        .await
        .unwrap();
    let fault_pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET statement_timeout='100ms'")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE route_config_state IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    assert!(
        vane_server::app::load_server_table(&fault_pool, &key)
            .await
            .is_err()
    );
    assert_eq!(
        remote
            .resolve(request(Some(server.id())))
            .await
            .unwrap_err(),
        ResolveError::NotFound
    );
    assert!(tasks.contains(&task));
    assert_eq!(
        driver.download_calls().len(),
        1,
        "cache cannot bypass revocation"
    );
    blocker.rollback().await.unwrap();
    fault_pool.close().await;
    media_servers::set_task_bindings(&pool, task, &[(server.id(), None)])
        .await
        .unwrap();
    remote.resolve(request(Some(server.id()))).await.unwrap();
    sqlx::query("UPDATE media_servers SET enabled=false WHERE id=$1")
        .bind(server.id().as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        remote
            .resolve(request(Some(server.id())))
            .await
            .unwrap_err(),
        ResolveError::NotFound
    );
    sqlx::query("UPDATE media_servers SET enabled=true WHERE id=$1")
        .bind(server.id().as_uuid())
        .execute(&pool)
        .await
        .unwrap();

    // Shared requests remain explicitly shared, but core's live strict policy
    // rejects a proxy whose old snapshot still selected shared mode.
    let mut shared = request(None);
    shared.allowed_tasks = None;
    remote.resolve(shared.clone()).await.unwrap();
    let mut strict = (*core.cfg()).clone();
    strict.resolver_isolation_mode = ResolverIsolationMode::Strict;
    core.set_config(strict);
    assert_eq!(
        remote.resolve(shared).await.unwrap_err(),
        ResolveError::NotFound
    );

    // Pause the actual CDN operation until revocation has committed.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    driver.queue_download(Download::Gate(
        gate.clone(),
        Box::new(Download::Ok {
            url: "https://cdn.example/inflight",
            expires_in_secs: Some(7200),
        }),
    ));
    let mut inflight = request(Some(server.id()));
    inflight.user_agent = "uncached UA";
    let remote_call = remote.clone();
    let pk_call = pk.clone();
    let tasks_call = tasks.clone();
    let server_id = server.id();
    let fetching = tokio::spawn(async move {
        remote_call
            .resolve(ResolveRequest {
                user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
                driver: DriverKind::Open115,
                play_key: &pk_call,
                media_server_id: Some(server_id),
                allowed_tasks: Some(&tasks_call),
                user_agent: "uncached UA",
                client_ip: None,
                class: QuotaClass::Playback,
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while driver.download_calls().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    media_servers::set_task_bindings(&pool, task, &[])
        .await
        .unwrap();
    gate.add_permits(1);
    assert_eq!(fetching.await.unwrap().unwrap_err(), ResolveError::NotFound);
    assert_eq!(
        remote.resolve(inflight).await.unwrap_err(),
        ResolveError::NotFound
    );

    // Neither old unversioned requests nor an unknown version may resolve.
    for version in [None, Some(1), Some(3)] {
        let mut body = serde_json::json!({"driver":"115","play_key":pk.as_str(),"allowed_tasks":null,"media_server_id":null,"user_agent":"UA","client_ip":null,"class":QuotaClass::Playback.as_str()});
        if let Some(v) = version {
            body["version"] = v.into();
        }
        let response = reqwest::Client::new()
            .post(format!("{url}/internal/v1/proxy/resolve"))
            .bearer_auth("sidecar-fixture")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert!(response.status().is_client_error());
    }
    serving.abort();
    let _ = serving.await;
}
