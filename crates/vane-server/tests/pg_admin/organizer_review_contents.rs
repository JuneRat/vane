//! A nonempty mkdir accepts only its originally planned direct file members.
use super::*;
use current_location_cases::{listen, post};
use vane_organizer::{ExecutionCommand, ReviewMode, ReviewOptions};

fn options(receipt: bool) -> ReviewOptions<'static> {
    ReviewOptions {
        mode: ReviewMode::CurrentDirectoryContents,
        directory: (!receipt).then_some("999"),
    }
}
fn world(stored: &journal::StoredExecution, receipt: bool) -> (ExecutionWorld, String) {
    let mut world = ExecutionReview::scan_subject(&stored.journal, options(receipt).directory)
        .unwrap()
        .expected(true)
        .unwrap();
    let file = stored
        .journal
        .commands()
        .iter()
        .find_map(|c| match c {
            ExecutionCommand::MoveFile {
                file_id,
                directory_step: Some(0),
            } => Some(file_id.clone()),
            _ => None,
        })
        .unwrap();
    world.get_mut(&file).unwrap().parent_id = "999".into();
    (world, file)
}
fn request(stored: &journal::StoredExecution, receipt: bool) -> serde_json::Value {
    let mut body = json!({"mode":"current_directory_contents","expected_revision":stored.revision,"expected_journal_hash":stored.journal.hash().unwrap()});
    if !receipt {
        body["directory_id"] = json!("999");
    }
    body
}

#[tokio::test]
#[ignore]
async fn directory_contents_http_preserves_unknown_facts_and_requires_fresh_membership() {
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
            let audit = journal::audit(&pool, id, -1, 100).await.unwrap();
            let claims = journal::claims(&pool, id).await.unwrap();
            let (mut current, file) = world(&stored, receipt);
            mirror(&fx, &current);
            let (listener, base) = listen(&fx).await;
            let path = format!("/api/v1/organizer/executions/{id}");
            let body = request(&stored, receipt);
            for (domain, key) in [
                (
                    LockDomain::Organizer,
                    Uuid::parse_str(&original.rule_id).unwrap(),
                ),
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
            let (status, review) = post(&base, &format!("{path}/review"), body.clone()).await;
            assert_eq!(status, 200, "{review}");
            assert_eq!(review["review"]["version"], 5);
            assert_eq!(review["review"]["files"][0]["id"], file);
            assert_eq!(review["review"]["files"][0]["name"], current[&file].name);
            assert_eq!(
                review["review"]["directory"],
                json!({"id":"999","source":if receipt {"receipt"} else {"operator"}})
            );
            let mut close = body.clone();
            close["kind"] = json!("abandon_reviewed");
            close["expected_review_hash"] = review["review_hash"].clone();
            for mode in [
                "planned_layout",
                "current_directory",
                "current_directory_location",
                "current_location",
            ] {
                let mut wrong = close.clone();
                wrong["mode"] = json!(mode);
                assert_ne!(
                    post(&base, &format!("{path}/disposition"), wrong).await.0,
                    200
                );
            }
            let mut empty = current.clone();
            empty.get_mut(&file).unwrap().parent_id = stored.journal.expected(false).unwrap()
                [&file]
                .parent_id
                .clone();
            mirror(&fx, &empty);
            assert_ne!(
                post(&base, &format!("{path}/disposition"), close.clone())
                    .await
                    .0,
                200
            );
            assert!(dispositions::get(&pool, id).await.unwrap().is_none());
            // Full layout evidence changes even when the file remains present.
            current.get_mut(&file).unwrap().name = "Changed.mp4".into();
            mirror(&fx, &current);
            assert_ne!(
                post(&base, &format!("{path}/review"), body.clone()).await.0,
                200
            );
            current.get_mut(&file).unwrap().name =
                stored.journal.expected(false).unwrap()[&file].name.clone();
            mirror(&fx, &current);
            let (status, closed) = post(&base, &format!("{path}/disposition"), close.clone()).await;
            assert_eq!(status, 200, "{closed}");
            assert_eq!(
                journal::get(&pool, id)
                    .await
                    .unwrap()
                    .unwrap()
                    .journal
                    .snapshot(),
                &original
            );
            assert_eq!(
                journal::get(&pool, id).await.unwrap().unwrap().revision,
                stored.revision + 1
            );
            assert_eq!(journal::claims(&pool, id).await.unwrap(), claims);
            assert!(journal::cancel_requested(&pool, id).await.unwrap());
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
            let reads = fx.storage.listing_calls.lock().unwrap().len();
            fx.storage.dirs.lock().unwrap().clear();
            assert_eq!(
                post(&base, &format!("{path}/disposition"), close.clone())
                    .await
                    .1,
                closed
            );
            assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), reads);
            close["mode"] = json!("current_directory");
            assert_eq!(
                post(&base, &format!("{path}/disposition"), close).await.1["error"]["code"],
                "organizer_disposed"
            );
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

#[tokio::test]
#[ignore]
async fn directory_contents_rejects_nested_foreign_binding_changes_and_corrupt_restore_evidence() {
    event_cases::with_event_database(|pool|async move {
        let fx=fixture(&pool).await;let (task,stored)=unknown(&fx,0,false).await;
        let id=execution_id(&stored);let hash=stored.journal.hash().unwrap();let (valid,file)=world(&stored,false);
        for change in 0..6 {
            let mut bad=valid.clone();match change {
                0=>{let mut child=bad[&file].clone();child.is_dir=true;bad.insert("1000".into(),child);},
                1=>{bad.insert("1000".into(),bad[&file].clone());},
                2=>bad.get_mut(&file).unwrap().sha1=Some("b".repeat(40)),
                3=>bad.get_mut("999").unwrap().parent_id="10".into(),
                4=>bad.get_mut("999").unwrap().name="Changed".into(),
                _=>{let other=bad.iter_mut().find(|(id,f)|*id!=&file && !f.is_dir).unwrap().1;other.parent_id="999".into();},
            }
            mirror(&fx,&bad);fx.storage.listing_calls.lock().unwrap().clear();
            assert!(inspect_unknown(&fx.app,id,stored.revision,&hash,options(false)).await.is_err(),"{change}");
            assert!(!fx.storage.listing_calls.lock().unwrap().iter().any(|(parent,_,_)|parent=="1000"));
            if [3,4].contains(&change) {assert!(!fx.storage.listing_calls.lock().unwrap().iter().any(|(parent,_,_)|parent=="999"));}
            assert!(journal::blocks_task(&pool,task.id().as_uuid()).await.unwrap());
        }
        mirror(&fx,&valid);let review=inspect_unknown(&fx.app,id,stored.revision,&hash,options(false)).await.unwrap();
        let account=Uuid::parse_str(&stored.plan.snapshot().binding.as_ref().unwrap().account_id).unwrap();
        sqlx::query("UPDATE accounts SET status='DISABLED' WHERE id=$1").bind(account).execute(&pool).await.unwrap();
        assert!(abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),options(false)).await.is_err());
        sqlx::query("UPDATE accounts SET status='ACTIVE' WHERE id=$1").bind(account).execute(&pool).await.unwrap();
        let ancestors = fx.storage.ancestors.lock().unwrap().clone();
        fx.storage.ancestors.lock().unwrap().as_mut().unwrap()[1].1[1].1 = "Replacement".into();
        assert!(abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),options(false)).await.is_err());
        *fx.storage.ancestors.lock().unwrap() = ancestors;
        let audit=journal::audit(&pool,id,-1,100).await.unwrap();
        for table in ["organizer_execution_dispositions","organizer_execution_checkpoints","organizer_executions"] {
            let check=if table=="organizer_executions" {format!("revision <= {}",stored.revision)}else{"false".into()};
            sqlx::query(&format!("ALTER TABLE {table} ADD CONSTRAINT reject_contents CHECK ({check}) NOT VALID")).execute(&pool).await.unwrap();
            assert!(abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),options(false)).await.is_err());
            assert!(dispositions::get(&pool,id).await.unwrap().is_none());
            assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().revision,stored.revision);
            assert_eq!(journal::audit(&pool,id,-1,100).await.unwrap(),audit);
            sqlx::query(&format!("ALTER TABLE {table} DROP CONSTRAINT reject_contents")).execute(&pool).await.unwrap();
        }
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM organizer_executions WHERE id=$1 FOR UPDATE")
            .bind(id).fetch_one(&mut *tx).await.unwrap();
        let store = dispositions::PgReviewStore(pool.clone());
        let execution = store.load(id).await.unwrap().unwrap();
        let checked = review.clone();
        let close = tokio::spawn(async move { store.close(id, &execution, &checked).await });
        waiting(&pool,"SELECT revision,state_hash FROM organizer_executions%FOR UPDATE").await;
        close.abort();
        assert!(close.await.unwrap_err().is_cancelled());
        tx.rollback().await.unwrap();
        assert!(dispositions::get(&pool,id).await.unwrap().is_none());
        assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().revision,stored.revision);
        assert_eq!(journal::audit(&pool,id,-1,100).await.unwrap(),audit);
        assert!(journal::blocks_task(&pool,task.id().as_uuid()).await.unwrap());
        abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),options(false)).await.unwrap();
        let original:serde_json::Value=sqlx::query_scalar("SELECT disposition FROM organizer_execution_dispositions WHERE execution_id=$1").bind(id).fetch_one(&pool).await.unwrap();
        for change in 0..7 {
            let mut bad=original.clone();match change {
                0=>bad["review"]["files"]=json!([]),1=>bad["review"]["files"][0]["id"]=json!("1000"),
                2=>bad["review"]["files"][0]["name"]=json!("Changed.mp4"),3=>bad["review"]["files"][0]["sha1"]=json!("b".repeat(40)),
                4=>{bad["review"]["version"]=json!(4);bad["review"]["position"]=json!("current_directory_location");},
                5=>bad["review"]["files"][0]["mtime"]=json!("invalid"),_=>bad["review"]["location"]["parent_id"]=json!("10"),
            }
            sqlx::query("UPDATE organizer_execution_dispositions SET disposition=$2 WHERE execution_id=$1").bind(id).bind(&bad).execute(&pool).await.unwrap();
            sqlx::query("UPDATE organizer_execution_checkpoints SET detail_json=jsonb_build_object('disposition',$2::jsonb) WHERE execution_id=$1 AND revision=$3").bind(id).bind(&bad).bind(stored.revision+1).execute(&pool).await.unwrap();
            assert!(journal::blocks_task(&pool,task.id().as_uuid()).await.is_err(),"{change}");
            assert!(vane_db::repos::organizer_recovery::verify(&pool).await.is_err(),"{change}");
        }
        sqlx::query("UPDATE organizer_execution_dispositions SET disposition=$2 WHERE execution_id=$1").bind(id).bind(&original).execute(&pool).await.unwrap();
        sqlx::query("UPDATE organizer_execution_checkpoints SET detail_json=jsonb_build_object('disposition',$2::jsonb) WHERE execution_id=$1 AND revision=$3").bind(id).bind(original).bind(stored.revision+1).execute(&pool).await.unwrap();
        vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();
        assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().journal.snapshot(),stored.journal.snapshot());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL, Node.js and Playwright Chromium"]
async fn directory_contents_browser_uses_real_http_csrf_and_persistent_disposition() {
    for receipt in [false, true] {
        event_cases::with_event_database(move |pool|async move {
            let (fx,wire)=fixture_with(&pool,|w|Box::pin(mount_instant_flow(w))).await;
            let (task,stored)=unknown(&fx,0,receipt).await;
            let provider=provider(&fx,&wire,Fault::None,0,Arc::new(AtomicBool::new(false)),0).await;
            let id=execution_id(&stored);journal::request_cancel(&pool,id).await.unwrap();
            let (current,file)=world(&stored,receipt);mirror(&fx,&current);
            let original=stored.journal.snapshot().clone();let audit=journal::audit(&pool,id,-1,100).await.unwrap();
            let (listener,base)=listen(&fx).await;
            let data=json!({"base":base,"execution_id":id,"revision":stored.revision,"journal_hash":stored.journal.hash().unwrap(),"receipt":receipt,"mode":"current_directory_contents","directory_name":current["999"].name,"file_name":current[&file].name});
            let output=tokio::process::Command::new("node").args(["--test","tests/organizer-review-directory.e2e.mjs"]).current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web")).env("VANE_ORGANIZER_REVIEW_FIXTURE",data.to_string()).output().await.unwrap();
            let stdout=String::from_utf8_lossy(&output.stdout);let stderr=String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(),"browser failed:\n{stdout}\n{stderr}");assert!(stdout.contains("pass 1"),"no browser test ran: {stdout}");
            let closed=dispositions::get(&pool,id).await.unwrap().unwrap();assert_eq!(closed.review().unwrap().mode(),ReviewMode::CurrentDirectoryContents);
            let retained=journal::get(&pool,id).await.unwrap().unwrap();assert_eq!(retained.journal.snapshot(),&original);assert_eq!(retained.revision,stored.revision+1);
            assert!(journal::cancel_requested(&pool,id).await.unwrap());assert_eq!(journal::claims(&pool,id).await.unwrap(),vec![task.id().as_uuid()]);
            assert_eq!(journal::audit(&pool,id,-1,100).await.unwrap()["checkpoints"].as_array().unwrap().len(),audit["checkpoints"].as_array().unwrap().len()+1);
            assert!(!journal::blocks_task(&pool,task.id().as_uuid()).await.unwrap());assert_eq!(provider.calls.load(SeqCst),0);assert!(!handoffs::captured(&pool,id).await.unwrap());
            vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();drop(listener);fx.app.shutdown(Duration::from_secs(1)).await;
        }).await;
    }
}
