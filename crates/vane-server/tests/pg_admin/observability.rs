use super::*;
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;
use vane_library::enums::EventIssue;

use vane_db::repos::{events, prewarm};

async fn scrape(app: Arc<vane_server::App>) -> String {
    let response = vane_server::admin::router(app)
        .oneshot(
            http::Request::builder()
                .uri("/metrics")
                .header("Authorization", format!("Bearer {TOKEN}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

fn sample(body: &str, metric: &str) -> f64 {
    body.lines()
        .find_map(|line| line.strip_prefix(&format!("{metric} ")))
        .unwrap_or_else(|| panic!("missing {metric}"))
        .parse()
        .unwrap()
}

#[tokio::test]
#[ignore]
async fn event_and_prewarm_metrics_are_scoped_secret_free_and_clear_when_queues_empty() {
    super::event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("observe-{}", fx.tag)).await;
        let (task, _) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        let empty_account = create_account(app, &format!("empty-{}", fx.tag)).await;
        let (empty_task, _) = create_task(app, empty_account, format!("{}/empty", fx.root()), None).await;
        set_listing(&fx.storage, vec![sfile("71", "one.mkv", 100*1024*1024, "obs71"), sfile("72", "two.mkv", 100*1024*1024, "obs72")]);
        app.engine.run_scoped_full(task, "", vane_library_adapter::RunOptions::default()).await.unwrap();
        let (code, server) = admin_call(app.clone(), "POST", "/api/v1/media-servers", Some(TOKEN), Some(json!({
            "name":format!("observe-{}", fx.tag),"server_kind":"EMBY","upstream_url":"http://127.0.0.1:1",
            "api_key":"METRIC-SECRET-KEY","route_host":format!("{}.test",fx.tag)
        }))).await;
        assert_eq!(code, 201, "{server}");
        let server_id = server["id"].as_str().unwrap().parse::<uuid::Uuid>().unwrap();
        assert_eq!(admin_call(app.clone(), "PUT", &format!("/api/v1/sync-tasks/{task}/servers"), Some(TOKEN), Some(json!([{"media_server_id":server_id,"library_id":"lib"}]))).await.0, 200);
        prewarm::configure(&pool, task, &vane_media::prewarm::PrewarmPolicy::default(), true, None).await.unwrap();
        for file in vane_db::repos::media_files::list_live(&pool, task).await.unwrap() {
            prewarm::enqueue_new(&pool, task, file.id().as_uuid()).await.unwrap();
        }
        sqlx::query("UPDATE task_prewarm SET manual_requested=TRUE,state=$2 WHERE task_id=$1")
            .bind(task.as_uuid()).bind(json!({"status":"WAITING","checked":7,"warmed":3,"failed":1,"message":"METRIC-SECRET-ERROR","started_at":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap()})).execute(&pool).await.unwrap();
        sqlx::query("UPDATE prewarm_targets SET created_at=NOW()-INTERVAL '30 minutes' WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        events::save_cookie(&pool, account, b"METRIC-SECRET-COOKIE").await.unwrap();
        let source = events::source(&pool, account).await.unwrap().unwrap();
        events::poll_failed(&pool, account, source.generation, EventIssue::Auth).await.unwrap();
        sqlx::query("UPDATE account_event_sources SET coverage_checked_at=NOW()-INTERVAL '25 hours' WHERE account_id=$1")
            .bind(account.as_uuid()).execute(&pool).await.unwrap();
        // The scheduler pass marks gaps even though this source was auth-disabled.
        app.events.tick(app).await.unwrap();
        for (file, pending, review) in [("1",true,false),("2",false,true),("3",false,false)] {
            sqlx::query("INSERT INTO task_event_jobs(task_id,file_id,hint,pending,needs_review,pending_since) VALUES($1,$2,$3,$4,$5,NOW()-INTERVAL '30 minutes')")
                .bind(task.as_uuid()).bind(file).bind(json!({"name":"METRIC-SECRET-PATH"})).bind(pending).bind(review).execute(&pool).await.unwrap();
        }
        let response = vane_server::admin::router(app.clone()).oneshot(http::Request::builder().uri("/metrics").body(axum::body::Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), 401);
        let body = scrape(app.clone()).await;
        for (metric, value) in [
            (format!("vane_event_queue{{task=\"{task}\",status=\"pending\"}}"), 1.0),
            (format!("vane_event_queue{{task=\"{task}\",status=\"needs_review\"}}"), 1.0),
            (format!("vane_event_queue{{task=\"{empty_task}\",status=\"pending\"}}"), 0.0),
            (format!("vane_event_oldest_pending_seconds{{task=\"{empty_task}\"}}"), 0.0),
            (format!("vane_event_source_enabled{{account=\"{account}\"}}"), 0.0),
            (format!("vane_event_source_coverage_gap{{account=\"{account}\"}}"), 1.0),
            (format!("vane_event_source_issue{{account=\"{account}\",issue=\"AUTH_REQUIRED\"}}"), 1.0),
            (format!("vane_event_source_issue{{account=\"{account}\",issue=\"NONE\"}}"), 0.0),
            (format!("vane_event_source_last_success_timestamp_seconds{{account=\"{account}\"}}"), 0.0),
            (format!("vane_prewarm_state{{task=\"{task}\",state=\"WAITING\"}}"), 1.0),
            (format!("vane_prewarm_state{{task=\"{task}\",state=\"ERROR\"}}"), 0.0),
            (format!("vane_prewarm_enabled{{task=\"{task}\",mode=\"scheduled\"}}"), 0.0),
            (format!("vane_prewarm_enabled{{task=\"{task}\",mode=\"automatic\"}}"), 1.0),
            (format!("vane_prewarm_manual_requested{{task=\"{task}\"}}"), 1.0),
            (format!("vane_prewarm_automatic_pending{{task=\"{task}\"}}"), 2.0),
            (format!("vane_prewarm_items{{task=\"{task}\",result=\"warmed\"}}"), 3.0),
        ] { assert_eq!(sample(&body, &metric), value, "{metric}"); }
        for metric in [format!("vane_event_oldest_pending_seconds{{task=\"{task}\"}}"),format!("vane_prewarm_oldest_automatic_seconds{{task=\"{task}\"}}") ] {
            assert!((1800.0..1830.0).contains(&sample(&body, &metric)), "{metric}");
        }
        assert!(!body.contains("METRIC-SECRET"));
        // Unknown persisted values cannot inject arbitrary metric labels or hide other gauges.
        sqlx::query("UPDATE account_event_sources SET issue_code=$2 WHERE account_id=$1")
            .bind(account.as_uuid()).bind("METRIC-SECRET-UNKNOWN").execute(&pool).await.unwrap();
        sqlx::query("UPDATE task_prewarm SET state=$2 WHERE task_id=$1")
            .bind(task.as_uuid()).bind(json!({"status":"METRIC-SECRET-UNKNOWN"})).execute(&pool).await.unwrap();
        let body = scrape(app.clone()).await;
        assert_eq!(sample(&body, &format!("vane_event_source_issue{{account=\"{account}\",issue=\"UNKNOWN\"}}")), 1.0);
        assert_eq!(sample(&body, &format!("vane_prewarm_state{{task=\"{task}\",state=\"UNKNOWN\"}}")), 1.0);
        assert!(!body.contains("METRIC-SECRET"));
        sqlx::query("DELETE FROM task_event_jobs WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        prewarm::configure(&pool, task, &vane_media::prewarm::PrewarmPolicy::default(), false, None).await.unwrap();
        events::save_cookie(&pool, account, b"replaced").await.unwrap();
        let source = events::source(&pool, account).await.unwrap().unwrap();
        events::commit_snapshot(&pool, account, source.generation, &json!([]), &[]).await.unwrap();
        events::acknowledge_gap(&pool, account).await.unwrap();
        let body = scrape(app.clone()).await;
        assert_eq!(sample(&body, &format!("vane_event_queue{{task=\"{task}\",status=\"needs_review\"}}")), 0.0);
        assert_eq!(sample(&body, &format!("vane_event_oldest_pending_seconds{{task=\"{task}\"}}")), 0.0);
        assert_eq!(sample(&body, &format!("vane_event_source_enabled{{account=\"{account}\"}}")), 1.0);
        assert_eq!(sample(&body, &format!("vane_event_source_coverage_gap{{account=\"{account}\"}}")), 0.0);
        assert_eq!(sample(&body, &format!("vane_event_source_issue{{account=\"{account}\",issue=\"NONE\"}}")), 1.0);
        assert!(sample(&body, &format!("vane_event_source_last_success_timestamp_seconds{{account=\"{account}\"}}")) > 0.0);
        assert_eq!(sample(&body, &format!("vane_prewarm_state{{task=\"{task}\",state=\"IDLE\"}}")), 1.0);
        assert_eq!(sample(&body, &format!("vane_prewarm_automatic_pending{{task=\"{task}\"}}")), 0.0);
        assert_eq!(sample(&body, &format!("vane_prewarm_oldest_automatic_seconds{{task=\"{task}\"}}")), 0.0);
    }).await;
}
