#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use tower::ServiceExt;
use tracing_subscriber::prelude::*;

fn store(node: &str) -> Arc<LogStore> {
    LogStore::new(NodeId::new(node).unwrap())
}
fn sample() -> Entry {
    Entry {
        id: Uuid::now_v7(),
        at: OffsetDateTime::now_utc(),
        level: Level::Info,
        kind: Kind::Service,
        target: "vane_server::scheduler".into(),
        message: "scheduler started".into(),
        fields: BTreeMap::new(),
        omitted_fields: 0,
    }
}

#[test]
fn capture_redacts_unknown_fields_dynamic_text_and_third_party_events() {
    struct Secret;
    impl fmt::Debug for Secret {
        fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
            panic!("secret fields must not even be formatted")
        }
    }
    let logs = store("core");
    let subscriber = tracing_subscriber::registry().with(logs.layer());
    let task = Uuid::now_v7();
    let trace = Uuid::now_v7();
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!(target: "vane_server::scheduler", task = %task, error = ?Secret, token = ?Secret, url = "https://private/?token=private", "scheduled sync run failed");
        tracing::info!(target: "vane_proxy::access", action = "redirect", status = 302, elapsed_ms = 1.5, task_id = %task, trace_id = %trace, reason = "direct_play", "playback_access");
        tracing::error!(target: "vane_server::token", "private dynamic {}", "cookie");
        tracing::warn!(target: "vane_server::token", reason = "private", task = "private", error = ?Secret, "library refresh failed");
        tracing::info!(target: "reqwest", "private third-party body");
    });
    let page = logs.page(&Query::default());
    assert_eq!(page.items.len(), 4);
    let text = serde_json::to_string(&page).unwrap();
    assert!(!text.contains("private"));
    assert!(!text.contains("https://"));
    assert!(text.contains(OMITTED));
    let playback = page
        .items
        .iter()
        .find(|r| r.entry.kind == Kind::Playback)
        .unwrap();
    assert_eq!(playback.entry.fields["trace_id"], trace.to_string());
    assert!(!safe_field("trace_id", "private"));
    assert_eq!(playback.entry.fields["status"], "302");
    assert_eq!(playback.entry.fields["elapsed_ms"], "1.5");
    assert_eq!(playback.entry.omitted_fields, 0);
    assert!(logs.local.lock().unwrap().iter().all(Entry::valid));
}

#[test]
fn collector_obeys_the_process_filter_and_bounds_long_untrusted_messages() {
    let logs = store("core");
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            "info,vane_proxy::access=warn",
        ))
        .with(logs.layer());
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "vane_proxy::access", "playback_access");
        tracing::debug!(target: "vane_server", "scheduler started");
        tracing::warn!(target: "vane_proxy::access", status=401, "playback_access");
        tracing::error!(target: "vane_server", "{}", "密".repeat(10000));
    });
    let page = logs.page(&Query::default());
    assert_eq!(page.items.len(), 2);
    assert!(!serde_json::to_string(&page).unwrap().contains('密'));
}

#[test]
fn ring_is_bounded_and_pagination_filters_survive_new_events() {
    let logs = store("core");
    for _ in 0..LOCAL_CAPACITY + 25 {
        logs.push(sample());
    }
    assert_eq!(logs.local.lock().unwrap().len(), LOCAL_CAPACITY);
    let first = logs.page(&Query {
        limit: Some(10),
        ..Query::default()
    });
    logs.push(sample());
    let next = logs.page(&Query {
        before: first.next_before,
        limit: Some(10),
        ..Query::default()
    });
    assert!(
        next.items
            .iter()
            .all(|e| e.entry.id < first.items.last().unwrap().entry.id)
    );
    assert_eq!(next.items.len(), 10);
    let mut playback = sample();
    playback.kind = Kind::Playback;
    playback.target = "vane_proxy::access".into();
    playback.message = "playback_access".into();
    playback.level = Level::Warn;
    playback.fields.insert("status".into(), "401".into());
    logs.push(playback);
    let query = Query {
        level: Some(Level::Warn),
        kind: Some(Kind::Playback),
        node_id: Some(NodeId::new("core").unwrap()),
        q: Some("status=401".into()),
        ..Query::default()
    };
    assert_eq!(logs.page(&query).items.len(), 1);
    assert!(
        !Query {
            limit: Some(201),
            ..Query::default()
        }
        .valid()
    );
    assert!(
        !Query {
            q: Some("\n".into()),
            ..Query::default()
        }
        .valid()
    );
}

#[tokio::test]
async fn log_api_requires_live_admin_token_rejects_filters_and_prevents_caching() {
    let logs = store("core");
    logs.push(sample());
    let secret = Arc::new(Mutex::new("first".to_owned()));
    let api = router(logs, {
        let secret = secret.clone();
        Arc::new(move || {
            Some(vane_core::secret::SecretString::new(
                secret.lock().unwrap().clone(),
            ))
        })
    });
    for (token, query, status) in [
        ("", "", 401),
        ("sidecar", "", 401),
        ("first", "", 200),
        ("first", "?limit=201", 400),
        ("first", "?limit=0", 400),
        ("first", "?level=private", 400),
        ("first", "?before=private", 400),
        ("first", "?kind=private", 400),
        ("first", "?unknown=private", 400),
    ] {
        let response = api
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/logs{query}"))
                    .header("Authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert!(!String::from_utf8_lossy(&bytes).contains("private"));
    }
    *secret.lock().unwrap() = "rotated".into();
    let response = api
        .oneshot(
            Request::builder()
                .uri("/api/v1/logs")
                .header("Authorization", "Bearer first")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}
