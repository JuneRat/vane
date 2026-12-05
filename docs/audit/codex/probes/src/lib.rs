//! Audit-only, offline observations of current production APIs.
//! Passing probes confirm the documented current behavior, not a fix.
#![forbid(unsafe_code)]

#[cfg(test)]
mod probes {
    use async_trait::async_trait;
    use std::{
        collections::HashSet,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };
    use time::OffsetDateTime;
    use vane_core::{
        config::{ConfigLayer, ProxyBootstrapConfig},
        credentials::{CredentialStore, CredentialStoreError, Credentials, StoredCredentials},
        entity::RateLimits,
        enums::{AccountStatus, DriverKind, IpScope, ServerKind},
        ids::{AccountId, FileId, PlayKey, Sha1Hex, TaskId},
        secret::SecretString,
    };
    use vane_drivers::{
        DownloadLink, DriverCapabilities, DriverError, DriverRegistry, ErrorKind, FileEntry,
        ListPage, RefreshedTokens, StorageDriver, UserInfo,
    };
    use vane_proxy::{
        LinkResolver, ProxyConfig, ProxyState, ResolveError, ResolveRequest, ResolvedLink,
        ServerTable,
    };
    use vane_server::{
        AccountDirectory, AccountInfo, OrchestratorConfig, RunRegistry, TokenOrchestrator,
        sidecar::{CoreSidecar, RemoteLinkResolver, Route, Snapshot, SnapshotHealth, SnapshotSync},
    };
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    fn snapshot(revision: u64, head_passthrough: bool) -> Snapshot {
        serde_json::from_value(serde_json::json!({
            "version": 1, "config_revision": revision, "servers": [],
            "policy": {"internal_bases": ["http://127.0.0.1:19798"], "trusted_proxy_hops": 0,
                "head_passthrough": head_passthrough, "resolver_isolation_mode": "shared",
                "playback_rules": [], "direct_link_rewrites": []}
        }))
        .unwrap()
    }

    fn remote(uri: String) -> Arc<RemoteLinkResolver> {
        RemoteLinkResolver::new(
            ProxyBootstrapConfig::resolve(ConfigLayer {
                core_url: Some(uri),
                sidecar_token: Some(SecretString::new("audit-only-synthetic")),
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap()
    }

    async fn install(server: &MockServer, value: Snapshot, etag: &str) {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/internal/v1/proxy/snapshot"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("etag", etag)
                    .set_body_json(value),
            )
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn observed_bootstrap_drops_revision_and_accepts_rollback() {
        let server = MockServer::start().await;
        install(&server, snapshot(100, false), "\"100\"").await;
        let sync = SnapshotSync::bootstrap(remote(server.uri())).await.unwrap();
        assert_eq!(sync.proxy().snapshot().config_revision, 0);
        install(&server, snapshot(80, true), "\"80\"").await;
        assert!(sync.poll().await.unwrap());
        assert_eq!(sync.proxy().snapshot().config_revision, 80);
        assert!(sync.proxy().snapshot().cfg.head_passthrough);
        println!(
            "OBSERVED bootstrap: wire revision 100 -> installed revision 0 -> accepted revision 80"
        );
    }

    #[tokio::test]
    async fn observed_rejected_revision_commits_etag_and_health() {
        let server = MockServer::start().await;
        install(&server, snapshot(90, false), "\"90\"").await;
        let health = Arc::new(SnapshotHealth::default());
        let sync = SnapshotSync::bootstrap_with_health(remote(server.uri()), health.clone())
            .await
            .unwrap();
        install(&server, snapshot(100, false), "\"100\"").await;
        sync.poll().await.unwrap();
        assert_eq!(sync.proxy().snapshot().config_revision, 100);
        health.mark(Instant::now() - Duration::from_secs(120));
        assert!(!health.ready_at(Instant::now()));
        install(&server, snapshot(80, true), "\"80\"").await;
        assert!(sync.poll().await.unwrap());
        assert_eq!(sync.proxy().snapshot().config_revision, 100);
        assert!(!sync.proxy().snapshot().cfg.head_passthrough);
        assert!(health.ready_at(Instant::now()));
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/internal/v1/proxy/snapshot"))
            .respond_with(ResponseTemplate::new(304))
            .mount(&server)
            .await;
        assert!(!sync.poll().await.unwrap());
        let requests = server.received_requests().await.unwrap();
        let get = requests
            .iter()
            .find(|r| r.method.as_str() == "GET")
            .unwrap();
        assert_eq!(get.headers.get("if-none-match").unwrap(), "\"80\"");
        assert_eq!(sync.proxy().snapshot().config_revision, 100);
        println!(
            "OBSERVED rejected revision: active=100, next If-None-Match=80, ready=true after 200 and 304"
        );
    }

    struct ScopeRecorder(Mutex<Option<HashSet<TaskId>>>);
    #[async_trait]
    impl LinkResolver for ScopeRecorder {
        async fn resolve(&self, req: ResolveRequest<'_>) -> Result<ResolvedLink, ResolveError> {
            *self.0.lock().unwrap() = req.allowed_tasks.cloned();
            Ok(ResolvedLink {
                location: "https://example.invalid/audit".into(),
                expires_at: None,
            })
        }
    }

    #[tokio::test]
    async fn observed_core_forwards_claimed_scope_with_no_active_servers() {
        use tower::ServiceExt;
        let recorder = Arc::new(ScopeRecorder(Mutex::new(None)));
        let proxy = Arc::new(
            ProxyState::new(
                ProxyConfig::default(),
                ServerTable::default(),
                recorder.clone(),
            )
            .unwrap(),
        );
        let core = CoreSidecar::new(
            proxy,
            Arc::new(|| Some(SecretString::new("audit-only-synthetic"))),
        );
        let task = TaskId::from_uuid(uuid::Uuid::from_u128(1));
        let request = axum::http::Request::builder().method("POST").uri("/internal/v1/proxy/resolve")
            .header("authorization", "Bearer audit-only-synthetic").header("content-type", "application/json")
            .body(axum::body::Body::from(serde_json::json!({
                "driver": "115", "play_key": "abcdefghijklmnopq", "allowed_tasks": [task.as_uuid()],
                "user_agent": "audit", "client_ip": null, "class": "P0_PLAYBACK"
            }).to_string())).unwrap();
        let response = core.router().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(*recorder.0.lock().unwrap(), Some(HashSet::from([task])));
        println!(
            "OBSERVED core scope: active servers=0, caller task forwarded unchanged; resolver is mocked"
        );
    }

    #[test]
    fn observed_valid_snapshot_exceeds_transport_limit() {
        let roots: Vec<_> = (0..1000)
            .map(|i| (uuid::Uuid::from_u128(i + 1), format!("/media/tasks/{i:05}")))
            .collect();
        let mut value = snapshot(1, false);
        value.servers = (0..40)
            .map(|i| Route {
                id: uuid::Uuid::from_u128(10001 + i),
                kind: ServerKind::Emby.as_str().into(),
                upstream: "http://emby:8096".into(),
                route_host: Some(format!("emby-{i}.example.test")),
                listen_port: None,
                resolver_host: None,
                resolver_allow_cidrs: vec![],
                allowed_tasks: vec![roots[i as usize].0],
                task_roots: roots.clone(),
                path_prefix_map: vec![],
            })
            .collect();
        assert!(value.clone().checked_with_revision().is_ok());
        let bytes = serde_json::to_vec(&value).unwrap().len();
        assert!(bytes > 2 * 1024 * 1024);
        println!(
            "OBSERVED Snapshot domain check succeeds, serialized bytes={bytes}, HTTP limit=2097152"
        );
    }

    struct Directory;
    #[async_trait]
    impl AccountDirectory for Directory {
        async fn info(&self, id: AccountId) -> vane_server::Result<AccountInfo> {
            Ok(AccountInfo {
                id,
                driver_kind: DriverKind::Open115,
                status: AccountStatus::Active,
                limits: RateLimits::default(),
                ip_scope: IpScope::Global,
                sync_cooldown_until: None,
                playback_cooldown_until: None,
            })
        }
        async fn set_status(&self, _: AccountId, _: AccountStatus) -> vane_server::Result<()> {
            Ok(())
        }
        async fn refresh_cooldown_until(
            &self,
            _: AccountId,
        ) -> vane_server::Result<Option<OffsetDateTime>> {
            Ok(None)
        }
        async fn set_refresh_cooldown(
            &self,
            _: AccountId,
            _: Option<OffsetDateTime>,
        ) -> vane_server::Result<()> {
            Ok(())
        }
        async fn set_sync_cooldown(
            &self,
            _: AccountId,
            _: Option<OffsetDateTime>,
        ) -> vane_server::Result<()> {
            Ok(())
        }
        async fn set_playback_cooldown(
            &self,
            _: AccountId,
            _: Option<OffsetDateTime>,
        ) -> vane_server::Result<()> {
            Ok(())
        }
    }
    struct Store {
        stored: Mutex<StoredCredentials>,
        block: AtomicBool,
        entered: tokio::sync::Notify,
    }
    #[async_trait]
    impl CredentialStore for Store {
        async fn load(&self, _: AccountId) -> Result<StoredCredentials, CredentialStoreError> {
            Ok(self.stored.lock().unwrap().clone())
        }
        async fn store_refreshed(
            &self,
            _: AccountId,
            _: u64,
            c: &Credentials,
        ) -> Result<(), CredentialStoreError> {
            if self.block.load(Ordering::SeqCst) {
                self.entered.notify_one();
                std::future::pending::<()>().await;
            }
            let mut current = self.stored.lock().unwrap();
            current.credentials = c.clone();
            current.token_version += 1;
            Ok(())
        }
    }
    struct Driver(AtomicUsize);
    #[async_trait]
    impl StorageDriver for Driver {
        fn kind(&self) -> DriverKind {
            DriverKind::Open115
        }
        fn capabilities(&self) -> DriverCapabilities {
            DriverCapabilities {
                paginated_listing: true,
                download_url_ua_bound: true,
                search_by_sha1: true,
                pick_code_is_play_key: true,
                flat_recent_listing: false,
                ancestor_chain: false,
            }
        }
        async fn list_dir(
            &self,
            _: &Credentials,
            _: &FileId,
            _: u64,
            _: u64,
        ) -> Result<ListPage, DriverError> {
            unreachable!()
        }
        async fn download_url(
            &self,
            _: &Credentials,
            _: &PlayKey,
            _: &str,
        ) -> Result<DownloadLink, DriverError> {
            unreachable!()
        }
        async fn search_by_sha1(
            &self,
            _: &Credentials,
            _: &Sha1Hex,
            _: &FileId,
            _: u64,
        ) -> Result<Vec<FileEntry>, DriverError> {
            unreachable!()
        }
        async fn probe(&self, _: &Credentials) -> Result<UserInfo, DriverError> {
            unreachable!()
        }
        async fn refresh(&self, _: &SecretString) -> Result<RefreshedTokens, DriverError> {
            if self.0.fetch_add(1, Ordering::SeqCst) > 0 {
                return Err(DriverError::Upstream {
                    code: 40140116,
                    message: "synthetic replay rejected".into(),
                    kind: ErrorKind::ReauthRequired,
                });
            }
            Ok(RefreshedTokens {
                access_token: SecretString::new("synthetic-new-access"),
                refresh_token: SecretString::new("synthetic-new-refresh"),
                expires_in: 7200,
            })
        }
    }

    #[tokio::test]
    async fn observed_cancelled_persist_loses_refreshed_credentials() {
        let store = Arc::new(Store {
            stored: Mutex::new(
                StoredCredentials::new(
                    Credentials::new(
                        SecretString::new("synthetic-old-access"),
                        SecretString::new("synthetic-old-refresh"),
                        OffsetDateTime::now_utc() - time::Duration::hours(1),
                        OffsetDateTime::now_utc() + time::Duration::days(30),
                    )
                    .unwrap(),
                    1,
                )
                .unwrap(),
            ),
            block: AtomicBool::new(true),
            entered: tokio::sync::Notify::new(),
        });
        let driver = Arc::new(Driver(AtomicUsize::new(0)));
        let mut registry = DriverRegistry::empty();
        registry.register(driver.clone());
        let tokens = Arc::new(TokenOrchestrator::new(
            store.clone(),
            registry,
            Arc::new(Directory),
            None,
            OrchestratorConfig::default(),
        ));
        let id = AccountId::generate();
        let runs = RunRegistry::default();
        runs.spawn({
            let tokens = tokens.clone();
            async move {
                let _ = tokens.load(id).await;
            }
        });
        tokio::time::timeout(Duration::from_secs(2), store.entered.notified())
            .await
            .unwrap();
        assert_eq!(runs.drain(Duration::ZERO).await, 1);
        store.block.store(false, Ordering::SeqCst);
        assert!(tokens.load(id).await.is_err());
        assert_eq!(driver.0.load(Ordering::SeqCst), 2);
        assert_eq!(store.stored.lock().unwrap().token_version, 1);
        println!(
            "OBSERVED token cancellation: fresh pair received, RunRegistry drain aborts CAS, next load refreshes again, stored version stays 1"
        );
    }

    #[tokio::test]
    async fn observed_registry_accepts_work_after_drain() {
        let registry = RunRegistry::default();
        assert_eq!(registry.drain(Duration::ZERO).await, 0);
        let notify = Arc::new(tokio::sync::Notify::new());
        registry.spawn({
            let notify = notify.clone();
            async move {
                notify.notify_one();
            }
        });
        tokio::time::timeout(Duration::from_secs(1), notify.notified())
            .await
            .unwrap();
        registry.drain(Duration::from_secs(1)).await;
        println!("OBSERVED RunRegistry: work accepted and executed after drain returned");
    }
}
