#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn store(node: &str) -> Arc<LogStore> {
    LogStore::new(NodeId::new(node).unwrap())
}

fn at() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
}

fn entry(status: u16, reason: &str) -> Entry {
    Entry {
        id: Uuid::now_v7(),
        at: at(),
        level: Level::Warn,
        kind: Kind::Playback,
        target: "vane_proxy::access".into(),
        message: "playback_access".into(),
        fields: BTreeMap::from([
            ("status".into(), status.to_string()),
            ("reason".into(), reason.into()),
            ("listener".into(), "client".into()),
            ("kind".into(), "stream".into()),
            ("method".into(), "GET".into()),
            ("elapsed_ms".into(), "12.5".into()),
        ]),
        omitted_fields: 0,
    }
}

#[test]
fn failures_only_include_valid_failed_playback_inside_the_time_window() {
    let logs = store("core");
    for status in [200, 206, 302] {
        logs.push(entry(status, "direct_play"));
    }
    let mut service = entry(503, "resolver_upstream");
    service.kind = Kind::Service;
    service.target = "vane_server::scheduler".into();
    service.message = "scheduler started".into();
    logs.push(service);
    let mut expired = entry(502, "resolver_upstream");
    expired.at = at() - time::Duration::minutes(61);
    logs.push(expired);
    let mut future = entry(502, "resolver_upstream");
    future.at = at() + time::Duration::seconds(1);
    logs.push(future);
    let mut bad = entry(502, "resolver_upstream");
    bad.fields
        .insert("url".into(), "https://private/?token=SECRET".into());
    logs.push(bad);
    let mut missing = entry(502, "resolver_upstream");
    missing.fields.remove("status");
    logs.push(missing);
    let mut failed = entry(401, "missing_token");
    let file = Uuid::now_v7();
    failed.fields.insert("file".into(), file.to_string());
    failed.at = at() - time::Duration::minutes(60);
    logs.push(failed);
    let page = logs.failures_at(&Query::default(), at());
    assert_eq!(page.summary.failures, 1);
    assert_eq!(page.items[0].stage, Stage::Authorization);
    assert_eq!(page.items[0].elapsed_ms, Some(12.5));
    assert_eq!(page.items[0].media_file_id, Some(file));
    assert_eq!(page.window_start, at() - time::Duration::minutes(60));
    assert!(!serde_json::to_string(&page).unwrap().contains("SECRET"));
    assert_eq!(page.summary.affected_servers, 0);
    assert_eq!(page.summary.affected_tasks, 0);
}

#[test]
fn stages_preserve_known_causes_and_do_not_invent_missing_reasons() {
    for (status, reason, stage) in [
        (401, "missing_token", Stage::Authorization),
        (502, "authorization_lookup", Stage::Authorization),
        (404, "unknown_server", Stage::Routing),
        (404, "task_scope", Stage::Scope),
        (404, "resolver_scope", Stage::Scope),
        (404, "file_not_found", Stage::Mapping),
        (502, "ambiguous_file", Stage::Mapping),
        (429, "authorization_lookup", Stage::Quota),
        (503, "link_rate_limited", Stage::Quota),
        (502, "resolver_upstream", Stage::Upstream),
        (503, "streaming_manifest", Stage::Upstream),
        (502, "invalid_redirect", Stage::Response),
    ] {
        let row =
            Failure::from_entry(&NodeId::new("core").unwrap(), &entry(status, reason)).unwrap();
        assert_eq!(row.stage, stage);
    }
    let mut unknown = entry(404, "file_not_found");
    unknown.fields.remove("reason");
    let row = Failure::from_entry(&NodeId::new("core").unwrap(), &unknown).unwrap();
    assert_eq!(row.stage, Stage::Unknown);
    assert_eq!(row.reason, None);
}

#[test]
fn exact_filters_and_summaries_are_independent_of_the_page_cursor() {
    let logs = store("core");
    let server = Uuid::now_v7();
    let task = Uuid::now_v7();
    for _ in 0..3 {
        let mut row = entry(429, "link_rate_limited");
        row.fields.insert("server_id".into(), server.to_string());
        row.fields.insert("task_id".into(), task.to_string());
        logs.push(row);
    }
    let mut other = entry(429, "link_rate_limited");
    other
        .fields
        .insert("server_id".into(), Uuid::now_v7().to_string());
    other.fields.insert("listener".into(), "internal".into());
    logs.push(other);
    let query = Query {
        node_id: Some(NodeId::new("core").unwrap()),
        server_id: Some(server),
        task_id: Some(task),
        stage: Some(Stage::Quota),
        listener: Some(Listener::Client),
        status: Some(429),
        limit: Some(1),
        ..Query::default()
    };
    let first = logs.failures_at(&query, at());
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.summary.failures, 3);
    assert_eq!(first.summary.affected_nodes, 1);
    assert_eq!(first.summary.affected_servers, 1);
    assert_eq!(first.summary.affected_tasks, 1);
    assert_eq!(first.summary.by_stage[&Stage::Quota], 3);
    assert_eq!(first.summary.by_status[&429], 3);
    let next = logs.failures_at(
        &Query {
            before: first.next_before,
            ..query
        },
        at(),
    );
    assert_eq!(next.summary.failures, 3);
    assert_eq!(next.items.len(), 1);
    assert!(next.items[0].id < first.items[0].id);
    let empty = logs.failures_at(
        &Query {
            server_id: Some(Uuid::now_v7()),
            ..Query::default()
        },
        at(),
    );
    assert_eq!(empty.summary.failures, 0);
    assert!(empty.items.is_empty());
    assert_eq!(empty.sources.len(), 1);
}

#[test]
fn local_failures_respect_ring_and_page_limits() {
    let logs = store("core");
    for _ in 0..LOCAL_CAPACITY + 10 {
        logs.push(entry(401, "missing_token"));
    }
    let page = logs.failures_at(&Query::default(), at());
    assert_eq!(page.summary.failures, LOCAL_CAPACITY);
    assert_eq!(page.items.len(), 50);
}

#[tokio::test]
async fn failure_api_uses_live_admin_auth_and_fixed_nonreflecting_filter_errors() {
    let logs = store("core");
    let mut row = entry(429, "link_rate_limited");
    row.at = OffsetDateTime::now_utc();
    logs.push(row);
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
        ("first", "?minutes=0", 400),
        ("first", "?minutes=1441", 400),
        ("first", "?limit=0", 400),
        ("first", "?limit=201", 400),
        ("first", "?status=302", 400),
        ("first", "?status=600", 400),
        ("first", "?server_id=SECRET", 400),
        ("first", "?task_id=SECRET", 400),
        ("first", "?stage=SECRET", 400),
        ("first", "?listener=SECRET", 400),
        ("first", "?before=SECRET", 400),
        ("first", "?unknown=SECRET", 400),
        (
            "first",
            "?stage=quota&listener=client&status=429&minutes=15&limit=1",
            200,
        ),
    ] {
        let response = api
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/playback-failures{query}"))
                    .header("Authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), status, "{query}");
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(!String::from_utf8_lossy(&body).contains("SECRET"));
        if status == 200 {
            let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(page["summary"]["failures"], 1);
            assert_eq!(page["items"][0]["stage"], "quota");
        }
    }
    *secret.lock().unwrap() = "rotated".into();
    let response = api
        .oneshot(
            Request::builder()
                .uri("/api/v1/playback-failures")
                .header("Authorization", "Bearer first")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 401);
}

#[test]
fn playback_totals_share_the_unfiltered_failure_window() {
    let logs = store("core");
    for (action, status, age) in [
        ("redirect", 302, 60),
        ("redirect", 302, 61),
        ("transcode", 206, 2),
        ("transcode", 502, 3),
        ("redirect", 302, -1),
    ] {
        let mut item = entry(status, "direct_play");
        item.fields.insert("action".into(), action.into());
        item.at -= time::Duration::minutes(age);
        logs.push(item);
    }
    let summary = logs.failures_at(&Query::default(), at()).summary;
    assert_eq!(
        (summary.redirects, summary.transcodes, summary.failures),
        (Some(1), Some(1), 1)
    );
    let filtered = logs.failures_at(
        &Query {
            status: Some(502),
            ..Default::default()
        },
        at(),
    );
    assert_eq!(filtered.summary.redirects, None);
}
