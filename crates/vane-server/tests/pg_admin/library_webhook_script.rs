//! Actual NAS script process -> scoped HTTP -> PostgreSQL -> managed STRM.
use super::*;
use serde_json::{Value, json};
use std::process::{Command, Output};

async fn script(base: &str, token: &str, args: &[&str]) -> Output {
    let base = base.to_owned();
    let token = token.to_owned();
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    tokio::task::spawn_blocking(move || {
        Command::new("python3")
            .env_clear()
            .env("VANE_TRIGGER_URL", base)
            .env("VANE_LIBRARY_TOKEN", token)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../deploy/trigger_path.py"
            ))
            .args(args)
            .output()
            .unwrap()
    })
    .await
    .unwrap()
}

fn output(result: Output, code: i32) -> Value {
    assert_eq!(
        result.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[tokio::test]
#[ignore]
async fn webhook_script_replays_waits_cancels_and_preserves_credential_scope() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = vane_server::admin::router(fx.app.clone());
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let submit = [
            "submit",
            "--path",
            "Movie",
            "--idempotency-key",
            "saved-before-send",
        ];
        // Simulate a lost receipt by submitting again before dispatching.
        let first = output(script(&base, &token, &submit).await, 0);
        let replay = output(script(&base, &token, &submit).await, 0);
        assert_eq!(first, replay);
        let id: Uuid = first["request_id"].as_str().unwrap().parse().unwrap();
        let request_id = id.to_string();
        assert_eq!(first["task_id"], task.to_string());
        assert_eq!(first["state"], "waiting");
        assert_eq!(
            output(script(&base, &token, &["show", &request_id]).await, 0),
            first
        );
        assert!(
            sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(id))
                .await
                .unwrap()
                .is_none()
        );
        let timed_out = output(
            script(
                &base,
                &token,
                &[
                    "wait",
                    &request_id,
                    "--wait-secs",
                    "0.1",
                    "--poll-secs",
                    "0.1",
                ],
            )
            .await,
            6,
        );
        assert_eq!(timed_out["outcome"], "timed_out");
        assert!(
            !PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .cancelled()
        );

        let conflict = script(
            &base,
            &token,
            &[
                "submit",
                "--path",
                "Other",
                "--idempotency-key",
                "saved-before-send",
            ],
        )
        .await;
        assert_eq!(conflict.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(conflict.stderr).unwrap(),
            "request rejected: HTTP 409\n"
        );
        for wrong in [TOKEN, "old-shared-secret"] {
            let denied = script(&base, wrong, &["show", &request_id]).await;
            assert_eq!(denied.status.code(), Some(1));
            assert_eq!(
                String::from_utf8(denied.stderr).unwrap(),
                "request rejected: HTTP 401\n"
            );
        }
        let (_, other) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/sync-tasks/{task}/webhook-clients"),
            Some(TOKEN),
            Some(json!({"name":"other"})),
        )
        .await;
        let denied = script(
            &base,
            other["token"].as_str().unwrap(),
            &["show", &request_id],
        )
        .await;
        assert_eq!(denied.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(denied.stderr).unwrap(),
            "request rejected: HTTP 404\n"
        );
        let root = script(
            &base,
            &token,
            &["submit", "--path", "/", "--idempotency-key", "root-denied"],
        )
        .await;
        assert_eq!(root.status.code(), Some(1));
        assert!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .is_empty()
        );

        wait_state(&fx.app, id, State::Succeeded).await;
        assert_eq!(
            output(script(&base, &token, &["wait", &request_id]).await, 0)["state"],
            "succeeded"
        );
        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        assert_eq!(
            sync_runs::list_for_task(&pool, task, 10)
                .await
                .unwrap()
                .len(),
            1
        );

        let pending = output(
            script(
                &base,
                &token,
                &[
                    "submit",
                    "--path",
                    "Other",
                    "--idempotency-key",
                    "cancel-next",
                ],
            )
            .await,
            0,
        );
        let cancelled = pending["request_id"].as_str().unwrap();
        assert_eq!(
            output(script(&base, &token, &["cancel", cancelled]).await, 0)["cancel_requested"],
            true
        );
        wait_state(&fx.app, cancelled.parse().unwrap(), State::Cancelled).await;
        assert_eq!(
            output(script(&base, &token, &["wait", cancelled]).await, 4)["state"],
            "cancelled"
        );
        assert_eq!(
            output(
                script(
                    &base,
                    &token,
                    &[
                        "submit",
                        "--path",
                        "Other",
                        "--idempotency-key",
                        "cancel-next"
                    ]
                )
                .await,
                0
            )["state"],
            "cancelled"
        );

        stop.send(()).unwrap();
        server.await.unwrap();
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
