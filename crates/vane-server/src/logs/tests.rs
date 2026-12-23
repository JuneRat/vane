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

#[test]
fn organizer_summary_keeps_only_typed_metrics() {
    let logs = store("all");
    tracing::subscriber::with_default(tracing_subscriber::registry().with(logs.layer()), || {
        tracing::info!(target:"vane_server::organizer_execution",status="NEEDS_REVIEW",reads=42,writes=8,ancestor_reads=18,source_reads=10,target_reads=6,child_reads=7,trash_reads=1,other_reads=0,batches=2,batched_items=6,verify_ms=4000,quota_ms=1500,elapsed_ms=6000,cached_pages=12,full_checks=2,local_checks=3,path="private","organizer execution finished");
    });
    let page = logs.page(&Query::default());
    let item = &page.items[0];
    assert_eq!(item.category, Category::Cloud);
    for label in [
        "待核对",
        "读 42 次 / 写 8 次",
        "祖先链 18，来源根目录 10，归档根目录 6，子目录 7，回收目录 1，其他 0",
        "2 批共 6 项",
        "核验 4.0 秒",
        "复用 12 页",
        "限速等待 1.5 秒",
    ] {
        assert!(item.summary.contains(label), "{}", item.summary);
    }
    assert!(!serde_json::to_string(&page).unwrap().contains("private"));
}
#[test]
fn download_labels_never_enter_serialized_events_or_expose_source_links() {
    let logs = store("all");
    tracing::subscriber::with_default(tracing_subscriber::registry().with(logs.layer()), || {
        for name in [
            "任务甲.mkv",
            "https://private/test",
            "magnet:?xt=private",
            "token=private",
            "0123456789abcdef0123456789abcdef.mkv",
        ] {
            let entity = logs.download_label(Some(name));
            tracing::info!(target:"vane_server::admin::offline_tasks",%entity,"cloud download completed");
        }
    });
    let page = logs.page(&Query::default());
    assert_eq!(page.items.iter().filter(|i| i.title.is_some()).count(), 1);
    assert_eq!(
        logs.page(&Query {
            q: Some("任务甲".into()),
            ..Query::default()
        })
        .items
        .len(),
        1
    );
    assert!(!serde_json::to_string(&page).unwrap().contains("private"));
    let serialized = serde_json::to_string(&*logs.local.lock().unwrap()).unwrap();
    assert!(!serialized.contains("任务甲"));
}

#[test]
fn activity_filters_titles_and_groups_only_identical_successes_before_paging() {
    let logs = store("all");
    let file = Uuid::now_v7();
    let names = std::collections::HashMap::from([(file, "星际穿越".to_owned())]);
    tracing::subscriber::with_default(tracing_subscriber::registry().with(logs.layer()), || {
        tracing::info!(target:"vane_library::materialize",%file,"managed video ready");
        tracing::warn!(target:"vane_media::prewarm::service",file=Some(file.to_string()),cause="incomplete","prewarm retry");
        for elapsed_ms in [100, 150] {
            tracing::info!(target:"vane_proxy::access",%file,status=302,elapsed_ms,action="redirect",cache="link_hit",player="VidHub","playback_access");
        }
        for _ in 0..2 {
            tracing::warn!(target:"vane_proxy::access",%file,status=500,action="origin",reason="playback_policy","playback_access");
        }
    });
    let mut query = Query {
        q: Some("星际".into()),
        grouped: true,
        ..Query::default()
    };
    let page = logs.describe_page(&query, &names);
    assert_eq!(page.items.len(), 5);
    assert_eq!(page.items[0].repeats, 1);
    assert!(
        page.items[0]
            .summary
            .contains("命中播放策略 · 回源失败 · HTTP 500")
    );
    assert_eq!(page.items[2].repeats, 2);
    assert!(page.items[2].summary.contains("直链缓存命中 · 150 ms"));
    query.category = Some(Category::Prewarm);
    query.level = Some(Level::Warn);
    let page = logs.describe_page(&query, &names);
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].summary.contains("仍不完整"));
    query = Query {
        grouped: true,
        limit: Some(3),
        ..Query::default()
    };
    query.before = logs.page(&query).next_before;
    assert_eq!(logs.page(&query).items.len(), 2);
    assert_eq!(logs.page(&Query::default()).items.len(), 6);
    assert!(!safe_field("player", "private"));
    assert!(!safe_field("cache", "secret"));
    assert!(!safe_field("cause", "private"));
    tracing::subscriber::with_default(tracing_subscriber::registry().with(logs.layer()), || {
        tracing::info!(target:"vane_library_adapter::pipeline",status="ABORTED_ERROR","sync run finished");
    });
    let failures = logs.page(&Query {
        category: Some(Category::Library),
        level: Some(Level::Warn),
        ..Query::default()
    });
    assert_eq!(failures.items.len(), 1);
    assert!(failures.items[0].summary.contains("错误中止"));
}
