use super::*;
use vane_core::ids::MediaServerId;
use vane_db::{PgRefreshStore, repos::media_refresh};
use vane_media::refresh::work::{RefreshId, RefreshOutcome, RefreshWorkStore};

#[path = "media_refresh_status.rs"]
mod status_cases;

async fn setup(pool: &PgPool, kind: ServerKind) -> (Fixture, TaskId, MockServer, MediaServerId) {
    let fx = fixture(pool).await;
    vane_server::media::suspend_for_test(&fx.app).await;
    let account = create_account(&fx.app, "refresh-handoff").await;
    let (task, _) = create_task(&fx.app, account, format!("{}/lib", fx.root()), None).await;
    let up = MockServer::start().await;
    let server = MediaServer::register(
        "refresh",
        kind,
        UpstreamUrl::new(&up.uri()).unwrap(),
        SecretString::new("refresh-key"),
        Some("refresh.test"),
        None,
        vec![],
    )
    .unwrap();
    media_servers::insert(pool, &server, &fx.app.key)
        .await
        .unwrap();
    media_servers::set_task_bindings(pool, task, &[(server.id(), Some("42"))])
        .await
        .unwrap();
    (fx, task, up, server.id())
}
async fn queue(pool: &PgPool, task: TaskId, generation: uuid::Uuid) -> RefreshId {
    let mut tx = pool.begin().await.unwrap();
    media_refresh::enqueue_on(&mut tx, task, generation)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    due(pool, task).await;
    let id: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM media_refresh_intents WHERE task_id=$1 ORDER BY media_server_id LIMIT 1",
    )
    .bind(task.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap();
    RefreshId::new(id).unwrap()
}
async fn due(pool: &PgPool, task: TaskId) {
    sqlx::query("UPDATE media_refresh_intents SET due_at=NOW()-interval '1 second',retry_at=NULL WHERE task_id=$1")
        .bind(task.as_uuid()).execute(pool).await.unwrap();
}
async fn result(pool: &PgPool, id: RefreshId) -> (String, bool, bool) {
    sqlx::query_as("SELECT last_result,generation IS NOT DISTINCT FROM settled_generation,sending_generation IS NOT NULL FROM media_refresh_intents WHERE id=$1")
        .bind(id.as_uuid()).fetch_one(pool).await.unwrap()
}

#[tokio::test]
#[ignore]
async fn refresh_handoff_survives_restart_without_prewarm_and_reaches_jellyfin_302() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tower::ServiceExt;
    event_cases::with_event_database(|pool| async move {
        let (fx,task,up,_) = setup(&pool,ServerKind::Jellyfin).await;
        // A pre-existing task with no policy must still refresh and play.
        sqlx::query("DELETE FROM task_prewarm WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        set_listing(&fx.storage,vec![sfile("901","Movie.mkv",700*1024*1024,"pcrf")]);
        let run = fx.app.engine.run_scoped_full(task,"",vane_library_adapter::RunOptions::default()).await.unwrap();
        assert!(run.is_terminal());
        let strm_path = format!("{}/lib/Movie.strm",fx.root());
        let bytes = std::fs::read(&strm_path).unwrap();
        assert!(vane_db::repos::prewarm::get(&pool,task).await.unwrap().is_none());
        let (id,generation):(uuid::Uuid,uuid::Uuid) = sqlx::query_as("SELECT id,generation FROM media_refresh_intents WHERE task_id=$1")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        let run_id: uuid::Uuid=sqlx::query_scalar("SELECT id FROM sync_runs WHERE task_id=$1 AND status='COMPLETED'")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(generation,run_id);
        assert!(up.received_requests().await.unwrap().is_empty());
        let discovered=Arc::new(AtomicBool::new(false));
        Mock::given(method("GET")).and(path("/Items")).respond_with(ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({"Items":[{"Id":"video"}],"TotalRecordCount":1}))).mount(&up).await;
        let flag=discovered.clone();
        Mock::given(method("POST")).and(path("/Items/42/Refresh"))
            .and(wiremock::matchers::header("Authorization","MediaBrowser Token=\"refresh-key\""))
            .respond_with(move |_:&wiremock::Request| { flag.store(true,Ordering::SeqCst); ResponseTemplate::new(204) })
            .expect(1).mount(&up).await;
        let flag=discovered.clone();
        let play_path=String::from_utf8(bytes.clone()).unwrap().trim().to_owned();
        crate::common::allow_playback(&up).await;
        Mock::given(method("GET")).and(path("/Items/video"))
            .and(wiremock::matchers::header("Authorization","MediaBrowser Token=\"viewer\""))
            .respond_with(move |_:&wiremock::Request| {
                assert!(flag.load(Ordering::SeqCst),"media discovery must precede playback");
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"Id":"video","Path":strm_path,"MediaSources":[{"Id":"source1","Path":play_path}]}))
            }).expect(1).mount(&up).await;
        let env=fx.env.clone();
        let open115=fx.app.open115.clone();
        let storage=fx.storage.clone();
        let events=fx.app.web115.clone();
        let root=fx.root();
        fx.app.shutdown(Duration::from_secs(1)).await;
        let Fixture {app:old,_dir,..}=fx;
        drop(old);
        due(&pool,task).await;
        let restarted=bootstrap_app_with_services(env,open115,storage,Some(events),None).await;
        let id=RefreshId::new(id).unwrap();
        assert!(until(|| async { result(&pool,id).await==("accepted".into(),true,false) },Duration::from_secs(8)).await);
        let request=http::Request::builder().uri("/Videos/video/stream.mkv?Static=true&api_key=viewer")
            .header("host","refresh.test").header("user-agent","refresh-regression")
            .body(axum::body::Body::empty()).unwrap();
        let response=restarted.proxy.proxy_router(8097).oneshot(request).await.unwrap();
        assert_eq!(response.status(),http::StatusCode::FOUND);
        assert_eq!(response.headers()[http::header::LOCATION],"https://cdn.example/x.mkv");
        assert_eq!(std::fs::read(format!("{root}/lib/Movie.strm")).unwrap(),bytes);
        restarted.shutdown(Duration::from_secs(1)).await;
        drop(_dir);
    }).await;
}

#[tokio::test]
#[ignore]
async fn unchanged_run_does_not_postpone_a_pending_refresh() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool, ServerKind::Emby).await;
        let stats = vane_library::run_stats::RunStats::default();
        let mut expected = None;
        for (created, resumed) in [(0, false), (1, false), (0, false), (0, true)] {
            let run = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0)
                .await
                .unwrap();
            let mut payload = serde_json::to_value(&stats).unwrap();
            payload["created"] = serde_json::json!(created);
            payload["resumed"] = serde_json::json!(resumed);
            sync_runs::finish(
                &pool,
                run.id,
                SyncRunStatus::Completed,
                None,
                &payload,
                None,
            )
            .await
            .unwrap();
            let generation = sqlx::query_scalar::<_, uuid::Uuid>(
                "SELECT generation FROM media_refresh_intents WHERE task_id=$1",
            )
            .bind(task.as_uuid())
            .fetch_optional(&pool)
            .await
            .unwrap();
            if created > 0 || resumed {
                expected = Some(run.id.as_uuid());
            }
            assert_eq!(generation, expected);
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn refresh_handoff_and_run_completion_roll_back_together() {
    event_cases::with_event_database(|pool| async move {
        let (fx,task,_,_) = setup(&pool,ServerKind::Emby).await;
        let run=sync_runs::start(&pool,task,SyncRunMode::Incremental,0,0).await.unwrap();
        sqlx::raw_sql("CREATE FUNCTION reject_refresh_fixture() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture handoff failure'; END $$; CREATE TRIGGER reject_refresh_fixture BEFORE INSERT ON media_refresh_intents FOR EACH ROW EXECUTE FUNCTION reject_refresh_fixture();")
            .execute(&pool).await.unwrap();
        let watermark=time::OffsetDateTime::now_utc();
        assert!(sync_runs::finish(&pool,run.id,SyncRunStatus::Completed,None,&serde_json::json!({}),Some(watermark)).await.is_err());
        let saved=sync_runs::get(&pool,run.id).await.unwrap().unwrap();
        assert_eq!(saved.status,"RUNNING");
        assert!(saved.finished_at.is_none());
        assert!(sqlx::query_scalar::<_,Option<time::OffsetDateTime>>("SELECT incremental_watermark FROM sync_tasks WHERE id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap().is_none());
        sqlx::raw_sql("DROP TRIGGER reject_refresh_fixture ON media_refresh_intents; DROP FUNCTION reject_refresh_fixture();").execute(&pool).await.unwrap();
        for _ in 0..2 {
            sync_runs::finish(&pool,run.id,SyncRunStatus::Completed,None,&serde_json::json!({}),Some(watermark)).await.unwrap();
        }
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM media_refresh_intents WHERE task_id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap(),1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn refresh_retries_only_the_failed_instance_and_preserves_backoff() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, up, first) = setup(&pool, ServerKind::Emby).await;
        let other = MockServer::start().await;
        let server = MediaServer::register(
            "other",
            ServerKind::Emby,
            UpstreamUrl::new(&other.uri()).unwrap(),
            SecretString::new("other-key"),
            Some("other.test"),
            None,
            vec![],
        )
        .unwrap();
        media_servers::insert(&pool, &server, &fx.app.key)
            .await
            .unwrap();
        media_servers::set_task_bindings(
            &pool,
            task,
            &[(first, Some("42")), (server.id(), Some("42"))],
        )
        .await
        .unwrap();
        Mock::given(method("POST"))
            .and(path("/emby/Items/42/Refresh"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&up)
            .await;
        Mock::given(method("POST"))
            .and(path("/emby/Items/42/Refresh"))
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&other)
            .await;
        queue(&pool, task, uuid::Uuid::now_v7()).await;
        let store = PgRefreshStore::new(pool.clone(), fx.app.key.clone());
        let ids = store.candidates(16, &[]).await.unwrap();
        assert_eq!(ids.len(), 2);
        for id in &ids {
            vane_server::media::step(&fx.app, *id).await.unwrap();
        }
        assert!(store.candidates(16, &[]).await.unwrap().is_empty());
        let failed: uuid::Uuid = sqlx::query_scalar(
            "SELECT id FROM media_refresh_intents WHERE task_id=$1 AND last_result='retry'",
        )
        .bind(task.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
        let failed = RefreshId::new(failed).unwrap();
        assert_eq!(result(&pool, failed).await, ("retry".into(), false, false));
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT retry_at>NOW()+interval '4 minutes' FROM media_refresh_intents WHERE id=$1"
            )
            .bind(failed.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap()
        );
        other.verify().await;
        other.reset().await;
        Mock::given(method("POST"))
            .and(path("/emby/Items/42/Refresh"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&other)
            .await;
        sqlx::query(
            "UPDATE media_refresh_intents SET retry_at=NOW()-interval '1 second' WHERE id=$1",
        )
        .bind(failed.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(store.candidates(16, &[]).await.unwrap(), vec![failed]);
        vane_server::media::step(&fx.app, failed).await.unwrap();
        assert_eq!(
            result(&pool, failed).await,
            ("accepted".into(), true, false)
        );
        assert_eq!(up.received_requests().await.unwrap().len(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn refresh_generation_fences_dispatch_and_keeps_new_work_during_post() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool, ServerKind::Emby).await;
        let store = PgRefreshStore::new(pool.clone(), fx.app.key.clone());
        let first = uuid::Uuid::now_v7();
        let id = queue(&pool, task, first).await;
        let stale = store.load(id).await.unwrap().unwrap();
        let second = uuid::Uuid::now_v7();
        queue(&pool, task, second).await;
        assert!(!store.start(&stale).await.unwrap());
        let current = store.load(id).await.unwrap().unwrap();
        let (a, b) = tokio::join!(store.start(&current), store.start(&current));
        assert_eq!(usize::from(a.unwrap()) + usize::from(b.unwrap()), 1);
        let third = uuid::Uuid::now_v7();
        queue(&pool, task, third).await;
        assert!(
            store
                .settle(
                    &current,
                    RefreshOutcome::Accepted(time::OffsetDateTime::now_utc())
                )
                .await
                .unwrap()
        );
        assert!(!store.settle(&current, RefreshOutcome::Retry).await.unwrap());
        assert_eq!(result(&pool, id).await, ("accepted".into(), false, false));
        let next = store.load(id).await.unwrap().unwrap();
        assert_eq!(next.generation(), third);
        assert!(store.start(&next).await.unwrap());
        store
            .settle(
                &next,
                RefreshOutcome::Accepted(time::OffsetDateTime::now_utc()),
            )
            .await
            .unwrap();
        assert!(store.candidates(16, &[]).await.unwrap().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn refresh_saved_acceptance_and_abandoned_send_do_not_replay_waiting_prewarm() {
    event_cases::with_event_database(|pool| async move {
        let (fx,task,up,server) = setup(&pool,ServerKind::Emby).await;
        set_listing(&fx.storage,vec![sfile("902","Movie.mkv",700*1024*1024,"pcrf")]);
        fx.app.engine.run_scoped_full(task,"",vane_library_adapter::RunOptions::default()).await.unwrap();
        let file:uuid::Uuid=sqlx::query_scalar("SELECT id FROM media_files WHERE task_id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        vane_db::repos::prewarm::configure(&pool,task,&vane_media::prewarm::PrewarmPolicy::default(),true,None).await.unwrap();
        vane_db::repos::prewarm::enqueue_new(&pool,task,file).await.unwrap();
        sqlx::raw_sql("CREATE FUNCTION reject_receipt_fixture() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture receipt failure'; END $$; CREATE TRIGGER reject_receipt_fixture BEFORE UPDATE ON prewarm_targets FOR EACH ROW EXECUTE FUNCTION reject_receipt_fixture();")
            .execute(&pool).await.unwrap();
        Mock::given(method("POST")).and(path("/emby/Items/42/Refresh")).respond_with(ResponseTemplate::new(204)).expect(1).mount(&up).await;
        let id=queue(&pool,task,uuid::Uuid::now_v7()).await;
        vane_server::media::step(&fx.app,id).await.unwrap();
        assert_eq!(result(&pool,id).await,("accepted".into(),true,false));
        sqlx::raw_sql("DROP TRIGGER reject_receipt_fixture ON prewarm_targets; DROP FUNCTION reject_receipt_fixture();").execute(&pool).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT ready_at IS NULL FROM prewarm_targets WHERE task_id=$1 AND media_server_id=$2").bind(task.as_uuid()).bind(server.as_uuid()).fetch_one(&pool).await.unwrap());
        media_refresh::enqueue_waiting(&pool,task).await.unwrap();
        vane_server::media::step(&fx.app,id).await.unwrap();
        assert_eq!(result(&pool,id).await,("accepted".into(),true,false));
        let store=PgRefreshStore::new(pool.clone(),fx.app.key.clone());
        queue(&pool,task,uuid::Uuid::now_v7()).await;
        let work=store.load(id).await.unwrap().unwrap();
        assert!(store.start(&work).await.unwrap());
        assert!(store.load(id).await.unwrap().is_none());
        sqlx::query("UPDATE media_refresh_intents SET sending_at=NOW()-interval '3 minutes' WHERE id=$1").bind(id.as_uuid()).execute(&pool).await.unwrap();
        assert!(store.load(id).await.unwrap().is_none());
        assert_eq!(result(&pool,id).await,("unknown".into(),true,false));
        // The prior accepted cutoff still protects its older waiting targets.
        media_refresh::enqueue_waiting(&pool,task).await.unwrap();
        assert!(store.candidates(16,&[]).await.unwrap().is_empty());
        assert_eq!(up.received_requests().await.unwrap().len(),1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn refresh_rechecks_binding_disable_retirement_and_recovery_before_post() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, up, server) = setup(&pool, ServerKind::Emby).await;
        let store = PgRefreshStore::new(pool.clone(), fx.app.key.clone());
        let id = queue(&pool, task, uuid::Uuid::now_v7()).await;
        let work = store.load(id).await.unwrap().unwrap();
        media_servers::set_task_bindings(&pool, task, &[(server, Some("42"))])
            .await
            .unwrap();
        assert!(
            media_servers::set_task_bindings(
                &pool,
                task,
                &[(server, Some("42")), (server, Some("other"))]
            )
            .await
            .is_err()
        );
        assert!(
            store.load(id).await.unwrap().is_some(),
            "saving an unchanged binding must retain the durable intent"
        );
        sqlx::query("UPDATE task_media_servers SET library_id='other' WHERE task_id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        assert!(!store.start(&work).await.unwrap());
        sqlx::query("UPDATE task_media_servers SET library_id='42' WHERE task_id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        for statement in [
            "UPDATE media_servers SET enabled=FALSE WHERE id=$1",
            "UPDATE sync_tasks SET enabled=FALSE WHERE id=$1",
        ] {
            let disabled = if statement.contains("media_servers") {
                server.as_uuid()
            } else {
                task.as_uuid()
            };
            sqlx::query(statement)
                .bind(disabled)
                .execute(&pool)
                .await
                .unwrap();
            assert!(!store.start(&work).await.unwrap());
            assert!(store.candidates(16, &[]).await.unwrap().is_empty());
            sqlx::query("UPDATE media_servers SET enabled=TRUE WHERE id=$1")
                .bind(server.as_uuid())
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("UPDATE sync_tasks SET enabled=TRUE WHERE id=$1")
                .bind(task.as_uuid())
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO recovery_admission(singleton,held) VALUES(TRUE,TRUE)")
            .execute(&pool)
            .await
            .unwrap();
        assert!(!store.start(&work).await.unwrap());
        assert!(store.candidates(16, &[]).await.unwrap().is_empty());
        sqlx::query("DELETE FROM recovery_admission")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE sync_tasks SET enabled=FALSE WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        assert!(!store.start(&work).await.unwrap());
        assert!(store.candidates(16, &[]).await.unwrap().is_empty());
        media_servers::set_task_bindings(&pool, task, &[])
            .await
            .unwrap();
        assert!(!store.start(&work).await.unwrap());
        assert!(store.load(id).await.unwrap().is_none());
        assert!(up.received_requests().await.unwrap().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn refresh_shutdown_cancels_http_and_keeps_unsent_followup() {
    use vane_media::control::MediaControl;
    event_cases::with_event_database(|pool| async move {
        let (fx, task, up, server) = setup(&pool, ServerKind::Emby).await;
        Mock::given(method("POST"))
            .and(path("/emby/Items/42/Refresh"))
            .respond_with(ResponseTemplate::new(204).set_delay(Duration::from_secs(30)))
            .expect(1)
            .mount(&up)
            .await;
        let id = queue(&pool, task, uuid::Uuid::now_v7()).await;
        let worker = vane_server::media::RefreshWorker::spawn(&fx.app).unwrap();
        assert!(
            until(
                || async { !up.received_requests().await.unwrap().is_empty() },
                Duration::from_secs(5)
            )
            .await
        );
        let next = uuid::Uuid::now_v7();
        queue(&pool, task, next).await;
        worker.stop();
        worker
            .join(tokio::time::Instant::now() + Duration::from_secs(2))
            .await;
        let permit =
            tokio::time::timeout(Duration::from_secs(2), fx.app.media_control.admit(server))
                .await
                .unwrap()
                .unwrap();
        drop(permit);
        assert_eq!(result(&pool, id).await, ("pending".into(), false, true));
        sqlx::query(
            "UPDATE media_refresh_intents SET sending_at=NOW()-interval '3 minutes' WHERE id=$1",
        )
        .bind(id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let store = PgRefreshStore::new(pool.clone(), fx.app.key.clone());
        assert_eq!(store.load(id).await.unwrap().unwrap().generation(), next);
        assert_eq!(up.received_requests().await.unwrap().len(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn refresh_coalesces_bursts_and_keeps_retry_and_accepted_source() {
    event_cases::with_event_database(|pool| async move {
        let (fx,task,_,_)=setup(&pool,ServerKind::Emby).await;
        let id=queue(&pool,task,uuid::Uuid::now_v7()).await;
        sqlx::query("UPDATE media_refresh_intents SET first_pending_at=NOW()-interval '80 seconds',retry_at=NOW()+interval '5 minutes' WHERE id=$1")
            .bind(id.as_uuid()).execute(&pool).await.unwrap();
        let next=uuid::Uuid::now_v7();
        let mut tx=pool.begin().await.unwrap();media_refresh::enqueue_on(&mut tx,task,next).await.unwrap();tx.commit().await.unwrap();
        let deadline:time::OffsetDateTime=sqlx::query_scalar("SELECT due_at FROM media_refresh_intents WHERE id=$1")
            .bind(id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert!(deadline<=time::OffsetDateTime::now_utc()+time::Duration::seconds(11));
        assert!(deadline>time::OffsetDateTime::now_utc());
        let store=PgRefreshStore::new(pool.clone(),fx.app.key.clone());
        assert!(store.candidates(16,&[]).await.unwrap().is_empty(),"new work cannot bypass retry pacing");
        due(&pool,task).await;
        let work=store.load(id).await.unwrap().unwrap();assert!(store.start(&work).await.unwrap());
        store.settle(&work,RefreshOutcome::Accepted(time::OffsetDateTime::now_utc())).await.unwrap();
        let mut tx=pool.begin().await.unwrap();media_refresh::enqueue_on(&mut tx,task,next).await.unwrap();tx.commit().await.unwrap();
        assert_eq!(result(&pool,id).await,("accepted".into(),true,false));
        assert_eq!(media_refresh::pending_count(&pool).await.unwrap(),0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
