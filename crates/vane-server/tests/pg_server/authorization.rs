use super::*;
use vane_core::{entity::UpstreamUrl, enums::QuotaClass, ids::MediaServerId, secret::SecretString};
use vane_db::repos::media_servers;
use vane_media::{MediaServer, ServerKind};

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
    let pk = PlayKey::new("authorization_test_key").unwrap();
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
    let remote = resolver;
    let request = |id: Option<MediaServerId>| ResolveRequest {
        user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
        driver: DriverKind::Open115,
        play_key: &pk,
        media_server_id: id,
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
    remote.resolve(request(Some(other.id()))).await.unwrap();
    remote.resolve(request(None)).await.unwrap();
    assert_eq!(driver.download_calls().len(), 1);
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

    let server_id = server.id();
    let fetching = tokio::spawn(async move {
        remote_call
            .resolve(ResolveRequest {
                user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
                driver: DriverKind::Open115,
                play_key: &pk_call,
                media_server_id: Some(server_id),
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
    sqlx::query("UPDATE accounts SET status='DISABLED' WHERE id=$1")
        .bind(account.id().as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    gate.add_permits(1);
    assert_eq!(fetching.await.unwrap().unwrap_err(), ResolveError::NotFound);
    assert_eq!(
        remote.resolve(inflight).await.unwrap_err(),
        ResolveError::NotFound
    );

    assert_eq!(
        remote.resolve(request(None)).await.unwrap_err(),
        ResolveError::NotFound
    );
}
