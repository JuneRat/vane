#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use crate::refresh::{BindingPage, BoundLibrary, LibraryRefresh, MediaRegistry, RegistryError};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use vane_core::{entity::UpstreamUrl, ids::TaskId, secret::SecretString};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers};

fn server(up: &MockServer, kind: ServerKind) -> MediaServer {
    MediaServer::register(
        "media",
        kind,
        UpstreamUrl::new(&up.uri()).unwrap(),
        SecretString::new("test-library-key"),
        Some("media.test"),
        None,
        vec![],
    )
    .unwrap()
}
struct Registry {
    binding: BoundLibrary,
    current: AtomicBool,
    receipts: AtomicUsize,
}
impl Registry {
    fn new(server: MediaServer, library: Option<&str>) -> Self {
        Self {
            binding: BoundLibrary::new(server, library.map(str::to_owned)).unwrap(),
            current: AtomicBool::new(true),
            receipts: AtomicUsize::new(0),
        }
    }
}
#[async_trait]
impl MediaRegistry for Registry {
    async fn bindings(
        &self,
        _: TaskId,
        _: Option<MediaServerId>,
    ) -> Result<BindingPage, RegistryError> {
        BindingPage::new(vec![self.binding.clone()], None)
    }
    async fn current(&self, _: TaskId, _: &BoundLibrary) -> Result<bool, RegistryError> {
        Ok(self.current.load(Ordering::SeqCst))
    }
    async fn refreshed(
        &self,
        _: TaskId,
        _: MediaServerId,
        _: OffsetDateTime,
    ) -> Result<(), RegistryError> {
        self.receipts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
#[tokio::test]
async fn empty_jellyfin_library_uses_discovery_but_unknown_results_stay_scoped() {
    let cases = [
        (
            ResponseTemplate::new(200).set_body_json(json!({"TotalRecordCount":0,"Items":[]})),
            true,
        ),
        (
            ResponseTemplate::new(200)
                .set_body_json(json!({"TotalRecordCount":1,"Items":[{"Id":"video"}]})),
            false,
        ),
        (
            ResponseTemplate::new(200)
                .set_body_json(json!({"TotalRecordCount":0,"Items":[{"Id":"video"}]})),
            false,
        ),
        (
            ResponseTemplate::new(200).set_body_json(json!({"Items":[]})),
            false,
        ),
        (ResponseTemplate::new(401), false),
        (
            ResponseTemplate::new(200).set_body_string("not JSON"),
            false,
        ),
        (
            ResponseTemplate::new(200).set_body_bytes(vec![b' '; 2 * 1024 * 1024 + 1]),
            false,
        ),
    ];
    for (response, discovery) in cases {
        let up = MockServer::start().await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/Items"))
            .and(matchers::header(
                "Authorization",
                "MediaBrowser Token=\"test-library-key\"",
            ))
            .and(matchers::query_param("ParentId", "42"))
            .and(matchers::query_param("Recursive", "true"))
            .and(matchers::query_param("MediaTypes", "Video"))
            .and(matchers::query_param("Limit", "1"))
            .respond_with(response)
            .expect(1)
            .mount(&up)
            .await;
        Mock::given(matchers::method("POST"))
            .and(matchers::path(if discovery {
                "/Library/Refresh"
            } else {
                "/Items/42/Refresh"
            }))
            .and(matchers::header(
                "Authorization",
                "MediaBrowser Token=\"test-library-key\"",
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&up)
            .await;
        let registry = Arc::new(Registry::new(server(&up, ServerKind::Jellyfin), Some("42")));
        let service = LibraryRefresh::new(registry.clone(), Arc::new(MediaClient::new().unwrap()));
        let report = service.refresh(TaskId::generate()).await.unwrap();
        assert_eq!(
            (report.requested, report.failed, report.receipt_failed),
            (1, 0, 0)
        );
        assert_eq!(registry.receipts.load(Ordering::SeqCst), 1);
    }
}
#[tokio::test]
async fn emby_and_unbound_jellyfin_refresh_need_no_discovery_query() {
    for (kind, library, path) in [
        (ServerKind::Emby, Some("42"), "/emby/Items/42/Refresh"),
        (ServerKind::Jellyfin, None, "/Library/Refresh"),
    ] {
        let up = MockServer::start().await;
        let (auth_name, auth_value) = auth_header(kind, "test-library-key").unwrap();
        Mock::given(matchers::method("POST"))
            .and(matchers::path(path))
            .and(matchers::header(auth_name, auth_value.as_str()))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&up)
            .await;
        let registry = Arc::new(Registry::new(server(&up, kind), library));
        let service = LibraryRefresh::new(registry, Arc::new(MediaClient::new().unwrap()));
        assert_eq!(
            service.refresh(TaskId::generate()).await.unwrap().requested,
            1
        );
        assert_eq!(up.received_requests().await.unwrap().len(), 1);
    }
}
#[test]
fn refresh_paths_follow_the_server_dialect() {
    assert_eq!(
        refresh_path(ServerKind::Emby, None),
        "/emby/Library/Refresh"
    );
    assert_eq!(
        refresh_path(ServerKind::Emby, Some("42")),
        "/emby/Items/42/Refresh?Recursive=true"
    );
    assert_eq!(refresh_path(ServerKind::Jellyfin, None), "/Library/Refresh");
    assert_eq!(
        refresh_path(ServerKind::Jellyfin, Some("42")),
        "/Items/42/Refresh?metadataRefreshMode=Default&imageRefreshMode=Default&replaceAllMetadata=false&replaceAllImages=false&regenerateTrickplay=false"
    );
}
#[tokio::test]
async fn admission_is_global_per_instance_and_cancel_safe() {
    let client = Arc::new(MediaClient::new().unwrap());
    let first = MediaServerId::generate();
    let held = client.admit(first).await.unwrap();
    let mut waiters = Vec::new();
    for _ in 0..6 {
        let client = client.clone();
        waiters.push(tokio::spawn(async move { client.admit(first).await }));
    }
    let mut others = Vec::new();
    for _ in 0..3 {
        others.push(
            tokio::time::timeout(
                Duration::from_secs(1),
                client.admit(MediaServerId::generate()),
            )
            .await
            .unwrap()
            .unwrap(),
        );
    }
    assert_eq!(client.global.available_permits(), 0);
    let fifth = MediaServerId::generate();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), client.admit(fifth))
            .await
            .is_err()
    );
    for waiter in waiters {
        waiter.abort();
        assert!(matches!(waiter.await, Err(e) if e.is_cancelled()));
    }
    drop(others.pop());
    let fifth = tokio::time::timeout(Duration::from_secs(1), client.admit(fifth))
        .await
        .unwrap()
        .unwrap();
    drop((held, others, fifth));
    let permit = tokio::time::timeout(Duration::from_secs(1), client.admit(first))
        .await
        .unwrap()
        .unwrap();
    drop(permit);
    assert_eq!(client.global.available_permits(), 4);
    // Expired per-instance gates do not accumulate as servers are reconfigured.
    for _ in 0..100 {
        drop(client.admit(MediaServerId::generate()).await.unwrap());
    }
    assert_eq!(client.servers.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn admission_rejects_wrong_owner_or_instance_before_any_http() {
    let up = MockServer::start().await;
    let server = server(&up, ServerKind::Emby);
    let client = MediaClient::new().unwrap();
    let other = MediaClient::new().unwrap();
    let fake_owner = Arc::new(());
    let permits = [
        other.admit(server.id()).await.unwrap(),
        client.admit(MediaServerId::generate()).await.unwrap(),
        MediaPermit::new(server.id(), &fake_owner, ()),
    ];
    let query = VideoQuery::new(Some("42"), 0, 1).unwrap();
    for permit in permits {
        assert_eq!(
            client
                .probe(&permit, &server, "item", "source")
                .await
                .unwrap_err(),
            ControlError::InvalidRequest
        );
        assert_eq!(
            client
                .refresh(&permit, &server, Some("42"))
                .await
                .unwrap_err(),
            ControlError::InvalidRequest
        );
        assert_eq!(
            client.videos(&permit, &server, &query).await.unwrap_err(),
            ControlError::InvalidRequest
        );
        assert_eq!(
            client.item(&permit, &server, "item").await.unwrap_err(),
            ControlError::InvalidRequest
        );
    }
    assert!(up.received_requests().await.unwrap().is_empty());
}
#[tokio::test]
async fn error_bodies_redirects_and_large_responses_are_not_exposed() {
    let up = MockServer::start().await;
    let redirected = MockServer::start().await;
    let client = MediaClient::new().unwrap();
    let server = server(&up, ServerKind::Jellyfin);
    let permit = client.admit(server.id()).await.unwrap();
    let query = VideoQuery::new(None, 0, 1).unwrap();
    for (response, expected) in [
        (
            ResponseTemplate::new(302)
                .insert_header("Location", redirected.uri())
                .set_body_string("SECRET"),
            ControlError::Http(302),
        ),
        (
            ResponseTemplate::new(500).set_body_string("test-library-key"),
            ControlError::Http(500),
        ),
        (
            ResponseTemplate::new(200).set_body_string("SECRET"),
            ControlError::Protocol,
        ),
        (
            ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 2 * 1024 * 1024 + 1]),
            ControlError::Protocol,
        ),
    ] {
        up.reset().await;
        Mock::given(matchers::method("GET"))
            .respond_with(response)
            .expect(1)
            .mount(&up)
            .await;
        let error = client.videos(&permit, &server, &query).await.unwrap_err();
        assert_eq!(error, expected);
        assert!(!error.to_string().contains("SECRET"));
        assert!(!error.to_string().contains("test-library-key"));
    }
    assert!(redirected.received_requests().await.unwrap().is_empty());
}
#[tokio::test]
async fn item_identity_and_probe_source_are_explicit() {
    for (kind, prefix) in [(ServerKind::Emby, "/emby"), (ServerKind::Jellyfin, "")] {
        let up = MockServer::start().await;
        let server = server(&up, kind);
        let client = MediaClient::new().unwrap();
        let permit = client.admit(server.id()).await.unwrap();
        let (auth_name, auth_value) = auth_header(kind, "test-library-key").unwrap();
        Mock::given(matchers::method("POST"))
            .and(matchers::path(format!("{prefix}/Items/item/PlaybackInfo")))
            .and(matchers::header(auth_name, auth_value.as_str()))
            .and(matchers::body_json(json!({"MediaSourceId":"source"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&up)
            .await;
        client
            .probe(&permit, &server, "item", "source")
            .await
            .unwrap();
        Mock::given(matchers::method("GET"))
            .and(matchers::path(format!("{prefix}/Items")))
            .and(matchers::header(auth_name, auth_value.as_str()))
            .and(matchers::query_param("Ids", "item"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"Items":[{"Id":"other"}]})),
            )
            .expect(1)
            .mount(&up)
            .await;
        assert_eq!(
            client.item(&permit, &server, "item").await.unwrap_err(),
            ControlError::Protocol
        );
        assert_eq!(
            client
                .probe(&permit, &server, "item", "../source")
                .await
                .unwrap_err(),
            ControlError::InvalidRequest
        );
    }
}
#[tokio::test]
async fn changed_binding_while_waiting_for_admission_never_refreshes() {
    let up = MockServer::start().await;
    let registry = Arc::new(Registry::new(server(&up, ServerKind::Emby), Some("42")));
    let client = Arc::new(MediaClient::new().unwrap());
    let held = client.admit(registry.binding.server().id()).await.unwrap();
    let service = LibraryRefresh::new(registry.clone(), client);
    let handle = tokio::spawn(async move { service.refresh(TaskId::generate()).await });
    tokio::task::yield_now().await;
    assert!(!handle.is_finished());
    registry.current.store(false, Ordering::SeqCst);
    drop(held);
    let report = tokio::time::timeout(Duration::from_secs(1), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!((report.requested, report.skipped), (0, 1));
    assert_eq!(registry.receipts.load(Ordering::SeqCst), 0);
    assert!(up.received_requests().await.unwrap().is_empty());
}
#[tokio::test]
async fn changed_binding_during_discovery_never_posts_refresh() {
    let up = MockServer::start().await;
    let registry = Arc::new(Registry::new(server(&up, ServerKind::Jellyfin), Some("42")));
    let changed = registry.clone();
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/Items"))
        .respond_with(move |_: &wiremock::Request| {
            changed.current.store(false, Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(json!({"Items":[],"TotalRecordCount":0}))
        })
        .expect(1)
        .mount(&up)
        .await;
    let service = LibraryRefresh::new(registry.clone(), Arc::new(MediaClient::new().unwrap()));
    let report = service.refresh(TaskId::generate()).await.unwrap();
    assert_eq!((report.requested, report.skipped), (0, 1));
    assert_eq!(up.received_requests().await.unwrap().len(), 1);
    assert_eq!(registry.receipts.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn auth_header_matches_dialect_and_rejects_unsafe_tokens() {
    assert_eq!(
        auth_header(ServerKind::Emby, "abc123"),
        Some(("X-Emby-Token", "abc123".to_owned()))
    );
    assert_eq!(
        auth_header(ServerKind::Jellyfin, "abc123"),
        Some(("Authorization", "MediaBrowser Token=\"abc123\"".to_owned()))
    );
    for bad in ["", "bad\r\nkey", "bad\0key", "non-ascii-键"] {
        assert!(auth_header(ServerKind::Emby, bad).is_none());
        assert!(auth_header(ServerKind::Jellyfin, bad).is_none());
    }
    for bad_jf in [
        "good\", UserId=\"admin",
        "bad\\escape",
        "bad,comma",
        "bad space",
    ] {
        assert!(auth_header(ServerKind::Jellyfin, bad_jf).is_none());
    }
    let up = MockServer::start().await;
    let bad_server = MediaServer::register(
        "jf",
        ServerKind::Jellyfin,
        UpstreamUrl::new(&up.uri()).unwrap(),
        SecretString::new("bad\"quote"),
        Some("jf.test"),
        None,
        vec![],
    )
    .unwrap();
    let client = MediaClient::new().unwrap();
    let permit = client.admit(bad_server.id()).await.unwrap();
    assert_eq!(
        client
            .refresh(&permit, &bad_server, None)
            .await
            .unwrap_err(),
        ControlError::InvalidRequest
    );
    assert!(up.received_requests().await.unwrap().is_empty());
}
