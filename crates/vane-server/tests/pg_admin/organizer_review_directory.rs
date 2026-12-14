//! A reviewed mkdir keeps its identity, parent and all original uncertain facts.
use super::*;
use current_location_cases::{listen, post};
use vane_organizer::{ReviewMode, ReviewOptions};

fn options(receipt: bool, mode: ReviewMode) -> ReviewOptions<'static> {
    ReviewOptions {
        mode,
        directory: (!receipt).then_some("999"),
    }
}
fn request(
    stored: &journal::StoredExecution,
    receipt: bool,
    mode: ReviewMode,
) -> serde_json::Value {
    let mut body = json!({"mode":mode,"expected_revision":stored.revision,"expected_journal_hash":stored.journal.hash().unwrap()});
    if !receipt {
        body["directory_id"] = json!("999");
    }
    body
}
fn directory_world(stored: &journal::StoredExecution, receipt: bool) -> ExecutionWorld {
    ExecutionReview::scan_subject(&stored.journal, (!receipt).then_some("999"))
        .unwrap()
        .expected(true)
        .unwrap()
}

#[tokio::test]
#[ignore]
async fn current_directory_http_preserves_identity_claims_cancel_and_restart_protection() {
    for mode in [
        ReviewMode::CurrentDirectory,
        ReviewMode::CurrentDirectoryLocation,
    ] {
        for receipt in [false, true] {
            event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            let (task, stored) = unknown(&fx, 0, receipt).await;
            let provider = provider(
                &fx,
                &wire,
                Fault::None,
                0,
                Arc::new(AtomicBool::new(false)),
                0,
            )
            .await;
            let id = execution_id(&stored);
            journal::request_cancel(&pool, id).await.unwrap();
            let original = stored.journal.snapshot().clone();
            let claims = journal::claims(&pool, id).await.unwrap();
            let audit = journal::audit(&pool, id, -1, 100).await.unwrap();
            let mut world = directory_world(&stored, receipt);
            mirror(&fx, &world);
            let body = request(&stored, receipt, mode);
            let path = format!("/api/v1/organizer/executions/{id}");
            let (listener, base) = listen(&fx).await;
            let rule = Uuid::parse_str(&original.rule_id).unwrap();
            for (domain, key) in [
                (LockDomain::Organizer, rule),
                (LockDomain::SyncRoots, Uuid::nil()),
                (LockDomain::SyncTask, task.id().as_uuid()),
            ] {
                let guard = fx
                    .app
                    .locks
                    .try_acquire(domain, key)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    post(&base, &format!("{path}/review"), body.clone()).await.1["error"]["code"],
                    "organizer_busy"
                );
                guard.unlock().await.unwrap();
            }
            sqlx::query("UPDATE organizer_rules SET enabled=false,retired_at=now() WHERE id=$1")
                .bind(rule)
                .execute(&pool)
                .await
                .unwrap();
            let planned = inspect(&fx, &stored, (!receipt).then_some("999")).await;
            let (code, current) = post(&base, &format!("{path}/review"), body.clone()).await;
            assert_eq!(code, 200, "{current}");
            assert_eq!(current["review"]["version"], if mode == ReviewMode::CurrentDirectory {3} else {4});
            assert_eq!(current["review"]["position"], serde_json::to_value(mode).unwrap());
            assert_eq!(
                current["review"]["directory"],
                json!({"id":"999","source":if receipt {"receipt"} else {"operator"}})
            );
            assert_eq!(current["review"]["observed_mtime"], serde_json::Value::Null);
            assert_ne!(current["review_hash"], planned.hash().unwrap());
            let mut close = body.clone();
            close["kind"] = json!("abandon_reviewed");
            close["expected_review_hash"] = json!(planned.hash().unwrap());
            assert_eq!(
                post(&base, &format!("{path}/disposition"), close.clone())
                    .await
                    .1["error"]["code"],
                "organizer_review_changed"
            );
            close["expected_review_hash"] = current["review_hash"].clone();
            let mut wrong = close.clone();
            wrong.as_object_mut().unwrap().remove("mode");
            assert_eq!(
                post(&base, &format!("{path}/disposition"), wrong).await.1["error"]["code"],
                "organizer_review_changed"
            );
            for mode in [json!("invalid"), json!(true)] {
                let mut wrong = body.clone();
                wrong["mode"] = mode;
                assert_eq!(post(&base, &format!("{path}/review"), wrong).await.0, 400);
            }
            let mut wrong = close.clone();
            wrong["mode"] = json!(if mode == ReviewMode::CurrentDirectory {ReviewMode::CurrentDirectoryLocation} else {ReviewMode::CurrentDirectory});
            assert_eq!(post(&base, &format!("{path}/disposition"), wrong).await.1["error"]["code"], "organizer_review_changed");
            let mut wrong = body.clone();
            wrong["mode"] = json!("current_location");
            assert_ne!(post(&base, &format!("{path}/review"), wrong).await.0, 200);
            for directory in [
                json!("20"),
                json!("100"),
                json!("998"),
                json!(999),
                json!("0999"),
            ] {
                let mut wrong = body.clone();
                wrong["directory_id"] = directory;
                assert_ne!(post(&base, &format!("{path}/review"), wrong).await.0, 200);
            }
            let mut wrong = body.clone();
            wrong["kind"] = json!("abandon_remaining");
            assert_eq!(
                post(&base, &format!("{path}/disposition"), wrong).await.0,
                400
            );
            world.get_mut("999").unwrap().name = "管理员保留的空目录".into();
            if mode == ReviewMode::CurrentDirectoryLocation {world.get_mut("999").unwrap().parent_id="10".into();}
            mirror(&fx, &world);
            assert_eq!(
                post(&base, &format!("{path}/disposition"), close.clone())
                    .await
                    .1["error"]["code"],
                "organizer_review_changed"
            );
            let (code, current) = post(&base, &format!("{path}/review"), body.clone()).await;
            assert_eq!(code, 200, "{current}");
            assert_eq!(
                current["review"]["location"],
                json!({"parent_id":if mode == ReviewMode::CurrentDirectory {"20"} else {"10"},"name":"管理员保留的空目录"})
            );
            close["expected_review_hash"] = current["review_hash"].clone();
            let (code, closed) = post(&base, &format!("{path}/disposition"), close.clone()).await;
            assert_eq!(code, 200, "{closed}");
            let retained = journal::get(&pool, id).await.unwrap().unwrap();
            assert_eq!(retained.journal.snapshot(), &original);
            assert_eq!(retained.revision, stored.revision + 1);
            assert!(journal::cancel_requested(&pool, id).await.unwrap());
            assert_eq!(journal::claims(&pool, id).await.unwrap(), claims);
            assert_eq!(
                journal::audit(&pool, id, -1, 100).await.unwrap()["checkpoints"]
                    .as_array()
                    .unwrap()
                    .len(),
                audit["checkpoints"].as_array().unwrap().len() + 1
            );
            assert!(
                !journal::blocks_task(&pool, task.id().as_uuid())
                    .await
                    .unwrap()
            );
            assert!(!handoffs::captured(&pool, id).await.unwrap());
            assert!(sync_request_ids(&pool, id).await.is_empty());
            assert!(journal::request_resume(&pool, id).await.is_err());
            assert_eq!(
                fx.storage.dirs.lock().unwrap()[if mode == ReviewMode::CurrentDirectory {"20"} else {"10"}]
                    .iter()
                    .find(|e| e.id == "999")
                    .unwrap()
                    .name,
                "管理员保留的空目录"
            );
            let reads = fx.storage.listing_calls.lock().unwrap().len();
            fx.storage.dirs.lock().unwrap().clear();
            assert_eq!(
                post(&base, &format!("{path}/disposition"), close.clone())
                    .await
                    .1,
                closed
            );
            assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), reads);
            for mutation in 0..4 {
                let mut wrong = close.clone();
                match mutation {
                    0 => {
                        wrong.as_object_mut().unwrap().remove("mode");
                    }
                    1 => wrong["directory_id"] = json!("998"),
                    2 => wrong["expected_review_hash"] = json!("a".repeat(64)),
                    _ => wrong["mode"] = json!(if mode == ReviewMode::CurrentDirectory {ReviewMode::CurrentDirectoryLocation} else {ReviewMode::CurrentDirectory}),
                }
                assert_eq!(
                    post(&base, &format!("{path}/disposition"), wrong).await.1["error"]["code"],
                    "organizer_disposed"
                );
            }
            assert_eq!(provider.calls.load(SeqCst), 0);
            vane_db::repos::organizer_recovery::verify(&pool)
                .await
                .unwrap();
            drop(listener);
            fx.app.shutdown(Duration::from_secs(1)).await;
            let restarted = fixture(&pool).await;
            enable_live(&restarted, true).await;
            assert!(matches!(
                reserve_resume_live(&restarted.app, id).await,
                Err(ExecutionError::Disposed)
            ));
            restarted.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
        }
    }
}

#[tokio::test]
#[ignore]
async fn current_directory_rejects_scope_content_corruption_and_rolls_back_failed_closure() {
    for mode in [
        ReviewMode::CurrentDirectory,
        ReviewMode::CurrentDirectoryLocation,
    ] {
        event_cases::with_event_database(move |pool| async move {
        let fx = fixture(&pool).await;
        let (task, stored) = unknown(&fx, 0, false).await;
        let id = execution_id(&stored);
        let hash = stored.journal.hash().unwrap();
        let mut world = directory_world(&stored, false);
        world.get_mut("999").unwrap().name = "保留目录".into();
        if mode == ReviewMode::CurrentDirectoryLocation {world.get_mut("999").unwrap().parent_id="10".into();}
        for change in 0..8 {
            let mut bad = world.clone();
            match change {
                0 => bad.get_mut("999").unwrap().parent_id = "80".into(),
                1 => bad.get_mut("999").unwrap().is_dir = false,
                2 => bad.get_mut("999").unwrap().size_bytes = "1".into(),
                3 => bad.get_mut("999").unwrap().sha1 = Some("b".repeat(40)),
                4 => {bad.remove("999");},
                5 => {let file = bad.iter_mut().find(|(_, f)| !f.is_dir).unwrap().1; file.sha1=Some("b".repeat(40));},
                6 => {let mut extra=bad.values().find(|f| !f.is_dir).unwrap().clone();extra.parent_id="999".into();bad.insert("1000".into(),extra);},
                _ => {bad.get_mut("999").unwrap().parent_id="80".into();},
            }
            mirror(&fx, &bad);
            fx.storage.listing_calls.lock().unwrap().clear();
            assert!(inspect_unknown(&fx.app, id, stored.revision, &hash, options(false, mode)).await.is_err(), "{change}");
            if [0,1,2,3,4,7].contains(&change) {
                assert!(!fx.storage.listing_calls.lock().unwrap().iter().any(|(parent,_,_)| parent == "999"));
            }
            assert!(journal::blocks_task(&pool, task.id().as_uuid()).await.unwrap());
            assert!(dispositions::get(&pool,id).await.unwrap().is_none());
        }
        mirror(&fx, &world);
        let review=inspect_unknown(&fx.app,id,stored.revision,&hash,options(false, mode)).await.unwrap();
        let account = Uuid::parse_str(&stored.plan.snapshot().binding.as_ref().unwrap().account_id).unwrap();
        sqlx::query("UPDATE accounts SET status='DISABLED' WHERE id=$1").bind(account).execute(&pool).await.unwrap();
        assert!(abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),options(false, mode)).await.is_err());
        sqlx::query("UPDATE accounts SET status='ACTIVE' WHERE id=$1").bind(account).execute(&pool).await.unwrap();
        let ancestors = fx.storage.ancestors.lock().unwrap().clone();
        fx.storage.ancestors.lock().unwrap().as_mut().unwrap()[1].1[1].1 = "Replacement".into();
        assert!(abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),options(false, mode)).await.is_err());
        *fx.storage.ancestors.lock().unwrap() = ancestors;
        let audit=journal::audit(&pool,id,-1,100).await.unwrap();
        for table in ["organizer_execution_dispositions","organizer_execution_checkpoints","organizer_executions"] {
            let check=if table == "organizer_executions" {format!("revision <= {}",stored.revision)} else {"false".into()};
            sqlx::query(&format!("ALTER TABLE {table} ADD CONSTRAINT reject_directory CHECK ({check}) NOT VALID")).execute(&pool).await.unwrap();
            assert!(abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),options(false, mode)).await.is_err());
            assert!(dispositions::get(&pool,id).await.unwrap().is_none());
            assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().revision,stored.revision);
            assert_eq!(journal::audit(&pool,id,-1,100).await.unwrap(),audit);
            sqlx::query(&format!("ALTER TABLE {table} DROP CONSTRAINT reject_directory")).execute(&pool).await.unwrap();
        }
        let mut tx=pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM organizer_executions WHERE id=$1 FOR UPDATE").bind(id).fetch_one(&mut *tx).await.unwrap();
        let store=dispositions::PgReviewStore(pool.clone());
        let execution=store.load(id).await.unwrap().unwrap();
        let r=review.clone();
        let close=tokio::spawn(async move {store.close(id,&execution,&r).await});
        waiting(&pool,"SELECT revision,state_hash FROM organizer_executions%FOR UPDATE").await;
        close.abort();assert!(close.await.unwrap_err().is_cancelled());tx.rollback().await.unwrap();
        assert!(dispositions::get(&pool,id).await.unwrap().is_none());
        assert_eq!(journal::audit(&pool,id,-1,100).await.unwrap(),audit);
        abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),options(false, mode)).await.unwrap();
        let original:serde_json::Value=sqlx::query_scalar("SELECT disposition FROM organizer_execution_dispositions WHERE execution_id=$1").bind(id).fetch_one(&pool).await.unwrap();
        let closed_audit=journal::audit(&pool,id,-1,100).await.unwrap();
        for change in 0..7 {
            let mut corrupt=original.clone();
            match change {0=>corrupt["review"]["location"]["parent_id"]=json!("80"),1=>corrupt["review"]["version"]=json!(2),2=>corrupt["review"]["directory"]=serde_json::Value::Null,3=>corrupt["review"]["directory"]["source"]=json!("receipt"),4=>corrupt["review"]["observed_mtime"]=json!("2026-12-10T00:00:00Z"),5=>corrupt["review"]["location"]["name"]=json!("../outside"),_=>corrupt["review"]["world_hash"]=json!("a".repeat(64))}
            sqlx::query("UPDATE organizer_execution_dispositions SET disposition=$2 WHERE execution_id=$1").bind(id).bind(&corrupt).execute(&pool).await.unwrap();
            sqlx::query("UPDATE organizer_execution_checkpoints SET detail_json=jsonb_build_object('disposition',$2::jsonb) WHERE execution_id=$1 AND revision=$3").bind(id).bind(&corrupt).bind(stored.revision+1).execute(&pool).await.unwrap();
            assert!(journal::blocks_task(&pool,task.id().as_uuid()).await.is_err(),"{change}");
            assert!(vane_db::repos::organizer_recovery::verify(&pool).await.is_err(),"{change}");
        }
        sqlx::query("UPDATE organizer_execution_dispositions SET disposition=$2 WHERE execution_id=$1").bind(id).bind(&original).execute(&pool).await.unwrap();
        sqlx::query("UPDATE organizer_execution_checkpoints SET detail_json=jsonb_build_object('disposition',$2::jsonb) WHERE execution_id=$1 AND revision=$3").bind(id).bind(original).bind(stored.revision+1).execute(&pool).await.unwrap();
        assert_eq!(journal::audit(&pool,id,-1,100).await.unwrap(),closed_audit);
        vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();
        assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().journal.snapshot(),stored.journal.snapshot());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
    }
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL, Node.js and Playwright Chromium"]
async fn current_directory_browser_uses_real_http_csrf_and_persistent_disposition() {
    for mode in [
        ReviewMode::CurrentDirectory,
        ReviewMode::CurrentDirectoryLocation,
    ] {
        for receipt in [false, true] {
            event_cases::with_event_database(move |pool| async move {
            let (fx,wire)=fixture_with(&pool,|w|Box::pin(mount_instant_flow(w))).await;
            let (task,stored)=unknown(&fx,0,receipt).await;
            let provider=provider(&fx,&wire,Fault::None,0,Arc::new(AtomicBool::new(false)),0).await;
            let id=execution_id(&stored);
            journal::request_cancel(&pool,id).await.unwrap();
            let mut world=directory_world(&stored,receipt);
            world.get_mut("999").unwrap().name="浏览器接受目录名称".into();if mode == ReviewMode::CurrentDirectoryLocation {world.get_mut("999").unwrap().parent_id="10".into();}mirror(&fx,&world);
            let original=stored.journal.snapshot().clone();
            let audit=journal::audit(&pool,id,-1,100).await.unwrap();
            let (listener,base)=listen(&fx).await;
            let data=json!({"base":base,"execution_id":id,"revision":stored.revision,"journal_hash":stored.journal.hash().unwrap(),"receipt":receipt,"mode":mode});
            let output=tokio::process::Command::new("node").args(["--test","tests/organizer-review-directory.e2e.mjs"]).current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web")).env("VANE_ORGANIZER_REVIEW_FIXTURE",data.to_string()).output().await.unwrap();
            let stdout=String::from_utf8_lossy(&output.stdout);let stderr=String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(),"browser failed:\n{stdout}\n{stderr}");assert!(stdout.contains("pass 1"),"no browser test ran: {stdout}");
            let closed=dispositions::get(&pool,id).await.unwrap().unwrap();assert_eq!(closed.review().unwrap().mode(),mode);
            let retained=journal::get(&pool,id).await.unwrap().unwrap();assert_eq!(retained.journal.snapshot(),&original);assert_eq!(retained.revision,stored.revision+1);
            assert!(journal::cancel_requested(&pool,id).await.unwrap());assert_eq!(journal::claims(&pool,id).await.unwrap(),vec![task.id().as_uuid()]);
            assert_eq!(journal::audit(&pool,id,-1,100).await.unwrap()["checkpoints"].as_array().unwrap().len(),audit["checkpoints"].as_array().unwrap().len()+1);
            assert!(!journal::blocks_task(&pool,task.id().as_uuid()).await.unwrap());assert_eq!(provider.calls.load(SeqCst),0);assert!(!handoffs::captured(&pool,id).await.unwrap());
            vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();drop(listener);fx.app.shutdown(Duration::from_secs(1)).await;
        }).await;
        }
    }
}
