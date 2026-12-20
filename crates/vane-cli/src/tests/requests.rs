use super::*;
use uuid::Uuid;

const TASK: &str = "019ea40d-5810-7000-8000-000000000002";

fn detail(state: &str, run: Value) -> Value {
    json!({"request":{"request_id":ID,"task_id":TASK,"run_id":ID,"state":state,
        "directory_id":"9223372036854775800","cancel_requested":false},
        "run":run,"observation":null})
}

fn request_wait(poll: Duration, duration: Duration) -> AdminCommand {
    AdminCommand::Wait {
        request: Box::new(Request::get(format!(
            "api/v1/sync-tasks/{TASK}/library-requests/{ID}"
        ))),
        target: WaitTarget::Library {
            task: TASK.parse().unwrap(),
            id: ID.parse().unwrap(),
        },
        poll,
        wait: duration,
    }
}

#[test]
fn durable_commands_require_task_scope_and_preserve_pagination() {
    let invocation = parse(&["requests", "list", "--task", TASK, "--after", ID]);
    assert_eq!(
        request(&invocation).path,
        format!("api/v1/sync-tasks/{TASK}/library-requests")
    );
    assert_eq!(
        request(&invocation).query,
        vec![("newest_first", "true".into()), ("after", ID.into())]
    );
    for (action, verb, suffix) in [
        ("show", Method::GET, ""),
        ("cancel", Method::POST, "/cancel"),
    ] {
        let invocation = parse(&["requests", action, ID, "--task", TASK]);
        let req = request(&invocation);
        assert_eq!(req.method, verb);
        assert_eq!(
            req.path,
            format!("api/v1/sync-tasks/{TASK}/library-requests/{ID}{suffix}")
        );
        assert!(req.body.is_none());
    }
    let invocation = parse(&[
        "requests",
        "wait",
        ID,
        "--task",
        TASK,
        "--poll-secs",
        "60",
        "--wait-secs",
        "86400",
    ]);
    assert!(
        matches!(invocation.command, AdminCommand::Wait { poll, wait, .. }
        if poll == Duration::from_secs(60) && wait == Duration::from_secs(86400))
    );
    for args in [
        vec!["requests", "list"],
        vec!["requests", "show", ID],
        vec!["requests", "cancel", ID],
        vec!["requests", "wait", ID],
        vec!["requests", "list", "--task", TASK, "--task", TASK],
        vec![
            "requests", "list", "--task", TASK, "--after", ID, "--after", ID,
        ],
        vec!["requests", "list", "--task", TOKEN],
        vec!["requests", "list", "--task", TASK, "--after", TOKEN],
        vec!["requests", "list", "--task", TASK, "--limit", "200"],
        vec!["requests", "show", ID, "--task", TASK, "--after", ID],
        vec!["requests", "cancel", ID, "--task", TASK, "--wait-secs", "1"],
        vec!["requests", "wait", ID, "--task", TASK, "--poll-secs", "0"],
        vec!["requests", "wait", ID, "--task", TASK, "--poll-secs", "61"],
        vec!["requests", "wait", ID, "--task", TASK, "--wait-secs", "0"],
        vec![
            "requests",
            "wait",
            ID,
            "--task",
            TASK,
            "--wait-secs",
            "86401",
        ],
        vec![
            "requests",
            "wait",
            ID,
            "--task",
            TASK,
            "--wait-secs",
            "1",
            "--wait-secs",
            "2",
        ],
        vec![
            "requests",
            "wait",
            ID,
            "--task",
            TASK,
            "--poll-secs",
            "1",
            "--poll-secs",
            "2",
        ],
        vec!["requests", "retry", ID, "--task", TASK],
    ] {
        let error = Invocation::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
            .err()
            .unwrap();
        assert!(!error.to_string().contains(TOKEN));
    }
}

#[test]
fn idempotency_key_is_validated_by_the_domain_and_transmitted_unchanged() {
    for key in ["nas:2026-12-08T10:00Z", &"!".repeat(128)] {
        let invocation = parse(&[
            "tasks",
            "run",
            TASK,
            "--mode",
            "INCREMENTAL",
            "--idempotency-key",
            key,
        ]);
        assert_eq!(
            request(&invocation).body,
            Some(json!({"mode":"INCREMENTAL","force":false,"idempotency_key":key}))
        );
    }
    for key in [
        "",
        "has space",
        "换键",
        "line\nbreak",
        "\u{7f}",
        &"a".repeat(129),
    ] {
        let args = [
            "tasks",
            "run",
            TASK,
            "--mode",
            "INCREMENTAL",
            "--idempotency-key",
            key,
        ];
        assert!(Invocation::parse(&args.map(String::from)).is_err());
    }
    for tail in [
        vec!["--idempotency-key"],
        vec!["--idempotency-key", "a", "--idempotency-key", "b"],
    ] {
        let mut args = vec!["tasks", "run", TASK, "--mode", "INCREMENTAL"];
        args.extend(tail);
        assert!(
            Invocation::parse(&args.into_iter().map(String::from).collect::<Vec<_>>()).is_err()
        );
    }
    assert!(
        Invocation::parse(
            &[
                "tasks",
                "run",
                TASK,
                "--mode",
                "FULL",
                "--directory",
                "a\\b"
            ]
            .map(String::from)
        )
        .is_err()
    );
}

#[tokio::test]
async fn wait_uses_request_state_before_allocation_and_after_run_completion() {
    let server = MockServer::start().await;
    let calls = AtomicUsize::new(0);
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/v1/sync-tasks/{TASK}/library-requests/{ID}"
        )))
        .respond_with(move |_: &wiremock::Request| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let run = json!({"id":ID,"task_id":TASK,"status":"COMPLETED"});
            let value = match call {
                0 => detail("waiting", Value::Null),
                1 => detail("running", run),
                _ => detail("succeeded", run),
            };
            ResponseTemplate::new(200).set_body_json(value)
        })
        .expect(3)
        .mount(&server)
        .await;
    let output = client(&server)
        .execute(&request_wait(
            Duration::from_millis(1),
            Duration::from_secs(2),
        ))
        .await
        .unwrap();
    assert!(output.failure.is_none());
    assert_eq!(output.value.unwrap()["request"]["state"], "succeeded");
}

#[tokio::test]
async fn wait_rejects_misrouted_identities_and_unknown_or_malformed_states() {
    let good = detail("succeeded", Value::Null);
    let mut cases = Vec::new();
    for field in ["task_id", "request_id", "run_id"] {
        let mut bad = good.clone();
        bad["request"][field] = json!(Uuid::nil());
        cases.push(bad);
    }
    for state in [json!(TOKEN), json!(null), json!(42)] {
        let mut bad = good.clone();
        bad["request"]["state"] = state;
        cases.push(bad);
    }
    cases.extend([
        detail("succeeded", json!({"id":TASK,"task_id":TASK})),
        detail("succeeded", json!({"id":ID,"task_id":ID})),
        detail("succeeded", json!({"id":ID})),
        detail("succeeded", json!([])),
        json!({"request":good["request"]}),
        json!({"state":"succeeded"}),
    ]);
    for bad in cases {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(bad))
            .expect(1)
            .mount(&server)
            .await;
        let error = client(&server)
            .execute(&request_wait(
                Duration::from_millis(1),
                Duration::from_secs(2),
            ))
            .await
            .err()
            .unwrap();
        assert!(matches!(error, AdminError::LibraryRequest));
        assert!(!error.to_string().contains(TOKEN));
    }
}

#[tokio::test]
async fn wait_deadline_retains_redacted_snapshot_without_cancelling() {
    for delayed in [false, true] {
        let server = MockServer::start().await;
        let calls = AtomicUsize::new(0);
        Mock::given(method("GET"))
            .respond_with(move |_: &wiremock::Request| {
                let mut value = detail("waiting", Value::Null);
                value["request"]["issue"] = json!("disabled");
                value["request"]["cancel_requested"] = json!(true);
                value["token"] = json!(TOKEN);
                let mut response = ResponseTemplate::new(200).set_body_json(value);
                if delayed && calls.fetch_add(1, Ordering::SeqCst) > 0 {
                    response = response.set_delay(Duration::from_secs(2));
                }
                response
            })
            .expect(if delayed { 2 } else { 1 })
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(202))
            .expect(0)
            .mount(&server)
            .await;
        let poll = if delayed {
            Duration::from_millis(1)
        } else {
            Duration::from_secs(1)
        };
        let output = client(&server)
            .execute(&request_wait(poll, Duration::from_millis(200)))
            .await
            .unwrap();
        assert!(matches!(output.failure, Some(WaitFailure::RequestTimeout)));
        let value = output.value.unwrap();
        assert_eq!(value["request"]["state"], "waiting");
        assert_eq!(value["request"]["cancel_requested"], true);
        assert_eq!(value["token"], "[REDACTED]");
    }
}

#[tokio::test]
async fn wait_deadline_before_first_snapshot_has_no_output() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(detail("succeeded", Value::Null))
                .set_delay(Duration::from_secs(2)),
        )
        .expect(1)
        .mount(&server)
        .await;
    let output = client(&server)
        .execute(&request_wait(
            Duration::from_secs(1),
            Duration::from_millis(100),
        ))
        .await
        .unwrap();
    assert!(matches!(output.failure, Some(WaitFailure::RequestTimeout)));
    assert!(output.value.is_none());
}

#[tokio::test]
async fn polling_http_failure_does_not_report_a_stale_snapshot_or_retry() {
    let server = MockServer::start().await;
    let calls = AtomicUsize::new(0);
    Mock::given(method("GET"))
        .respond_with(move |_: &wiremock::Request| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                ResponseTemplate::new(200).set_body_json(detail("waiting", Value::Null))
            } else {
                ResponseTemplate::new(401)
                    .set_body_json(json!({"error":{"code":"unauthorized","message":TOKEN}}))
            }
        })
        .expect(2)
        .mount(&server)
        .await;
    let error = client(&server)
        .execute(&request_wait(
            Duration::from_millis(1),
            Duration::from_secs(2),
        ))
        .await
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "admin HTTP 401 (unauthorized)");
}

#[test]
fn retry_requires_an_explicit_key_and_cannot_change_target_or_options() {
    let invocation = parse(&[
        "requests",
        "retry",
        ID,
        "--task",
        TASK,
        "--idempotency-key",
        "new-operation",
    ]);
    let req = request(&invocation);
    assert_eq!(req.method, Method::POST);
    assert_eq!(
        req.path,
        format!("api/v1/sync-tasks/{TASK}/library-requests/{ID}/retry")
    );
    assert_eq!(req.body, Some(json!({"key":"new-operation"})));
    for args in [
        vec!["requests", "retry", ID, "--task", TASK],
        vec![
            "requests",
            "retry",
            ID,
            "--task",
            TASK,
            "--idempotency-key",
            "bad key",
        ],
        vec![
            "requests",
            "retry",
            ID,
            "--task",
            TASK,
            "--idempotency-key",
            "new",
            "--directory",
            "Other",
        ],
        vec![
            "requests",
            "retry",
            ID,
            "--task",
            TASK,
            "--idempotency-key",
            "new",
            "--force",
        ],
    ] {
        assert!(
            Invocation::parse(&args.into_iter().map(str::to_owned).collect::<Vec<_>>()).is_err()
        );
    }
}
