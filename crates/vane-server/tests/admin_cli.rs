//! The actual binary must manage a remote API without server bootstrap or secrets
//! in arguments/output. All HTTP endpoints here are offline mocks.

use std::{
    process::{Command, Output},
    time::Duration,
};

use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

#[path = "admin_cli/credential_recovery.rs"]
mod credential_recovery;
#[path = "admin_cli/requests.rs"]
mod requests;

const ID: &str = "019ea40d-5810-7000-8000-000000000001";
const TOKEN: &str = "private-admin-token-for-subprocess-test";

#[allow(clippy::unwrap_used)] // Test-only subprocess setup, outside a #[test] body.
async fn invoke(args: &[&str], server: Option<&MockServer>, token: Option<&str>) -> Output {
    let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let url = server.map(MockServer::uri);
    let token = token.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_vane"));
        command
            .env_clear()
            .args(args)
            .env("VANE_CONFIG", "/does/not/exist/vane-admin-test.toml")
            .env("VANE_DATABASE_URL", "invalid-server-bootstrap")
            .env("VANE_MASTER_KEY", "invalid-server-bootstrap")
            .env("VANE_DATA_DIR", "/does/not/exist/vane-admin-test")
            .env("VANE_OPEN115_APP_ID", "not-an-integer");
        if let Some(url) = url {
            command.env("VANE_ADMIN_URL", url);
        }
        if let Some(token) = token {
            command.env("VANE_ADMIN_TOKEN", token);
        }
        command.output().unwrap()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn admin_help_needs_no_token_or_server_configuration() {
    for args in [
        vec!["admin"],
        vec!["admin", "help"],
        vec!["admin", "--help"],
    ] {
        let output = invoke(&args, None, None).await;
        assert!(output.status.success());
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains("runs wait")
        );
        assert!(output.stderr.is_empty());
    }
}

#[tokio::test]
async fn missing_token_and_malformed_arguments_fail_before_any_request() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let output = invoke(&["admin", "overview"], Some(&server), None).await;
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("VANE_ADMIN_TOKEN")
    );
    for args in [
        vec!["admin", "--admin-token", TOKEN, "overview"],
        vec!["admin", "tasks", "run", ID, "--mode", "FULL"],
        vec!["admin", "tasks", "show", TOKEN],
    ] {
        let output = invoke(&args, Some(&server), Some(TOKEN)).await;
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8(output.stderr).unwrap().contains(TOKEN));
    }
}

#[tokio::test]
async fn json_output_and_prefix_override_work_without_database_or_key() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/vane/api/v1/playback-stats"))
        .and(header("Authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "scope":"process_lifetime", "items":[{"server_id":ID,"redirects":"18446744073709551615"}]
        }))).expect(1).mount(&server).await;
    let url = format!("{}/vane", server.uri());
    let output = invoke(
        &["admin", "--url", &url, "playback-stats"],
        None,
        Some(TOKEN),
    )
    .await;
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["items"][0]["redirects"], "18446744073709551615");
    assert!(output.stderr.is_empty());
}

#[tokio::test]
async fn recovery_admit_accepts_no_content_without_retrying_or_bootstrapping() {
    let server = MockServer::start().await;
    let hash = "a".repeat(64);
    Mock::given(method("POST"))
        .and(path("/api/v1/recovery/admit"))
        .and(header("Authorization", format!("Bearer {TOKEN}")))
        .and(body_json(json!({
            "epoch":ID,"evidence_hash":hash,"acknowledge_current_state":true
        })))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    let output = invoke(
        &["admin", "recovery", "admit", ID, &hash],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        Value::Null
    );
    assert!(output.stderr.is_empty());
}

#[tokio::test]
async fn unexpected_empty_success_responses_still_fail_without_retrying() {
    let hash = "a".repeat(64);
    for (status, route, args) in [
        (204, "/api/v1/recovery", vec!["admin", "recovery", "status"]),
        (
            204,
            "/api/v1/recovery/review",
            vec!["admin", "recovery", "review"],
        ),
        (
            200,
            "/api/v1/recovery/admit",
            vec!["admin", "recovery", "admit", ID, &hash],
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(path(route))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&server)
            .await;
        let output = invoke(&args, Some(&server), Some(TOKEN)).await;
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim(),
            "invalid admin JSON response"
        );
    }
}

#[tokio::test]
async fn recovery_admit_rejections_remain_errors_and_redact_remote_content() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/recovery/admit"))
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({
            "error":{"code":"recovery_review_required","message":TOKEN}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let hash = "a".repeat(64);
    let output = invoke(
        &["admin", "recovery", "admit", ID, &hash],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.starts_with("admin HTTP 409"));
    assert!(!error.contains(TOKEN));
}

#[tokio::test]
async fn full_scan_returns_acceptance_and_keeps_explicit_unicode_directory() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!("/api/v1/sync-tasks/{ID}/run")))
        .and(header("Authorization", format!("Bearer {TOKEN}")))
        .and(body_json(
            json!({"mode":"FULL","directory":"电视剧/新剧","force":true}),
        ))
        .respond_with(
            ResponseTemplate::new(202)
                .set_body_json(json!({"state":"waiting","request_id":ID,"run_id":ID,"manual":{"mode":"FULL","force":true}})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let output = invoke(
        &[
            "admin",
            "tasks",
            "run",
            ID,
            "--mode",
            "FULL",
            "--directory",
            "电视剧/新剧",
            "--force",
        ],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["run_id"],
        ID
    );
    assert!(output.stderr.is_empty());
}

#[tokio::test]
async fn wait_exit_codes_distinguish_completed_failed_and_timed_out() {
    for (status, code) in [
        ("COMPLETED", 0),
        ("ABORTED_ERROR", 1),
        ("DELETE_FROZEN", 1),
        ("CANCELLED", 1),
        ("PAUSED_COOLDOWN", 1),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/sync-runs/{ID}")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id":ID,"status":status})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let output = invoke(
            &[
                "admin",
                "runs",
                "wait",
                ID,
                "--wait-secs",
                "1",
                "--poll-secs",
                "2",
            ],
            Some(&server),
            Some(TOKEN),
        )
        .await;
        assert_eq!(output.status.code(), Some(code));
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap()["status"],
            status
        );
        if status == "PAUSED_COOLDOWN" {
            assert!(
                String::from_utf8(output.stderr)
                    .unwrap()
                    .contains("wait timed out")
            );
        } else if code == 0 {
            assert!(output.stderr.is_empty());
        } else {
            assert!(String::from_utf8(output.stderr).unwrap().contains(status));
        }
    }
}

#[tokio::test]
async fn server_errors_redirects_and_timeouts_never_print_remote_secrets() {
    for (status, timeout) in [(401, false), (307, false), (202, true)] {
        let server = MockServer::start().await;
        let mut response = ResponseTemplate::new(status)
            .insert_header(
                "Location",
                format!("http://localhost/private?token={TOKEN}"),
            )
            .set_body_json(json!({"error":{"code":TOKEN,"message":TOKEN}}));
        if timeout {
            response = response.set_delay(Duration::from_secs(2));
        }
        Mock::given(method("POST"))
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
        let output = invoke(
            &["admin", "--timeout-secs", "1", "runs", "cancel", ID],
            Some(&server),
            Some(TOKEN),
        )
        .await;
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(!error.contains(TOKEN));
        assert!(!error.contains("private?"));
        assert!(!error.contains(&server.uri()));
    }
}

#[tokio::test]
async fn credential_journal_cli_uses_the_review_api_without_replaying_or_bootstrapping() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/recovery/credentials"))
        .and(header("Authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"epoch":ID,"accounts":[ID]})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST")).and(path(format!("/api/v1/recovery/credentials/{ID}/review")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"review":{"epoch":ID,"account_id":ID,"authorization_evidence":{"user_id":"90071992547409931234"},"observation":{"sources":[{"expected_version":"9007199254740993"}]}},"evidence_hash":"a".repeat(64)}))).expect(1).mount(&server).await;
    let list = invoke(
        &["admin", "recovery", "credentials", "list"],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert!(list.status.success());
    let review = invoke(
        &["admin", "recovery", "credentials", "review", ID],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert!(review.status.success());
    let text = String::from_utf8(review.stdout).unwrap();
    assert!(text.contains("90071992547409931234"));
    assert!(text.contains("9007199254740993"));
    assert!(!text.contains(TOKEN));
    let invalid = invoke(
        &[
            "admin",
            "recovery",
            "credentials",
            "review",
            "/data/account.pending",
        ],
        Some(&server),
        Some(TOKEN),
    )
    .await;
    assert!(!invalid.status.success());
    server.verify().await;
}
