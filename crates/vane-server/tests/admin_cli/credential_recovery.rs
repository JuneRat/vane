use super::*;

const PREPARATION: &str = "019ea40d-5810-7000-8000-000000000002";
const ACTION: &str = "supersede_by_reauthorization";

#[tokio::test]
async fn credential_phases_send_exact_explicit_confirmations_and_preserve_receipts() {
    let server = MockServer::start().await;
    let hash = "a".repeat(64);
    for phase in ["prepare", "copy", "complete", "settle"] {
        let mut body = json!({"epoch":ID,"evidence_hash":hash,"action":ACTION,"acknowledge_current_state":true});
        let mut args = vec!["admin", "recovery", "credentials", phase, ID];
        if phase == "settle" {
            body["preparation_id"] = json!(PREPARATION);
            args.push(PREPARATION);
        }
        args.extend([ID, hash.as_str(), ACTION]);
        let receipt =
            json!({"receipt_hash":hash,"phase":phase,"historical_version":"90071992547409931234"});
        Mock::given(method("POST"))
            .and(path(format!("/api/v1/recovery/credentials/{ID}/{phase}")))
            .and(header("Authorization", format!("Bearer {TOKEN}")))
            .and(body_json(body))
            .respond_with(ResponseTemplate::new(200).set_body_json(&receipt))
            .expect(1)
            .mount(&server)
            .await;
        let output = invoke(&args, Some(&server), Some(TOKEN)).await;
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            receipt
        );
        assert!(output.stderr.is_empty());
    }
    for phase in ["copy-review", "settlement-review"] {
        let mut args = vec!["admin", "recovery", "credentials", phase, ID];
        let mut mock = Mock::given(method("POST"))
            .and(path(format!("/api/v1/recovery/credentials/{ID}/{phase}")));
        if phase == "settlement-review" {
            args.push(PREPARATION);
            mock = mock.and(body_json(json!({"preparation_id":PREPARATION})));
        }
        mock.respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"review":{},"evidence_hash":hash})),
        )
        .expect(1)
        .mount(&server)
        .await;
        assert!(
            invoke(&args, Some(&server), Some(TOKEN))
                .await
                .status
                .success()
        );
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 6);
}

#[tokio::test]
async fn credential_mutations_reject_missing_invalid_and_path_arguments_before_http() {
    let server = MockServer::start().await;
    let hash = "a".repeat(64);
    let nil = "00000000-0000-0000-0000-000000000000";
    for args in [
        vec!["prepare", ID, ID, &hash],
        vec!["copy", ID, ID, &hash, "delete"],
        vec!["complete", nil, ID, &hash, ACTION],
        vec!["prepare", ID, nil, &hash, ACTION],
        vec!["copy", ID, ID, "bad-hash", ACTION],
        vec!["settle", ID, nil, ID, &hash, ACTION],
        vec!["settlement-review", ID, "/data/private.pending"],
        vec!["copy-review", ID, "extra"],
        vec!["prepare", ID, ID, &hash, ACTION, "/data/archive"],
    ] {
        let mut full = vec!["admin", "recovery", "credentials"];
        full.extend(args);
        let output = invoke(&full, Some(&server), Some(TOKEN)).await;
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8(output.stderr).unwrap().contains(TOKEN));
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn credential_phase_timeout_and_conflict_never_retry_or_leak_remote_messages() {
    for delayed in [false, true] {
        let server = MockServer::start().await;
        let response = ResponseTemplate::new(if delayed { 200 } else { 409 })
            .set_body_json(json!({"error":{"message":TOKEN},"receipt_hash":"a".repeat(64)}));
        Mock::given(method("POST"))
            .respond_with(if delayed {
                response.set_delay(Duration::from_secs(2))
            } else {
                response
            })
            .expect(1)
            .mount(&server)
            .await;
        let output = invoke(
            &[
                "admin",
                "--timeout-secs",
                "1",
                "recovery",
                "credentials",
                "copy",
                ID,
                ID,
                &"a".repeat(64),
                ACTION,
            ],
            Some(&server),
            Some(TOKEN),
        )
        .await;
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8(output.stderr).unwrap().contains(TOKEN));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}
