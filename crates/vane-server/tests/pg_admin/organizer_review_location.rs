//! Explicit location acceptance keeps every original uncertain write fact.
use super::*;
use vane_organizer::{ReviewMode, ReviewOptions};

fn options() -> ReviewOptions<'static> {
    ReviewOptions {
        mode: ReviewMode::CurrentLocation,
        directory: None,
    }
}
fn request(stored: &journal::StoredExecution) -> serde_json::Value {
    json!({"mode":"current_location","expected_revision":stored.revision,"expected_journal_hash":stored.journal.hash().unwrap()})
}
fn current_file(stored: &journal::StoredExecution) -> &str {
    match stored.journal.current().unwrap() {
        ExecutionCommand::MoveFile { file_id, .. }
        | ExecutionCommand::RenameFile { file_id, .. } => file_id,
        _ => panic!("fixture requires an unresolved file operation"),
    }
}
pub(super) struct Listener(tokio::task::JoinHandle<()>);
impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}
pub(super) async fn listen(fx: &Fixture) -> (Listener, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = vane_server::admin::router(fx.app.clone());
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (Listener(task), url)
}
pub(super) async fn post(
    base: &str,
    path: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    let response = reqwest::Client::new()
        .post(format!("{base}{path}"))
        .bearer_auth(TOKEN)
        .json(&body)
        .send()
        .await
        .unwrap();
    (response.status().as_u16(), response.json().await.unwrap())
}

#[tokio::test]
#[ignore]
async fn current_location_http_binds_confirmation_preserves_claims_and_survives_restart() {
    for step in [1, 2] {
        for receipt in [false, true] {
            event_cases::with_event_database(move |pool| async move {
                let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
                let (task, stored) = unknown(&fx, step, receipt).await;
                let provider = provider(&fx, &wire, Fault::None, 0, Arc::new(AtomicBool::new(false)), 0).await;
                let id = execution_id(&stored);
                journal::request_cancel(&pool, id).await.unwrap();
                let original = stored.journal.snapshot().clone();
                let claims = journal::claims(&pool, id).await.unwrap();
                let body = request(&stored);
                let path = format!("/api/v1/organizer/executions/{id}");
                let (listener, base) = listen(&fx).await;
                let rule = Uuid::parse_str(&original.rule_id).unwrap();
                for (domain, key) in [(LockDomain::Organizer, rule), (LockDomain::SyncRoots, Uuid::nil()), (LockDomain::SyncTask, task.id().as_uuid())] {
                    let guard = fx.app.locks.try_acquire(domain, key).await.unwrap().unwrap();
                    assert_eq!(post(&base, &format!("{path}/review"), body.clone()).await.1["error"]["code"], "organizer_busy");
                    guard.unlock().await.unwrap();
                }
                sqlx::query("UPDATE organizer_rules SET enabled=false,retired_at=now() WHERE id=$1").bind(rule).execute(&pool).await.unwrap();
                let planned = inspect(&fx, &stored, None).await;
                let (code, current) = post(&base, &format!("{path}/review"), body.clone()).await;
                assert_eq!(code, 200, "{current}");
                assert_eq!(current["review"]["version"], 2);
                assert_eq!(current["review"]["position"], "current_location");
                assert_ne!(current["review_hash"], planned.hash().unwrap());
                let mut close = body.clone();
                close["kind"] = json!("abandon_reviewed");
                close["expected_review_hash"] = json!(planned.hash().unwrap());
                assert_eq!(post(&base, &format!("{path}/disposition"), close.clone()).await.1["error"]["code"], "organizer_review_changed");
                close["expected_review_hash"] = current["review_hash"].clone();
                let mut wrong = close.clone();
                wrong.as_object_mut().unwrap().remove("mode");
                assert_eq!(post(&base, &format!("{path}/disposition"), wrong).await.1["error"]["code"], "organizer_review_changed");
                for mode in [json!("invalid"), json!(true)] {
                    let mut wrong = body.clone(); wrong["mode"] = mode;
                    assert_eq!(post(&base, &format!("{path}/review"), wrong).await.0, 400);
                }
                let mut wrong = body.clone(); wrong["directory_id"] = json!("900");
                assert_eq!(post(&base, &format!("{path}/review"), wrong).await.0, 400);
                let mut wrong = body.clone(); wrong["kind"] = json!("abandon_remaining");
                assert_eq!(post(&base, &format!("{path}/disposition"), wrong).await.0, 400);
                let mut world = stored.journal.expected(false).unwrap();
                let file_id = current_file(&stored);
                let file = world.get_mut(file_id).unwrap();
                file.parent_id = "20".into(); file.name = "管理员保留.mp4".into();
                mirror(&fx, &world);
                set_dir(&fx.storage, "80", vec![hashed("81", "外来文件保留.mp4")]);
                assert_eq!(post(&base, &format!("{path}/review"), json!({"expected_revision":stored.revision,"expected_journal_hash":stored.journal.hash().unwrap()})).await.0, 409);
                assert_eq!(post(&base, &format!("{path}/disposition"), close.clone()).await.1["error"]["code"], "organizer_review_changed");
                let (code, current) = post(&base, &format!("{path}/review"), body.clone()).await;
                assert_eq!(code, 200, "{current}");
                assert_eq!(current["review"]["location"], json!({"parent_id":"20","name":"管理员保留.mp4"}));
                close["expected_review_hash"] = current["review_hash"].clone();
                let (code, closed) = post(&base, &format!("{path}/disposition"), close.clone()).await;
                assert_eq!(code, 200, "{closed}");
                let retained = journal::get(&pool, id).await.unwrap().unwrap();
                assert_eq!(retained.journal.snapshot(), &original);
                assert_eq!(retained.revision, stored.revision + 1);
                assert!(journal::cancel_requested(&pool, id).await.unwrap());
                assert_eq!(journal::claims(&pool, id).await.unwrap(), claims);
                assert!(!journal::blocks_task(&pool, task.id().as_uuid()).await.unwrap());
                assert!(!handoffs::captured(&pool, id).await.unwrap());
                assert!(sync_request_ids(&pool, id).await.is_empty());
                assert!(journal::request_resume(&pool, id).await.is_err());
                assert_eq!(fx.storage.dirs.lock().unwrap()["20"].iter().filter(|e| e.id == file_id).count(), 1);
                assert_eq!(fx.storage.dirs.lock().unwrap()["80"][0].name, "外来文件保留.mp4");
                assert!(!fx.storage.listing_calls.lock().unwrap().iter().any(|(parent, _, _)| parent == "80"));
                fx.storage.dirs.lock().unwrap().clear();
                assert_eq!(post(&base, &format!("{path}/disposition"), close.clone()).await.1, closed);
                close.as_object_mut().unwrap().remove("mode");
                assert_eq!(post(&base, &format!("{path}/disposition"), close).await.1["error"]["code"], "organizer_disposed");
                assert_eq!(provider.calls.load(SeqCst), 0);
                vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();
                drop(listener);
                fx.app.shutdown(Duration::from_secs(1)).await;
                let restarted = fixture(&pool).await;
                enable_live(&restarted, true).await;
                assert!(matches!(reserve_resume_live(&restarted.app, id).await, Err(ExecutionError::Disposed)));
                restarted.app.shutdown(Duration::from_secs(1)).await;
            }).await;
        }
    }
}

#[tokio::test]
#[ignore]
async fn current_location_rolls_back_cancellation_and_rejects_outside_or_corrupt_evidence() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, stored) = unknown(&fx, 1, true).await;
        let id = execution_id(&stored);
        let hash = stored.journal.hash().unwrap();
        let before = stored.journal.expected(false).unwrap();
        let file_id = current_file(&stored);
        for change in 0..5 {
            let mut world = before.clone();
            match change {
                0 => world.get_mut(file_id).unwrap().parent_id = "80".into(),
                1 => world.get_mut(file_id).unwrap().sha1 = Some("b".repeat(40)),
                2 => {
                    world.remove(if file_id == "100" { "101" } else { "100" });
                }
                3 => {
                    world.insert("1000".into(), world["100"].clone());
                }
                _ => world.get_mut("80").unwrap().name = "外部变化".into(),
            }
            mirror(&fx, &world);
            assert!(
                inspect_unknown(&fx.app, id, stored.revision, &hash, options())
                    .await
                    .is_err()
            );
            assert!(
                journal::blocks_task(&pool, task.id().as_uuid())
                    .await
                    .unwrap()
            );
        }
        let mut world = before.clone();
        world.get_mut(file_id).unwrap().name = "位置保留.mp4".into();
        mirror(&fx, &world);
        let review = inspect_unknown(&fx.app, id, stored.revision, &hash, options())
            .await
            .unwrap();
        let audit = journal::audit(&pool, id, -1, 100).await.unwrap();
        for table in [
            "organizer_execution_dispositions",
            "organizer_execution_checkpoints",
            "organizer_executions",
        ] {
            let check = if table == "organizer_executions" {
                format!("revision <= {}", stored.revision)
            } else {
                "false".into()
            };
            sqlx::query(&format!(
                "ALTER TABLE {table} ADD CONSTRAINT reject_location CHECK ({check}) NOT VALID"
            ))
            .execute(&pool)
            .await
            .unwrap();
            assert!(
                abandon_reviewed(
                    &fx.app,
                    id,
                    stored.revision,
                    &hash,
                    &review.hash().unwrap(),
                    options()
                )
                .await
                .is_err()
            );
            assert!(dispositions::get(&pool, id).await.unwrap().is_none());
            assert_eq!(
                journal::get(&pool, id).await.unwrap().unwrap().revision,
                stored.revision
            );
            assert_eq!(journal::audit(&pool, id, -1, 100).await.unwrap(), audit);
            sqlx::query(&format!(
                "ALTER TABLE {table} DROP CONSTRAINT reject_location"
            ))
            .execute(&pool)
            .await
            .unwrap();
        }
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM organizer_executions WHERE id=$1 FOR UPDATE")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let store = dispositions::PgReviewStore(pool.clone());
        let execution = store.load(id).await.unwrap().unwrap();
        let r = review.clone();
        let close = tokio::spawn(async move { store.close(id, &execution, &r).await });
        waiting(
            &pool,
            "SELECT revision,state_hash FROM organizer_executions%FOR UPDATE",
        )
        .await;
        close.abort();
        assert!(close.await.unwrap_err().is_cancelled());
        tx.rollback().await.unwrap();
        assert!(dispositions::get(&pool, id).await.unwrap().is_none());
        assert_eq!(journal::audit(&pool, id, -1, 100).await.unwrap(), audit);
        abandon_reviewed(
            &fx.app,
            id,
            stored.revision,
            &hash,
            &review.hash().unwrap(),
            options(),
        )
        .await
        .unwrap();
        let original: serde_json::Value = sqlx::query_scalar(
            "SELECT disposition FROM organizer_execution_dispositions WHERE execution_id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        for change in 0..4 {
            let mut corrupt = original.clone();
            match change {
                0 => corrupt["review"]["location"]["parent_id"] = json!("80"),
                1 => corrupt["review"]["version"] = json!(1),
                2 => corrupt["review"]["location"] = serde_json::Value::Null,
                _ => corrupt["review"]["world_hash"] = json!("a".repeat(64)),
            }
            sqlx::query(
                "UPDATE organizer_execution_dispositions SET disposition=$2 WHERE execution_id=$1",
            )
            .bind(id)
            .bind(&corrupt)
            .execute(&pool)
            .await
            .unwrap();
            assert!(
                journal::blocks_task(&pool, task.id().as_uuid())
                    .await
                    .is_err()
            );
            assert!(
                vane_db::repos::organizer_recovery::verify(&pool)
                    .await
                    .is_err()
            );
        }
        sqlx::query(
            "UPDATE organizer_execution_dispositions SET disposition=$2 WHERE execution_id=$1",
        )
        .bind(id)
        .bind(original)
        .execute(&pool)
        .await
        .unwrap();
        vane_db::repos::organizer_recovery::verify(&pool)
            .await
            .unwrap();
        assert_eq!(
            journal::get(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .journal
                .snapshot(),
            stored.journal.snapshot()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL, Node.js and Playwright Chromium"]
async fn current_location_browser_uses_real_http_csrf_and_persistent_disposition() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (task, stored) = unknown(&fx, 2, true).await;
        let provider = provider(&fx, &wire, Fault::None, 0, Arc::new(AtomicBool::new(false)), 0).await;
        let id = execution_id(&stored);
        journal::request_cancel(&pool, id).await.unwrap();
        let mut world = stored.journal.expected(false).unwrap();
        world.get_mut(current_file(&stored)).unwrap().parent_id = "20".into();
        world.get_mut(current_file(&stored)).unwrap().name = "浏览器接受当前位置.mp4".into();
        mirror(&fx, &world);
        let original = stored.journal.snapshot().clone();
        let audit = journal::audit(&pool, id, -1, 100).await.unwrap();
        let (listener, base) = listen(&fx).await;
        let data = json!({"base":base,"execution_id":id,"revision":stored.revision,"journal_hash":stored.journal.hash().unwrap()});
        let output = tokio::process::Command::new("node")
            .args(["--test", "tests/organizer-review-location.e2e.mjs"])
            .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web"))
            .env("VANE_ORGANIZER_REVIEW_FIXTURE", data.to_string())
            .output().await.unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "browser failed:\n{stdout}\n{stderr}");
        assert!(stdout.contains("pass 1"), "no browser test ran: {stdout}");
        let closed = dispositions::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(closed.review().unwrap().mode(), ReviewMode::CurrentLocation);
        let retained = journal::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(retained.journal.snapshot(), &original);
        assert_eq!(retained.revision, stored.revision + 1);
        assert!(journal::cancel_requested(&pool, id).await.unwrap());
        assert_eq!(journal::claims(&pool, id).await.unwrap(), vec![task.id().as_uuid()]);
        assert_eq!(journal::audit(&pool, id, -1, 100).await.unwrap()["checkpoints"].as_array().unwrap().len(), audit["checkpoints"].as_array().unwrap().len() + 1);
        assert!(!journal::blocks_task(&pool, task.id().as_uuid()).await.unwrap());
        assert_eq!(provider.calls.load(SeqCst), 0);
        assert!(!handoffs::captured(&pool, id).await.unwrap());
        vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();
        drop(listener);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
