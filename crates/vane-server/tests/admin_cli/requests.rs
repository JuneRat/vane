use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use wiremock::matchers::query_param;

use super::*;

const TASK: &str = "019ea40d-5810-7000-8000-000000000002";
const KEY: &str = "nas-scan-2026-12-08-001";

fn request(state: &str) -> Value {
    json!({"request_id":ID,"run_id":ID,"task_id":TASK,"state":state,
        "directory_id":"9223372036854775800","cancel_requested":false})
}

fn detail(state: &str, run: Value) -> Value {
    json!({"request":request(state),"run":run,"observation":null})
}

#[tokio::test]
async fn lost_receipt_retry_reuses_key_then_waits_for_request_settlement() {
    let server = MockServer::start().await;
    let saved = Arc::new(Mutex::new(None));
    let saved_for_mock = saved.clone();
    let writes = Arc::new(AtomicUsize::new(0));
    let writes_for_mock = writes.clone();
    Mock::given(method("POST"))
        .and(path(format!("/api/v1/sync-tasks/{TASK}/run")))
        .and(header("Authorization", format!("Bearer {TOKEN}")))
        .respond_with(move |incoming: &wiremock::Request| {
            let body: Value = incoming.body_json().unwrap();
            assert_eq!(body["idempotency_key"], KEY);
            let mut saved = saved_for_mock.lock().unwrap();
            if let Some(original) = saved.as_ref() {
                if original != &body {
                    return ResponseTemplate::new(409).set_body_json(json!({"error":{
                        "code":"idempotency_conflict","message":TOKEN}}));
                }
                return ResponseTemplate::new(202).set_body_json(request("waiting"));
            }
            *saved = Some(body);
            writes_for_mock.fetch_add(1, Ordering::SeqCst);
            // Persist acceptance before the client times out reading the receipt.
            ResponseTemplate::new(202)
                .set_body_json(request("waiting"))
                .set_delay(Duration::from_secs(2))
        })
        .expect(3)
        .mount(&server)
        .await;
    let submit = [
        "admin",
        "--timeout-secs",
        "1",
        "tasks",
        "run",
        TASK,
        "--mode",
        "INCREMENTAL",
        "--idempotency-key",
        KEY,
    ];
    let lost = invoke(&submit, Some(&server), Some(TOKEN)).await;
    assert_eq!(lost.status.code(), Some(1));
    assert!(lost.stdout.is_empty());
    let replay = invoke(&submit, Some(&server), Some(TOKEN)).await;
    assert_eq!(replay.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<Value>(&replay.stdout).unwrap()["request_id"],
        ID
    );
    let conflict = invoke(
        &[
            "admin",
            "tasks",
            "run",
            TASK,
            "--mode",
            "FULL",
            "--directory",
            "/",
            "--idempotency-key",
            KEY,
        ],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert_eq!(conflict.status.code(), Some(1));
    assert!(conflict.stdout.is_empty());
    let error = String::from_utf8(conflict.stderr).unwrap();
    assert!(error.contains("409 (idempotency_conflict)"));
    assert!(!error.contains(TOKEN));
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    assert_eq!(
        saved.lock().unwrap().as_ref().unwrap()["mode"],
        "INCREMENTAL"
    );

    let polls = AtomicUsize::new(0);
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/v1/sync-tasks/{TASK}/library-requests/{ID}"
        )))
        .respond_with(move |_: &wiremock::Request| {
            let call = polls.fetch_add(1, Ordering::SeqCst);
            let value = match call {
                0 => detail("waiting", Value::Null),
                1 => detail(
                    "running",
                    json!({"id":ID,"task_id":TASK,"status":"COMPLETED"}),
                ),
                _ => detail(
                    "succeeded",
                    json!({"id":ID,"task_id":TASK,"status":"COMPLETED"}),
                ),
            };
            ResponseTemplate::new(200).set_body_json(value)
        })
        .expect(3)
        .mount(&server)
        .await;
    let output = invoke(
        &[
            "admin",
            "requests",
            "wait",
            ID,
            "--task",
            TASK,
            "--poll-secs",
            "1",
            "--wait-secs",
            "10",
        ],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["request"]["state"], "succeeded");
    assert_eq!(value["request"]["directory_id"], "9223372036854775800");
    assert!(
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| !r.url.path().contains("/sync-runs/"))
    );
}

#[tokio::test]
async fn request_wait_exit_codes_separate_business_outcomes_and_deadline() {
    for (state, code) in [
        ("succeeded", 0),
        ("failed", 3),
        ("cancelled", 4),
        ("needs_review", 5),
        ("waiting", 6),
        ("running", 6),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/api/v1/sync-tasks/{TASK}/library-requests/{ID}"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(detail(state, Value::Null)))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(202))
            .expect(0)
            .mount(&server)
            .await;
        let output = invoke(
            &[
                "admin",
                "requests",
                "wait",
                ID,
                "--task",
                TASK,
                "--wait-secs",
                "1",
                "--poll-secs",
                "2",
            ],
            Some(&server),
            Some(TOKEN),
        )
        .await;
        assert_eq!(output.status.code(), Some(code), "{state}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["request"]["state"], state);
        assert_eq!(output.stderr.is_empty(), code == 0);
        if code == 6 {
            assert!(
                String::from_utf8(output.stderr)
                    .unwrap()
                    .contains("wait timed out")
            );
        }
    }
}

#[tokio::test]
async fn request_list_show_cancel_and_cancelled_wait_preserve_task_scope() {
    let server = MockServer::start().await;
    let base = format!("/api/v1/sync-tasks/{TASK}/library-requests");
    for cursor in [None, Some(ID)] {
        let mut mock = Mock::given(method("GET"))
            .and(path(&base))
            .and(query_param("newest_first", "true"));
        if let Some(cursor) = cursor {
            mock = mock.and(query_param("after", cursor));
        }
        mock.respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"items":[request("waiting")],"next_cursor":ID})),
        )
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
        let mut args = vec!["admin", "requests", "list", "--task", TASK];
        if let Some(cursor) = cursor {
            args.extend(["--after", cursor]);
        }
        let output = invoke(&args, Some(&server), Some(TOKEN)).await;
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap()["next_cursor"],
            ID
        );
    }
    Mock::given(method("GET"))
        .and(path(format!("{base}/{ID}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(detail("waiting", Value::Null)))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    let output = invoke(
        &["admin", "requests", "show", ID, "--task", TASK],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert_eq!(output.status.code(), Some(0));
    assert!(serde_json::from_slice::<Value>(&output.stdout).unwrap()["run"].is_null());
    let mut cancelled = request("waiting");
    cancelled["cancel_requested"] = json!(true);
    Mock::given(method("POST"))
        .and(path(format!("{base}/{ID}/cancel")))
        .and(header("Authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(202).set_body_json(cancelled))
        .expect(1)
        .mount(&server)
        .await;
    let output = invoke(
        &["admin", "requests", "cancel", ID, "--task", TASK],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["state"], "waiting");
    assert_eq!(value["cancel_requested"], true);
    Mock::given(method("GET"))
        .and(path(format!("{base}/{ID}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(detail("cancelled", Value::Null)))
        .expect(1)
        .mount(&server)
        .await;
    let output = invoke(
        &["admin", "requests", "wait", ID, "--task", TASK],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert_eq!(output.status.code(), Some(4));
}

#[tokio::test]
async fn malformed_request_response_and_http_errors_are_not_business_results() {
    for (status, body) in [
        (
            200,
            json!({"request":{"request_id":TASK,"task_id":TASK,"run_id":TASK,"state":"succeeded"},"run":null}),
        ),
        (200, detail(TOKEN, Value::Null)),
        (404, json!({"error":{"code":"not_found","message":TOKEN}})),
        (
            401,
            json!({"error":{"code":"unauthorized","message":TOKEN}}),
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .expect(1)
            .mount(&server)
            .await;
        let output = invoke(
            &["admin", "requests", "wait", ID, "--task", TASK],
            Some(&server),
            Some(TOKEN),
        )
        .await;
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8(output.stderr).unwrap().contains(TOKEN));
    }
    let server = MockServer::start().await;
    for args in [
        vec!["admin", "requests", "wait", ID],
        vec![
            "admin",
            "tasks",
            "run",
            TASK,
            "--mode",
            "INCREMENTAL",
            "--idempotency-key",
            "has space",
        ],
    ] {
        let output = invoke(&args, Some(&server), Some(TOKEN)).await;
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}
