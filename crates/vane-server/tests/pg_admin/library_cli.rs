//! Actual CLI -> admin HTTP -> PostgreSQL -> library dispatch, with offline cloud.
use super::*;
use serde_json::{Value, json};
use std::process::{Command, Output};

async fn cli(base: &str, args: &[&str]) -> Output {
    let base = base.to_owned();
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_vane"))
            .env_clear()
            .env("VANE_ADMIN_URL", base)
            .env("VANE_ADMIN_TOKEN", TOKEN)
            .arg("admin")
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
async fn cli_request_submission_replay_wait_cancel_and_materialization() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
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
        sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let task_id = task.to_string();
        let submit = [
            "tasks",
            "run",
            &task_id,
            "--mode",
            "FULL",
            "--directory",
            "/",
            "--idempotency-key",
            "cli-disabled",
        ];
        let accepted = output(cli(&base, &submit).await, 0);
        let id: Uuid = accepted["request_id"].as_str().unwrap().parse().unwrap();
        let request_id = id.to_string();
        assert_eq!(
            output(cli(&base, &submit).await, 0)["request_id"],
            request_id
        );
        dispatch_for_test(&fx.app, id).await.unwrap();
        let show = output(
            cli(
                &base,
                &["requests", "show", &request_id, "--task", &task_id],
            )
            .await,
            0,
        );
        assert!(show["run"].is_null());
        assert_eq!(show["request"]["issue"], "disabled");
        let page = output(
            cli(&base, &["requests", "list", "--task", &task_id]).await,
            0,
        );
        assert_eq!(page["items"][0]["request_id"], request_id);
        let page = output(
            cli(
                &base,
                &[
                    "requests",
                    "list",
                    "--task",
                    &task_id,
                    "--after",
                    &request_id,
                ],
            )
            .await,
            0,
        );
        assert_eq!(page["items"], json!([]));

        let waiting = output(
            cli(
                &base,
                &[
                    "requests",
                    "wait",
                    &request_id,
                    "--task",
                    &task_id,
                    "--wait-secs",
                    "1",
                ],
            )
            .await,
            6,
        );
        assert_eq!(waiting["request"]["state"], "waiting");
        assert!(
            !PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .cancelled()
        );
        let mut changed = submit.to_vec();
        changed.push("--force");
        let conflict = cli(&base, &changed).await;
        assert_eq!(conflict.status.code(), Some(1));
        assert!(
            String::from_utf8(conflict.stderr)
                .unwrap()
                .contains("idempotency_conflict")
        );

        let cancelled = output(
            cli(
                &base,
                &["requests", "cancel", &request_id, "--task", &task_id],
            )
            .await,
            0,
        );
        assert_eq!(cancelled["cancel_requested"], true);
        wait_state(&fx.app, id, State::Cancelled).await;
        let result = output(
            cli(
                &base,
                &["requests", "wait", &request_id, "--task", &task_id],
            )
            .await,
            4,
        );
        assert!(result["run"].is_null());
        assert_eq!(result["request"]["state"], "cancelled");
        assert_eq!(output(cli(&base, &submit).await, 0)["state"], "cancelled");
        let wrong_task = cli(
            &base,
            &[
                "requests",
                "show",
                &request_id,
                "--task",
                &Uuid::nil().to_string(),
            ],
        )
        .await;
        assert_eq!(wrong_task.status.code(), Some(1));
        assert!(wrong_task.stdout.is_empty());

        let forced = [
            "tasks",
            "run",
            &task_id,
            "--mode",
            "FULL",
            "--directory",
            "/",
            "--force",
            "--idempotency-key",
            "cli-forced",
        ];
        let accepted = output(cli(&base, &forced).await, 0);
        let id: Uuid = accepted["request_id"].as_str().unwrap().parse().unwrap();
        wait_state(&fx.app, id, State::Succeeded).await;
        let result = output(
            cli(
                &base,
                &["requests", "wait", &id.to_string(), "--task", &task_id],
            )
            .await,
            0,
        );
        assert_eq!(result["request"]["state"], "succeeded");
        assert_eq!(result["run"]["id"], id.to_string());
        assert_eq!(result["run"]["status"], "COMPLETED");
        assert_eq!(
            output(cli(&base, &forced).await, 0)["request_id"],
            id.to_string()
        );
        assert!(
            std::path::Path::new(&fx.root())
                .join("library/Movie/Movie.strm")
                .exists()
        );
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM library_requests WHERE task_id=$1")
                .bind(task.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 2);
        stop.send(()).unwrap();
        server.await.unwrap();
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
