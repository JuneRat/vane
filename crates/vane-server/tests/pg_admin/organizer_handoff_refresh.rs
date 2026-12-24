//! The complete organizer -> library -> media chain across process restarts.
use super::*;
use vane_core::{entity::UpstreamUrl, secret::SecretString};
use vane_library::Store;
use vane_media::{MediaServer, ServerKind};

#[tokio::test]
#[ignore]
async fn organizer_refresh_waits_for_siblings_only_within_the_merge_window() {
    use vane_media::refresh::work::RefreshWorkStore;
    event_cases::with_event_database(|pool| async move {
        let (fx, _) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        vane_server::media::suspend_for_test(&fx.app).await;
        let (task, _, ids) = completed_model(&fx).await;
        assert_eq!(ids.len(), 2);
        let endpoint = MockServer::start().await;
        let server = MediaServer::register(
            "merge",
            ServerKind::Emby,
            UpstreamUrl::new(&endpoint.uri()).unwrap(),
            SecretString::new("fixture-key"),
            Some("merge.test"),
            None,
            vec![],
        )
        .unwrap();
        media_servers::insert(&pool, &server, &fx.app.key)
            .await
            .unwrap();
        media_servers::set_task_bindings(&pool, task.id(), &[(server.id(), Some("42"))])
            .await
            .unwrap();
        vane_db::repos::media_refresh::enqueue_on(
            &mut pool.acquire().await.unwrap(),
            task.id(),
            ids[0],
        )
        .await
        .unwrap();
        let store = vane_db::PgRefreshStore::new(pool.clone(), fx.app.key.clone());
        sqlx::query("UPDATE media_refresh_intents SET due_at=NOW()")
            .execute(&pool)
            .await
            .unwrap();
        assert!(store.candidates(16, &[]).await.unwrap().is_empty());
        sqlx::query(
            "UPDATE media_refresh_intents SET first_pending_at=NOW()-interval '91 seconds'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(store.candidates(16, &[]).await.unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn multi_video_subtitles_materialize_from_one_handoff_and_preserve_residue() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        suspend_periodic_for_test(&fx.app).await;
        vane_server::media::suspend_for_test(&fx.app).await;
        let (rule, _, _, _) = super::super::formats::setup_formats(&fx).await;
        let account: Uuid = sqlx::query_scalar("SELECT account_id FROM organizer_rules WHERE id=$1")
            .bind(rule).fetch_one(&pool).await.unwrap();
        let task = archive_task(&fx, AccountId::from_uuid(account)).await;
        let root = format!("{}/archive-sync", fx.root());
        let note = format!("{root}/manual-note.txt");
        std::fs::write(&note, b"operator-owned note").unwrap();
        // The organizer and materializer both verify the same subtitle facts.
        {
            let mut dirs = fx.storage.dirs.lock().unwrap();
            for entry in dirs.get_mut("50").unwrap() {
                match entry.id {
                    "100" => entry.pc = Some("multi-video-a"),
                    "102" => entry.pc = Some("multi-video-b"),
                    "101" | "103" => {
                        entry.size = 3;
                        entry.sha1 = Some("a9993e364706816aba3e25717850c26c9cd0d89d".into());
                    }
                    _ => {}
                }
            }
        }
        let download = MockServer::start().await;
        Mock::given(method("GET")).and(path("/subtitle"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"abc"))
            .expect(2).mount(&download).await;
        fx.storage.default_download(Box::leak(format!("{}/subtitle", download.uri()).into_boxed_str()), Some(7200));
        let mut instances = Vec::new();
        for kind in [ServerKind::Emby, ServerKind::Jellyfin] {
            let endpoint = MockServer::start().await;
            let server = MediaServer::register(&format!("multi-video-{}", kind.as_str()), kind,
                UpstreamUrl::new(&endpoint.uri()).unwrap(), SecretString::new("fixture-key"),
                Some(&format!("{}.multi-video.test", kind.as_str().to_lowercase())), None, vec![]).unwrap();
            media_servers::insert(&pool, &server, &fx.app.key).await.unwrap();
            instances.push((server.id(), endpoint));
        }
        media_servers::set_task_bindings(&pool, task.id(),
            &instances.iter().map(|(id, _)| (*id, Some("42"))).collect::<Vec<_>>()).await.unwrap();
        let (code, preview) = admin_call(fx.app.clone(), "POST",
            &format!("/api/v1/organizer/rules/{rule}/plan"), Some(TOKEN), None).await;
        assert_eq!(code, 200);
        assert_eq!(preview["items"][0]["files"].as_array().unwrap().len(), 4);
        let selected = preview["execution_supported_item_ids"].as_array().unwrap()
            .iter().map(|id| id.as_str().unwrap().to_owned()).collect();
        let provider = provider(&fx, &wire, Fault::None, 0, Arc::new(AtomicBool::new(false)), 0).await;
        enable_live(&fx, true).await;
        let execution = start_live(&fx, Uuid::parse_str(preview["run_id"].as_str().unwrap()).unwrap(),
            preview["plan_hash"].as_str().unwrap(), selected).await;
        let completed = wait_execution(&fx, execution).await;
        assert_eq!(completed.journal.snapshot().status, Status::Completed);
        assert_eq!(provider.calls.load(SeqCst), super::super::formats::WRITE_CALLS);
        enable_live(&fx, false).await;
        archive_chains(&fx, &completed);
        let requests = sync_request_ids(&pool, execution).await;
        assert_eq!(requests.len(), 1, "one archive directory yields one request, not one per video");
        fx.storage.ancestor_calls.lock().unwrap().clear();
        fx.storage.listing_calls.lock().unwrap().clear();
        dispatch_for_test(&fx.app, requests[0]).await.unwrap();
        wait_runs(&pool, task.id(), 1).await;
        assert!(until(|| async {
            vane_db::repos::library_requests::PgStore(pool.clone())
                .get(requests[0]).await.unwrap().unwrap().state() == vane_library::State::Succeeded
        }, Duration::from_secs(10)).await, "the request settles after the run and task lock");
        let request = vane_db::repos::library_requests::PgStore(pool.clone())
            .get(requests[0]).await.unwrap().unwrap();
        assert_eq!(request.state(), vane_library::State::Succeeded);
        let run = sync_runs::get(&pool, vane_core::ids::SyncRunId::from_uuid(requests[0])).await.unwrap().unwrap();
        assert_eq!(run.status, "COMPLETED");
        // No inline paths in this fixture: one fallback chain, no reread.
        assert_eq!(fx.storage.ancestor_calls.lock().unwrap().len(), 1);
        assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), 1);
        assert_eq!(run.stats["directory_requests"], 1);
        assert_eq!(run.stats["download_failures"], 0);
        assert_eq!(run.stats["materialization_incomplete"], false);
        let files: Vec<String> = sqlx::query_scalar("SELECT local_rel_path FROM media_files WHERE task_id=$1 AND status='ACTIVE' ORDER BY local_rel_path")
            .bind(task.id().as_uuid()).fetch_all(&pool).await.unwrap();
        assert_eq!(files, ["collection/clip-a.chs.srt", "collection/clip-a.strm",
            "collection/clip-b.en.ass", "collection/clip-b.strm"]);
        let bytes: Vec<_> = files.iter().map(|path| std::fs::read(format!("{root}/{path}")).unwrap()).collect();
        assert_eq!(bytes[0], b"abc");
        assert_eq!(bytes[2], b"abc");
        assert_ne!(bytes[1], bytes[3], "each video retains its own playback identity");
        {
            let dirs = fx.storage.dirs.lock().unwrap();
            assert_eq!(dirs["50"].iter().map(|entry| entry.id).collect::<Vec<_>>(), ["104", "105"]);
            assert_eq!(dirs["10"][0].id, "50");
        }
        let refresh: Vec<(Uuid, Uuid, String)> = sqlx::query_as("SELECT media_server_id,generation,last_result FROM media_refresh_intents WHERE task_id=$1 ORDER BY media_server_id")
            .bind(task.id().as_uuid()).fetch_all(&pool).await.unwrap();
        assert_eq!(refresh.len(), 2);
        assert!(sqlx::query_scalar::<_,bool>("SELECT bool_and(due_at<=NOW()+interval '5 seconds') FROM media_refresh_intents WHERE task_id=$1")
            .bind(task.id().as_uuid()).fetch_one(&pool).await.unwrap());
        assert!(refresh.iter().all(|(_, generation, result)| *generation == requests[0] && result == "pending"));
        for (_, endpoint) in &instances {
            assert!(endpoint.received_requests().await.unwrap().is_empty());
        }
        dispatch_for_test(&fx.app, requests[0]).await.unwrap();
        assert_eq!(sync_request_ids(&pool, execution).await, requests);
        assert_eq!(run_count(&fx, task.id()).await, 1);
        assert_eq!(provider.calls.load(SeqCst), super::super::formats::WRITE_CALLS);
        for (path, expected) in files.iter().zip(bytes) {
            assert_eq!(std::fs::read(format!("{root}/{path}")).unwrap(), expected);
        }
        assert_eq!(std::fs::read(&note).unwrap(), b"operator-owned note");
        assert!(!std::path::Path::new(&format!("{root}/collection/orphan.srt")).exists());
        assert!(!std::path::Path::new(&format!("{root}/collection/readme.txt")).exists());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn verified_organizer_handoff_survives_two_restarts_and_refreshes_both_instances_once() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        suspend_periodic_for_test(&fx.app).await;
        vane_server::media::suspend_for_test(&fx.app).await;
        let (account, _, preview, hash, selected) = setup(&fx).await;
        let task = archive_task(&fx, account).await;
        let library_root = format!("{}/archive-sync", fx.root());
        let owner_path = format!("{library_root}/manual-note.txt");
        std::fs::write(&owner_path, b"operator-owned note").unwrap();

        let mut instances = Vec::new();
        for (kind, name) in [(ServerKind::Emby, "emby"), (ServerKind::Jellyfin, "jellyfin")] {
            let endpoint = MockServer::start().await;
            let server = MediaServer::register(
                name,
                kind,
                UpstreamUrl::new(&endpoint.uri()).unwrap(),
                SecretString::new("handoff-refresh-key"),
                Some(&format!("{name}.handoff.test")),
                None,
                vec![],
            )
            .unwrap();
            media_servers::insert(&pool, &server, &fx.app.key).await.unwrap();
            if kind == ServerKind::Jellyfin {
                Mock::given(method("GET"))
                    .and(path("/Items"))
                    .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                        "Items": [{"Id": "existing-video"}], "TotalRecordCount": 1
                    })))
                    .mount(&endpoint)
                    .await;
            }
            let (auth_name, auth_value) =
                vane_media::http::auth_header(kind, "handoff-refresh-key").unwrap();
            Mock::given(method("POST"))
                .and(path(if kind == ServerKind::Emby {
                    "/emby/Items/42/Refresh"
                } else {
                    "/Items/42/Refresh"
                }))
                .and(wiremock::matchers::header(auth_name, auth_value.as_str()))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&endpoint)
                .await;
            instances.push((server.id(), endpoint));
        }
        let bindings: Vec<_> = instances.iter().map(|(id, _)| (*id, Some("42"))).collect();
        media_servers::set_task_bindings(&pool, task.id(), &bindings).await.unwrap();

        let provider = provider(&fx, &wire, Fault::None, 0, Arc::new(AtomicBool::new(false)), 0).await;
        enable_live(&fx, true).await;
        fx.app.reload_servers().await.unwrap();
        let execution = start_live(&fx, preview, &hash, selected).await;
        let completed = wait_execution(&fx, execution).await;
        assert_eq!(completed.journal.snapshot().status, Status::Completed);
        assert_eq!(provider.calls.load(SeqCst), 6);
        archive_chains(&fx, &completed);
        enable_live(&fx, false).await;
        let requests = sync_request_ids(&pool, execution).await;
        assert_eq!(requests.len(), 2);
        assert_eq!(run_count(&fx, task.id()).await, 0);
        for id in &requests {
            let saved = vane_db::repos::library_requests::PgStore(pool.clone())
                .get(*id).await.unwrap().unwrap();
            assert_eq!(saved.origin(), vane_library::Origin::Organizer);
            assert_eq!(saved.state(), vane_library::State::Waiting);
        }
        assert!(!journal::blocks_task(&pool, task.id().as_uuid()).await.unwrap());
        assert!(journal::checkpoint(&pool, &completed.plan, &completed.journal,
            completed.revision, &vane_server::library::revision_for_test(&fx.app)).await.is_err());
        assert_eq!(sync_request_ids(&pool, execution).await, requests);

        let env = fx.env.clone();
        let open115 = fx.app.open115.clone();
        let storage = fx.storage.clone();
        let events = fx.app.web115.clone();
        fx.app.shutdown(Duration::from_secs(1)).await;
        let Fixture { app: old, _dir, .. } = fx;
        drop(old);

        // The ordinary startup worker discovers the durable organizer requests.
        let first = bootstrap_app_with_services(env.clone(), open115.clone(), storage.clone(), Some(events.clone()), None).await;
        vane_server::media::suspend_for_test(&first).await;
        assert!(until(|| async {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_requests WHERE id=ANY($1) AND status='succeeded'")
                .bind(&requests).fetch_one(&pool).await.unwrap() == 2
        }, Duration::from_secs(15)).await);
        for id in &requests {
            let request = handoffs::get(&pool, *id).await.unwrap().unwrap();
            assert_eq!(request.status, HandoffStatus::Accepted);
            assert_eq!(request.sync_run_id, Some(*id));
            assert_eq!(handoffs::bound_run(&pool, &request.handoff).await.unwrap().unwrap()
                .status().unwrap(), SyncRunStatus::Completed);
            dispatch_for_test(&first, *id).await.unwrap();
        }
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sync_runs WHERE task_id=$1")
            .bind(task.id().as_uuid()).fetch_one(&pool).await.unwrap(), 2);
        let files: Vec<(Uuid, String)> = sqlx::query_as("SELECT id,$2 || '/' || local_rel_path FROM media_files WHERE task_id=$1 AND status='ACTIVE' ORDER BY id")
            .bind(task.id().as_uuid()).bind(&library_root).fetch_all(&pool).await.unwrap();
        assert_eq!(files.len(), 2);
        let bytes: Vec<_> = files.iter().map(|(_, path)| std::fs::read(path).unwrap()).collect();
        assert!(bytes.iter().all(|body| !body.is_empty()));
        assert_eq!(std::fs::read(&owner_path).unwrap(), b"operator-owned note");
        assert!(vane_db::repos::prewarm::get(&pool, task.id()).await.unwrap().is_none());
        let pending: Vec<(Uuid, Uuid, Option<Uuid>, String)> = sqlx::query_as(
            "SELECT media_server_id,generation,settled_generation,last_result FROM media_refresh_intents WHERE task_id=$1 ORDER BY media_server_id")
            .bind(task.id().as_uuid()).fetch_all(&pool).await.unwrap();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].1, pending[1].1);
        assert!(pending.iter().all(|(_, generation, settled, result)| requests.contains(generation) && settled.is_none() && result == "pending"));
        for (_, endpoint) in &instances {
            assert!(endpoint.received_requests().await.unwrap().is_empty());
        }
        first.shutdown(Duration::from_secs(1)).await;
        drop(first);

        // Advance only the isolated fixture's debounce; restart owns all dispatch.
        sqlx::query("UPDATE media_refresh_intents SET due_at=NOW()-interval '1 second' WHERE task_id=$1")
            .bind(task.id().as_uuid()).execute(&pool).await.unwrap();
        let second = bootstrap_app_with_services(env, open115, storage, Some(events), None).await;
        assert!(until(|| async {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM media_refresh_intents WHERE task_id=$1 AND generation=settled_generation AND sending_generation IS NULL AND last_result='accepted'")
                .bind(task.id().as_uuid()).fetch_one(&pool).await.unwrap() == 2
        }, Duration::from_secs(15)).await);
        let after: Vec<(Uuid, String)> = sqlx::query_as("SELECT id,$2 || '/' || local_rel_path FROM media_files WHERE task_id=$1 AND status='ACTIVE' ORDER BY id")
            .bind(task.id().as_uuid()).bind(&library_root).fetch_all(&pool).await.unwrap();
        assert_eq!(after, files);
        for ((_, path), expected) in files.iter().zip(bytes.iter()) {
            assert_eq!(std::fs::read(path).unwrap(), *expected);
        }
        assert_eq!(std::fs::read(&owner_path).unwrap(), b"operator-owned note");
        assert_eq!(provider.calls.load(SeqCst), 6);
        assert_eq!(sync_request_ids(&pool, execution).await, requests);
        assert_eq!(journal::get(&pool, execution).await.unwrap().unwrap().revision, completed.revision);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sync_runs WHERE task_id=$1")
            .bind(task.id().as_uuid()).fetch_one(&pool).await.unwrap(), 2);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing")
            .fetch_one(&pool).await.unwrap(), 0);
        for (_, endpoint) in &instances {
            let received = endpoint.received_requests().await.unwrap();
            assert_eq!(received.iter().filter(|request| request.method == "POST").count(), 1);
        }
        second.shutdown(Duration::from_secs(1)).await;
        drop(second);
        drop(_dir);
    }).await;
}
