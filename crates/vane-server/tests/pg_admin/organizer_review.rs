//! Read-only effects and explicit closure against isolated PostgreSQL and a mutable provider.
use super::*;
use vane_organizer::{ExecutionReview, ExecutionWorld, ReviewStore};
use vane_server::organizer_execution::{abandon_reviewed, inspect_unknown};

#[path = "organizer_review_location.rs"]
mod current_location_cases;

#[path = "organizer_review_directory.rs"]
mod current_directory_cases;

#[path = "organizer_review_contents.rs"]
mod contents_cases;

fn mirror(fx: &Fixture, world: &ExecutionWorld) {
    let parents: std::collections::BTreeSet<_> = world
        .values()
        .map(|f| f.parent_id.as_str())
        .chain(["10", "20"])
        .chain(
            world
                .iter()
                .filter(|(_, f)| f.is_dir)
                .map(|(id, _)| id.as_str()),
        )
        .collect();
    for parent in parents {
        set_dir(
            &fx.storage,
            parent,
            world
                .iter()
                .filter(|(_, f)| f.parent_id == parent)
                .map(|(id, f)| SimpleEntry {
                    id: Box::leak(id.clone().into_boxed_str()),
                    name: f.name.clone(),
                    is_dir: f.is_dir,
                    size: f.size_bytes.parse().unwrap(),
                    sha1: f.sha1.clone(),
                    pc: Some("fixture"),
                })
                .collect(),
        );
    }
}
async fn unknown(fx: &Fixture, step: usize, receipt: bool) -> (SyncTask, journal::StoredExecution) {
    let (task, mut stored) = pending(fx).await;
    stored
        .journal
        .start(&stored.journal.expected(false).unwrap())
        .unwrap();
    save(fx, &mut stored).await;
    for _ in 0..step {
        verify_one(fx, &mut stored).await;
    }
    mirror(fx, &stored.journal.expected(false).unwrap());
    stored.journal.dispatch().unwrap();
    save(fx, &mut stored).await;
    if receipt {
        stored
            .journal
            .receipt((step == 0).then(|| "999".into()))
            .unwrap();
        save(fx, &mut stored).await;
    }
    stored
        .journal
        .stop(Status::NeedsReview, "uncertain_write")
        .unwrap();
    save(fx, &mut stored).await;
    enable_live(fx, false).await;
    (task, stored)
}
async fn inspect(
    fx: &Fixture,
    stored: &journal::StoredExecution,
    directory: Option<&str>,
) -> ExecutionReview {
    inspect_unknown(
        &fx.app,
        execution_id(stored),
        stored.revision,
        &stored.journal.hash().unwrap(),
        directory.into(),
    )
    .await
    .unwrap()
}

#[tokio::test]
#[ignore]
async fn review_mkdir_move_rename_before_after_closure_preserves_journal_and_never_writes() {
    for step in 0..3 {
        for after in [false, true] {
            for receipt in [false, true] {
                event_cases::with_event_database(move |pool| async move {
                    let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
                    let (task, stored) = unknown(&fx, step, receipt).await;
                    let p = provider(
                        &fx,
                        &wire,
                        Fault::None,
                        0,
                        Arc::new(AtomicBool::new(false)),
                        0,
                    )
                    .await;
                    let id = execution_id(&stored);
                    let overview = vane_db::repos::console::overview(&pool).await.unwrap();
                    assert_eq!(overview["counts"]["organizer_needs_review"], "1");
                    assert!(overview["alerts"].as_array().unwrap().iter().any(|alert| {
                        alert["kind"] == "organizer_needs_review"
                            && alert["entity_id"] == id.to_string()
                    }));
                    let original = stored.journal.snapshot().clone();
                    let directory = (step == 0 && after && !receipt).then_some("999");
                    if after {
                        let subject =
                            ExecutionReview::scan_subject(&stored.journal, directory).unwrap();
                        mirror(&fx, &subject.expected(true).unwrap());
                    }
                    // Inactive/retired rules retain the ability to inspect and close local evidence.
                    let rule = Uuid::parse_str(&original.rule_id).unwrap();
                    sqlx::query(
                        "UPDATE organizer_rules SET enabled=false,retired_at=now() WHERE id=$1",
                    )
                    .bind(rule)
                    .execute(&pool)
                    .await
                    .unwrap();
                    let review = inspect(&fx, &stored, directory).await;
                    assert_eq!(
                        review.snapshot().position,
                        if after {
                            vane_organizer::ReviewPosition::After
                        } else {
                            vane_organizer::ReviewPosition::Before
                        }
                    );
                    assert!(
                        journal::blocks_task(&pool, task.id().as_uuid())
                            .await
                            .unwrap()
                    );
                    assert!(dispositions::get(&pool, id).await.unwrap().is_none());
                    let hash = stored.journal.hash().unwrap();
                    let confirmed = review.hash().unwrap();
                    let closed = abandon_reviewed(
                        &fx.app,
                        id,
                        stored.revision,
                        &hash,
                        &confirmed,
                        directory.into(),
                    )
                    .await
                    .unwrap();
                    assert_eq!(
                        closed.snapshot().review.as_ref().unwrap().position,
                        review.snapshot().position
                    );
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
                    assert_eq!(
                        journal::claims(&pool, id).await.unwrap(),
                        vec![task.id().as_uuid()]
                    );
                    assert!(
                        !journal::blocks_task(&pool, task.id().as_uuid())
                            .await
                            .unwrap()
                    );
                    let overview = vane_db::repos::console::overview(&pool).await.unwrap();
                    assert_eq!(overview["counts"]["organizer_needs_review"], "0");
                    assert!(!handoffs::captured(&pool, id).await.unwrap());
                    assert!(sync_request_ids(&pool, id).await.is_empty());
                    assert!(journal::request_resume(&pool, id).await.is_err());
                    assert!(
                        dispositions::close(&pool, id, stored.revision, &hash)
                            .await
                            .is_err()
                    );
                    fx.storage.dirs.lock().unwrap().clear();
                    assert_eq!(
                        abandon_reviewed(
                            &fx.app,
                            id,
                            stored.revision,
                            &hash,
                            &confirmed,
                            directory.into()
                        )
                        .await
                        .unwrap(),
                        closed
                    );
                    assert_eq!(p.calls.load(SeqCst), 0);
                    vane_db::repos::organizer_recovery::verify(&pool)
                        .await
                        .unwrap();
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
}

#[tokio::test]
#[ignore]
async fn review_requires_directory_identity_and_rejects_incomplete_changed_or_extra_contents() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, stored) = unknown(&fx, 0, false).await;
        let id = execution_id(&stored);
        let hash = stored.journal.hash().unwrap();
        let subject = ExecutionReview::scan_subject(&stored.journal, Some("999")).unwrap();
        let world = subject.expected(true).unwrap();
        mirror(&fx, &world);
        assert!(matches!(
            inspect_unknown(&fx.app, id, stored.revision, &hash, None.into()).await,
            Err(ExecutionError::Review(
                vane_organizer::ReviewServiceError::Review(
                    vane_organizer::ReviewError::NeedsDirectoryIdentity
                )
            ))
        ));
        assert!(
            inspect_unknown(&fx.app, id, stored.revision, &hash, Some("998").into())
                .await
                .is_err()
        );
        let review = inspect(&fx, &stored, Some("999")).await;
        for change in 0..3 {
            let mut bad = world.clone();
            match change {
                0 => {
                    bad.remove("100");
                }
                1 => {
                    bad.get_mut("100").unwrap().sha1 = Some("b".repeat(40));
                }
                _ => {
                    let mut extra = bad["100"].clone();
                    extra.parent_id = "999".into();
                    bad.insert("1000".into(), extra);
                }
            }
            mirror(&fx, &bad);
            assert!(
                abandon_reviewed(
                    &fx.app,
                    id,
                    stored.revision,
                    &hash,
                    &review.hash().unwrap(),
                    Some("999").into()
                )
                .await
                .is_err()
            );
            assert!(dispositions::get(&pool, id).await.unwrap().is_none());
            assert!(
                journal::blocks_task(&pool, task.id().as_uuid())
                    .await
                    .unwrap()
            );
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn review_confirmation_rechecks_effects_and_current_account_and_root() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (_, stored) = unknown(&fx, 1, false).await;
        let id = execution_id(&stored);
        let hash = stored.journal.hash().unwrap();
        let before = stored.journal.expected(false).unwrap();
        let review = inspect(&fx, &stored, None).await;
        mirror(&fx, &stored.journal.expected(true).unwrap());
        assert!(matches!(
            abandon_reviewed(
                &fx.app,
                id,
                stored.revision,
                &hash,
                &review.hash().unwrap(),
                None.into()
            )
            .await,
            Err(ExecutionError::Review(
                vane_organizer::ReviewServiceError::ObservationChanged
            ))
        ));
        mirror(&fx, &before);
        let account =
            Uuid::parse_str(&stored.plan.snapshot().binding.as_ref().unwrap().account_id).unwrap();
        sqlx::query("UPDATE accounts SET status='DISABLED' WHERE id=$1")
            .bind(account)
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
                None.into()
            )
            .await
            .is_err()
        );
        sqlx::query("UPDATE accounts SET status='ACTIVE' WHERE id=$1")
            .bind(account)
            .execute(&pool)
            .await
            .unwrap();
        fx.storage.ancestors.lock().unwrap().as_mut().unwrap()[1].1[1].1 = "Replacement".into();
        assert!(
            abandon_reviewed(
                &fx.app,
                id,
                stored.revision,
                &hash,
                &review.hash().unwrap(),
                None.into()
            )
            .await
            .is_err()
        );
        assert!(dispositions::get(&pool, id).await.unwrap().is_none());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn review_closure_rolls_back_each_write_and_rejects_corrupt_review_on_recovery() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await; let (task, stored) = unknown(&fx,0,false).await;
        let id=execution_id(&stored); let hash=stored.journal.hash().unwrap(); let review=inspect(&fx,&stored,None).await;
        let audit=journal::audit(&pool,id,-1,100).await.unwrap();
        for table in ["organizer_execution_dispositions","organizer_execution_checkpoints"] {
            sqlx::query(&format!("ALTER TABLE {table} ADD CONSTRAINT reject_review CHECK(false) NOT VALID")).execute(&pool).await.unwrap();
            assert!(abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),None.into()).await.is_err());
            assert!(dispositions::get(&pool,id).await.unwrap().is_none()); assert_eq!(journal::audit(&pool,id,-1,100).await.unwrap(),audit);
            assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().revision,stored.revision);
            assert!(journal::blocks_task(&pool,task.id().as_uuid()).await.unwrap());
            sqlx::query(&format!("ALTER TABLE {table} DROP CONSTRAINT reject_review")).execute(&pool).await.unwrap();
        }
        abandon_reviewed(&fx.app,id,stored.revision,&hash,&review.hash().unwrap(),None.into()).await.unwrap();
        sqlx::query("UPDATE organizer_execution_dispositions SET disposition=jsonb_set(disposition,'{review,world_hash}','\"invalid\"') WHERE execution_id=$1").bind(id).execute(&pool).await.unwrap();
        assert!(journal::blocks_task(&pool,task.id().as_uuid()).await.is_err());
        assert!(vane_db::repos::organizer_recovery::verify(&pool).await.is_err());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn review_store_rechecks_account_after_waiting_for_row_lock() {
    for mode in [
        vane_organizer::ReviewMode::PlannedLayout,
        vane_organizer::ReviewMode::CurrentLocation,
        vane_organizer::ReviewMode::CurrentDirectory,
        vane_organizer::ReviewMode::CurrentDirectoryLocation,
    ] {
        event_cases::with_event_database(move |pool| async move {
            let fx = fixture(&pool).await;
            let (_, stored) = unknown(
                &fx,
                usize::from(mode == vane_organizer::ReviewMode::CurrentLocation),
                false,
            )
            .await;
            let id = execution_id(&stored);
            let directory = matches!(
                mode,
                vane_organizer::ReviewMode::CurrentDirectory
                    | vane_organizer::ReviewMode::CurrentDirectoryLocation
            )
            .then_some("999");
            if directory.is_some() {
                let subject = ExecutionReview::scan_subject(&stored.journal, directory).unwrap();
                mirror(&fx, &subject.expected(true).unwrap());
            }
            let review = inspect_unknown(
                &fx.app,
                id,
                stored.revision,
                &stored.journal.hash().unwrap(),
                vane_organizer::ReviewOptions { mode, directory },
            )
            .await
            .unwrap();
            let store = dispositions::PgReviewStore(pool.clone());
            let execution = store.load(id).await.unwrap().unwrap();
            let account =
                Uuid::parse_str(&stored.plan.snapshot().binding.as_ref().unwrap().account_id)
                    .unwrap();
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("UPDATE accounts SET status='DISABLED' WHERE id=$1")
                .bind(account)
                .execute(&mut *tx)
                .await
                .unwrap();
            let close = tokio::spawn(async move { store.close(id, &execution, &review).await });
            waiting(&pool, "SELECT status,driver_kind FROM accounts%FOR SHARE").await;
            tx.commit().await.unwrap();
            assert!(close.await.unwrap().is_err());
            assert!(dispositions::get(&pool, id).await.unwrap().is_none());
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn review_api_auth_validation_locks_and_confirmation_are_enforced() {
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await; let (task,stored)=unknown(&fx,0,false).await;
        let id=execution_id(&stored); let path=format!("/api/v1/organizer/executions/{id}/review");
        let body=json!({"expected_revision":stored.revision,"expected_journal_hash":stored.journal.hash().unwrap()});
        for token in [None,Some("wrong"),Some("webhook-test-only")] {
            assert_eq!(admin_call(fx.app.clone(),"POST",&path,token,Some(body.clone())).await.0,401);
        }
        for (field,value) in [("expected_revision",json!(-1)),("expected_journal_hash",json!("bad")),("directory_id",json!("01")),("force",json!(true))] {
            let mut bad=body.clone(); bad[field]=value;
            assert_eq!(admin_call(fx.app.clone(),"POST",&path,Some(TOKEN),Some(bad)).await.0,400);
        }
        let rule=Uuid::parse_str(&stored.journal.snapshot().rule_id).unwrap();
        for (domain,key) in [(LockDomain::Organizer,rule),(LockDomain::SyncRoots,Uuid::nil()),(LockDomain::SyncTask,task.id().as_uuid())] {
            let guard=fx.app.locks.try_acquire(domain,key).await.unwrap().unwrap();
            let (code,value)=admin_call(fx.app.clone(),"POST",&path,Some(TOKEN),Some(body.clone())).await;
            assert_eq!(code,409);assert_eq!(value["error"]["code"],"organizer_busy"); guard.unlock().await.unwrap();
        }
        let (code,preview)=admin_call(fx.app.clone(),"POST",&path,Some(TOKEN),Some(body.clone())).await;assert_eq!(code,200,"{preview}");
        let mut close=body.clone();close["kind"]=json!("abandon_reviewed");
        assert_eq!(close_api(&fx,id,close.clone()).await.0,400);
        close["expected_review_hash"]=json!("0".repeat(64));
        assert_eq!(close_api(&fx,id,close.clone()).await.1["error"]["code"],"organizer_review_changed");
        close["expected_review_hash"]=preview["review_hash"].clone();
        let (code,closed)=close_api(&fx,id,close.clone()).await;assert_eq!(code,200,"{closed}");
        assert_eq!(close_api(&fx,id,close).await.1,closed);
        assert_eq!(admin_call(fx.app.clone(),"POST",&path,Some(TOKEN),Some(body)).await.0,409);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
