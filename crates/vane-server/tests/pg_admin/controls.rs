use super::*;
use serde_json::json;
use vane_cloud::enums::AccountStatus;
use vane_core::ids::SyncRunId;

#[tokio::test]
#[ignore]
async fn directory_browser_paginates_strings_refreshes_auth_and_respects_cooldown() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("browse-{}", fx.tag)).await;
        let uri = format!("/api/v1/accounts/{account}/directories");
        set_listing(
            &fx.storage,
            vec![
                sfile("1", "file.mkv", 1, "pc"),
                SimpleEntry {
                    id: "9223372036854775800",
                    name: "电影".into(),
                    is_dir: true,
                    size: 0,
                    sha1: None,
                    pc: None,
                },
            ],
        );
        *fx.storage.ancestors.lock().unwrap() = Some(vec![(
            "9223372036854775800".into(),
            vec![
                ("0".into(), "".into()),
                ("9223372036854775800".into(), "电影".into()),
            ],
        )]);
        assert_eq!(
            admin_call(app.clone(), "GET", &uri, None, None).await.0,
            401
        );
        assert_eq!(
            admin_call(
                app.clone(),
                "GET",
                &format!("{uri}?limit=201"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            400
        );
        let (code, page) = admin_call(
            app.clone(),
            "GET",
            &format!("{uri}?limit=1"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200, "{page}");
        assert_eq!(page["directories"], json!([]));
        assert_eq!(page["next_offset"], "1");
        let (code, page) = admin_call(
            app.clone(),
            "GET",
            &format!("{uri}?offset=1&limit=1"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200, "{page}");
        assert_eq!(page["directories"][0]["id"], "9223372036854775800");
        assert_eq!(page["directories"][0]["path"], "/电影");
        assert!(page["next_offset"].is_null());
        let (code, page) = admin_call(
            app.clone(),
            "GET",
            &format!("{uri}?parent_id=9223372036854775800"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200, "{page}");
        assert_eq!(page["current"]["path"], "/电影");
        assert_eq!(page["breadcrumbs"].as_array().unwrap().len(), 2);
        // A refresh/replay must reacquire a listing slot; no raw error is exposed.
        fx.storage
            .listing_errors
            .lock()
            .unwrap()
            .push_back(DriverErrorKind::AuthExpired.into());
        fx.storage
            .queue_refresh(Ok(tokens("AT-BROWSE", "RT-BROWSE")));
        let before = fx.storage.listing_calls.lock().unwrap().len();
        assert_eq!(
            admin_call(app.clone(), "GET", &uri, Some(TOKEN), None)
                .await
                .0,
            200
        );
        assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), before + 2);
        assert_eq!(fx.storage.refresh_calls(), 1);
        fx.storage
            .listing_errors
            .lock()
            .unwrap()
            .push_back(vane_drivers::DriverError::Upstream {
                code: 429,
                kind: vane_drivers::ErrorKind::RateLimited,
                message: "secret-cloud-token".into(),
            });
        let (code, body) = admin_call(app.clone(), "GET", &uri, Some(TOKEN), None).await;
        assert_eq!(code, 429, "{body}");
        assert!(!body.to_string().contains("secret-cloud-token"));
        let before = fx.storage.listing_calls.lock().unwrap().len();
        assert_eq!(
            admin_call(app.clone(), "GET", &uri, Some(TOKEN), None)
                .await
                .0,
            429
        );
        assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), before);
        accounts::set_status(&pool, account, AccountStatus::Disabled)
            .await
            .unwrap();
        assert_eq!(
            admin_call(app.clone(), "GET", &uri, Some(TOKEN), None)
                .await
                .0,
            409
        );
        assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), before);
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn stop_running_listing_releases_lock_keeps_watermark_and_targets_only_one_run() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("stop-{}", fx.tag)).await;
        set_listing(
            &fx.storage,
            vec![sfile("1", "A.mkv", 100 * 1024 * 1024, "pca")],
        );
        set_listing_delay(&fx.storage, Duration::from_secs(60));
        let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        assert_eq!(trigger(app, id).await.0, 202);
        assert!(
            until(
                || async { !fx.storage.listing_calls.lock().unwrap().is_empty() },
                Duration::from_secs(5)
            )
            .await
        );
        let run = sync_runs::list_for_task(&pool, task, 1)
            .await
            .unwrap()
            .remove(0);
        let uri = format!("/api/v1/sync-runs/{}/cancel", run.id);
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, None, None).await.0,
            401
        );
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), None)
                .await
                .0,
            202
        );
        wait_runs(&pool, task, 1).await;
        let row = sync_runs::get(&pool, SyncRunId::from_uuid(run.id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "CANCELLED");
        assert!(row.finished_at.is_some());
        assert!(row.bfs_checkpoint.is_none());
        assert!(
            sync_runs::staged_items(&pool, SyncRunId::from_uuid(run.id))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            sync_tasks::get_row(&pool, task)
                .await
                .unwrap()
                .unwrap()
                .incremental_watermark
                .is_none()
        );
        assert!(!std::path::Path::new(&format!("{}/lib/A.strm", fx.root())).exists());
        assert!(
            until(
                || async { !lock_held(&pool, id).await },
                Duration::from_secs(5)
            )
            .await
        );
        set_listing_delay(&fx.storage, Duration::ZERO);
        trigger_when_free(app, id).await;
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), None)
                .await
                .0,
            202
        );
        wait_runs(&pool, task, 2).await;
        let latest = sync_runs::list_for_task(&pool, task, 1)
            .await
            .unwrap()
            .remove(0);
        assert_eq!(latest.status, "COMPLETED");
        assert!(!latest.cancel_requested);
        delete_manual_fixture_task(&pool, task).await;
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn stop_paused_and_crash_pending_runs_never_resume() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = create_account(&fx.app, &format!("paused-stop-{}", fx.tag)).await;
        let (task, _) = create_task(&fx.app, account, format!("{}/lib", fx.root()), None).await;
        for (status, api) in [
            (SyncRunStatus::PausedCooldown, true),
            (SyncRunStatus::Running, false),
            (SyncRunStatus::PausedCooldown, false),
        ] {
            let run = sync_runs::start(&pool, task, SyncRunMode::Full, 0, 0)
                .await
                .unwrap();
            sync_runs::commit_page(&pool, run.id, &[], &json!({"queue":[]}))
                .await
                .unwrap();
            sync_runs::set_status(&pool, run.id, status, None)
                .await
                .unwrap();
            if api {
                let uri = format!("/api/v1/sync-runs/{}/cancel", run.id);
                assert_eq!(
                    admin_call(fx.app.clone(), "POST", &uri, Some(TOKEN), None)
                        .await
                        .0,
                    202
                );
                assert!(
                    until(
                        || async {
                            sync_runs::get(&pool, run.id).await.unwrap().unwrap().status
                                == "CANCELLED"
                        },
                        Duration::from_secs(5)
                    )
                    .await
                );
            } else {
                sync_runs::request_cancel(&pool, run.id).await.unwrap();
                sync_runs::reconcile_stale_running(
                    &pool,
                    &vane_db::PgLockManager::new(&pool),
                    "restart",
                )
                .await
                .unwrap();
            }
            let row = sync_runs::get(&pool, run.id).await.unwrap().unwrap();
            assert_eq!(row.status, "CANCELLED");
            assert!(row.bfs_checkpoint.is_none());
            assert!(sync_runs::paused_run(&pool, task).await.unwrap().is_none());
        }
        delete_manual_fixture_task(&pool, task).await;
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn accepted_stop_wins_finalization_without_advancing_watermark() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = create_account(&fx.app, &format!("finish-stop-{}", fx.tag)).await;
        let (task, _) = create_task(&fx.app, account, format!("{}/lib", fx.root()), None).await;
        let run = sync_runs::start(&pool, task, SyncRunMode::Full, 0, 0)
            .await
            .unwrap();
        sync_runs::request_cancel(&pool, run.id).await.unwrap();
        let status = sync_runs::finish(
            &pool,
            run.id,
            SyncRunStatus::Completed,
            None,
            &json!({"created":3}),
            Some(time::OffsetDateTime::now_utc()),
        )
        .await
        .unwrap();
        assert_eq!(status, SyncRunStatus::Cancelled);
        let row = sync_runs::get(&pool, run.id).await.unwrap().unwrap();
        assert_eq!(row.stats["created"], 3);
        assert_eq!(row.error_summary.as_deref(), Some("stopped by operator"));
        assert!(
            sync_tasks::get_row(&pool, task)
                .await
                .unwrap()
                .unwrap()
                .incremental_watermark
                .is_none()
        );
        let next = sync_runs::start(&pool, task, SyncRunMode::Full, 0, 0)
            .await
            .unwrap();
        sync_runs::finish(
            &pool,
            next.id,
            SyncRunStatus::Completed,
            None,
            &json!({}),
            Some(time::OffsetDateTime::now_utc()),
        )
        .await
        .unwrap();
        assert!(!sync_runs::request_cancel(&pool, next.id).await.unwrap());
        assert!(
            sync_tasks::get_row(&pool, task)
                .await
                .unwrap()
                .unwrap()
                .incremental_watermark
                .is_some()
        );
        delete_manual_fixture_task(&pool, task).await;
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn stop_during_materialization_finishes_current_file_then_skips_remaining_and_deletes() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("file-stop-{}", fx.tag)).await;
        set_listing(
            &fx.storage,
            vec![sfile("10", "Old.mkv", 100 * 1024 * 1024, "old")],
        );
        let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        trigger_when_free(app, id).await;
        wait_runs(&pool, task, 1).await;
        let first = sync_runs::list_for_task(&pool, task, 1).await.unwrap();
        assert_eq!(first[0].status, "COMPLETED");
        assert!(std::path::Path::new(&format!("{}/lib/Old.strm", fx.root())).exists());
        let watermark = sync_tasks::get_row(&pool, task)
            .await
            .unwrap()
            .unwrap()
            .incremental_watermark;
        let upstream = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/meta"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("<movie/>")
                    .set_delay(Duration::from_millis(600)),
            )
            .mount(&upstream)
            .await;
        let url: &'static str = Box::leak(format!("{}/meta", upstream.uri()).into_boxed_str());
        fx.storage.default_download(url, Some(7200));
        set_listing(
            &fx.storage,
            vec![
                sfile("11", "A.nfo", 8, "meta"),
                sfile("12", "B.mkv", 100 * 1024 * 1024, "b"),
            ],
        );
        trigger_when_free(app, id).await;
        assert!(
            until(
                || async { !upstream.received_requests().await.unwrap().is_empty() },
                Duration::from_secs(5)
            )
            .await
        );
        let run = sync_runs::list_for_task(&pool, task, 1)
            .await
            .unwrap()
            .remove(0);
        let uri = format!("/api/v1/sync-runs/{}/cancel", run.id);
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), None)
                .await
                .0,
            202
        );
        wait_runs(&pool, task, 2).await;
        let row = sync_runs::get(&pool, SyncRunId::from_uuid(run.id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "CANCELLED");
        assert_eq!(
            std::fs::read_to_string(format!("{}/lib/A.nfo", fx.root())).unwrap(),
            "<movie/>"
        );
        assert!(!std::path::Path::new(&format!("{}/lib/B.strm", fx.root())).exists());
        assert!(std::path::Path::new(&format!("{}/lib/Old.strm", fx.root())).exists());
        let old = vane_db::repos::media_files::get_by_file_id(&pool, task, "10")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old.status(), vane_library::enums::FileStatus::Active);

        assert_eq!(
            sync_tasks::get_row(&pool, task)
                .await
                .unwrap()
                .unwrap()
                .incremental_watermark,
            watermark
        );
        assert!(
            vane_db::repos::media_files::list_pending_intents(&pool, task)
                .await
                .unwrap()
                .is_empty()
        );
        delete_manual_fixture_task(&pool, task).await;
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn stop_during_token_rotation_preserves_the_new_credentials() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let app = &fx.app;
        let account = create_account(app, &format!("refresh-stop-{}", fx.tag)).await;
        set_listing(&fx.storage, vec![]);
        fx.storage
            .listing_errors
            .lock()
            .unwrap()
            .push_back(DriverErrorKind::AuthExpired.into());
        fx.storage
            .queue_refresh(Ok(tokens("AT-AFTER-STOP", "RT-AFTER-STOP")));
        *fx.storage.refresh_delay.lock().unwrap() = Duration::from_millis(700);
        let (task, id) = create_task(app, account, format!("{}/lib", fx.root()), None).await;
        trigger_when_free(app, id).await;
        assert!(
            until(
                || async { fx.storage.refresh_calls() == 1 },
                Duration::from_secs(5)
            )
            .await
        );
        let run = sync_runs::list_for_task(&pool, task, 1)
            .await
            .unwrap()
            .remove(0);
        let uri = format!("/api/v1/sync-runs/{}/cancel", run.id);
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), None)
                .await
                .0,
            202
        );
        wait_runs(&pool, task, 1).await;
        assert_eq!(
            sync_runs::get(&pool, SyncRunId::from_uuid(run.id))
                .await
                .unwrap()
                .unwrap()
                .status,
            "CANCELLED"
        );
        let store = vane_db::PgCredentialStore::new(pool.clone(), Arc::clone(&app.key));
        let saved = store.load(account).await.unwrap();
        assert_eq!(saved.credentials().access_token().expose(), "AT-AFTER-STOP");
        assert_eq!(
            saved.credentials().refresh_token().expose(),
            "RT-AFTER-STOP"
        );
        assert_eq!(fx.storage.refresh_calls(), 1);
        delete_manual_fixture_task(&pool, task).await;
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn repeated_stop_requests_do_not_pin_database_connections_waiting_for_task_lock() {
    with_database(|pool| async move {
        let fx = fixture(&pool).await;
        let account = create_account(&fx.app, &format!("stop-pool-{}", fx.tag)).await;
        let (task, id) = create_task(&fx.app, account, format!("{}/lib", fx.root()), None).await;
        let lock = PgAdvisoryLockGuard::acquire(&pool, LockDomain::SyncTask, id)
            .await
            .unwrap();
        let run = sync_runs::start(&pool, task, SyncRunMode::Full, 0, 0)
            .await
            .unwrap();
        let uri = format!("/api/v1/sync-runs/{}/cancel", run.id);
        for _ in 0..12 {
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                admin_call(fx.app.clone(), "POST", &uri, Some(TOKEN), None),
            )
            .await
            .unwrap();
            assert_eq!(result.0, 202, "{}", result.1);
        }
        tokio::time::timeout(
            Duration::from_secs(2),
            sqlx::query("SELECT 1").execute(&fx.app.pool),
        )
        .await
        .unwrap()
        .unwrap();
        lock.unlock().await.unwrap();
        assert!(
            until(
                || async {
                    sync_runs::get(&pool, run.id).await.unwrap().unwrap().status == "CANCELLED"
                },
                Duration::from_secs(5)
            )
            .await
        );
        delete_manual_fixture_task(&pool, task).await;
        accounts::delete(&pool, account).await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn drive_folder_creation_validates_parent_and_does_not_replay_uncertain_results() {
    with_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let app = &fx.app;
        let account = create_account(app, &format!("mkdir-{}", fx.tag)).await;
        let uri = format!("/api/v1/accounts/{account}/directories");
        let body = json!({"parent_id":"0","parent_path":"/","name":"旅行"});
        assert_eq!(
            admin_call(app.clone(), "POST", &uri, None, Some(body.clone()))
                .await
                .0,
            401
        );
        for (field, value, code) in [
            ("name", "..", 400),
            ("name", "a/b", 400),
            ("parent_path", "/changed", 409),
        ] {
            let mut invalid = body.clone();
            invalid[field] = json!(value);
            assert_eq!(
                admin_call(app.clone(), "POST", &uri, Some(TOKEN), Some(invalid))
                    .await
                    .0,
                code
            );
        }
        Mock::given(method("POST"))
            .and(path("/open/folder/add"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"state":true,"data":{"file_id":"9007199254740997"}})),
            )
            .up_to_n_times(1)
            .expect(1)
            .mount(&wire)
            .await;
        Mock::given(method("POST"))
            .and(path("/open/folder/add"))
            .respond_with(ResponseTemplate::new(502).set_body_string("private-provider-details"))
            .expect(1)
            .mount(&wire)
            .await;
        let (status, folder) =
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), Some(body.clone())).await;
        assert_eq!(status, 200, "{folder}");
        assert_eq!(
            folder,
            json!({"id":"9007199254740997","name":"旅行","path":"/旅行"})
        );
        let (status, problem) =
            admin_call(app.clone(), "POST", &uri, Some(TOKEN), Some(body)).await;
        assert_eq!(status, 502);
        assert!(!problem.to_string().contains("private-provider-details"));
        wire.verify().await;
        app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
