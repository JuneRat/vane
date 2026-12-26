//! Explicit local closure; all cloud effects below are deterministic journal models.
use super::*;
use vane_db::repos::organizer_dispositions as dispositions;
use vane_server::organizer_execution::{ExecutionError, abandon_remaining, reserve_resume_live};

async fn pending(fx: &Fixture) -> (SyncTask, journal::StoredExecution) {
    suspend_periodic_for_test(&fx.app).await;
    vane_server::library::suspend_for_test(&fx.app).await;
    let (account, _, preview, hash, selected) = setup(fx).await;
    let task = archive_task(fx, account).await;

    let reserved =
        vane_server::organizer_execution::prepare_live(&fx.app, preview, &hash, selected)
            .await
            .unwrap();
    (task, reserved.release().await.unwrap())
}
async fn save(fx: &Fixture, stored: &mut journal::StoredExecution) {
    stored.revision = journal::checkpoint(
        &fx.app.pool,
        &stored.plan,
        &stored.journal,
        stored.revision,
        &vane_server::library::revision_for_test(&fx.app),
    )
    .await
    .unwrap();
}
async fn verify_one(fx: &Fixture, stored: &mut journal::StoredExecution) {
    let create = matches!(
        stored.journal.current(),
        Some(ExecutionCommand::CreateDirectory { .. })
    );
    stored.journal.dispatch().unwrap();
    save(fx, stored).await;
    stored
        .journal
        .receipt(create.then(|| (900 + stored.journal.current_index().unwrap()).to_string()))
        .unwrap();
    save(fx, stored).await;
    stored
        .journal
        .observe_after(&stored.journal.expected(true).unwrap())
        .unwrap();
    save(fx, stored).await;
}
fn request(stored: &journal::StoredExecution) -> serde_json::Value {
    json!({"kind":"abandon_remaining","expected_revision":stored.revision,"expected_journal_hash":stored.journal.hash().unwrap()})
}
async fn close_api(fx: &Fixture, id: Uuid, body: serde_json::Value) -> (u16, serde_json::Value) {
    admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/organizer/executions/{id}/disposition"),
        Some(TOKEN),
        Some(body),
    )
    .await
}

#[tokio::test]
#[ignore]
async fn disposition_cancelled_preserves_claims_and_audit_releases_new_scopes_and_survives_restart()
{
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, mut stored) = pending(&fx).await;
        let id = execution_id(&stored);
        journal::request_cancel(&pool, id).await.unwrap();
        stored.journal.stop(Status::Cancelled, "admission_denied").unwrap(); save(&fx, &mut stored).await;
        let original = stored.journal.snapshot().clone(); let hash = stored.journal.hash().unwrap(); let revision = stored.revision;
        assert!(journal::blocks_task(&pool, task.id().as_uuid()).await.unwrap());
        let body = request(&stored);
        for token in [None, Some("wrong-admin"), Some("webhook-test-only"), Some("sidecar-test-only")] {
            assert_eq!(admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/executions/{id}/disposition"),token,Some(body.clone())).await.0,401);
        }
        for bad in [json!({"kind":"force_ignore","expected_revision":revision,"expected_journal_hash":hash}), json!({"kind":"abandon_remaining","expected_revision":-1,"expected_journal_hash":hash}), json!({"kind":"abandon_remaining","expected_revision":revision,"expected_journal_hash":hash,"steps":[]})] {
            assert_eq!(close_api(&fx,id,bad).await.0,400);
        }
        let mut changed=body.clone();changed["expected_revision"]=json!(revision+1);
        assert_eq!(close_api(&fx,id,changed).await.1["error"]["code"],"organizer_revision_changed");
        let mut changed=body.clone();changed["expected_journal_hash"]=json!("0".repeat(64));
        assert_eq!(close_api(&fx,id,changed).await.0,409);

        let (status,value)=close_api(&fx,id,body.clone()).await; assert_eq!(status,200,"{value}");
        assert_eq!(close_api(&fx,id,body).await,(status,value.clone()));
        let closed=journal::get(&pool,id).await.unwrap().unwrap();
        assert_eq!(closed.revision,revision+1);assert_eq!(closed.journal.snapshot(),&original);assert!(closed.cancel_requested);
        assert_eq!(journal::claims(&pool,id).await.unwrap(),vec![task.id().as_uuid()]);
        assert!(!journal::blocks_task(&pool,task.id().as_uuid()).await.unwrap());
        let later=SyncTask::create("later",task.account_id(),FileId::new("0").unwrap(),"/",&format!("{}/later",fx.root()),&[],240).unwrap();
        sync_tasks::insert(&pool,&later).await.unwrap();assert!(!journal::blocks_task(&pool,later.id().as_uuid()).await.unwrap());
        let reservation=fx.app.engine.reserve_fixed_path(task.id(),SyncRunId::generate(),"ABP-123",&FileId::new("901").unwrap()).await.unwrap();drop(reservation);
        assert!(sync_request_ids(&pool,id).await.is_empty());assert!(!handoffs::captured(&pool,id).await.unwrap());
        for path in [format!("/api/v1/organizer/executions/{id}"),format!("/api/v1/organizer/runs/{}",original.preview_run_id),format!("/api/v1/organizer/executions?rule_id={}",original.rule_id)] {
            let (status,v)=admin_call(fx.app.clone(),"GET",&path,Some(TOKEN),None).await;assert_eq!(status,200);
            let e=if path.contains('?'){&v["executions"][0]}else if path.contains("/runs/"){&v["execution"]}else{&v};
            assert_eq!(e["disposition"],value["disposition"]);assert_eq!(e["status"],"CANCELLED");assert_eq!(e["journal_hash"],hash);
        }
        assert!(journal::checkpoint(&pool,&closed.plan,&closed.journal,closed.revision,&"0".repeat(64)).await.is_err());
        assert!(journal::request_resume(&pool,id).await.is_err());
        assert!(dispositions::get(&pool,id).await.unwrap().is_some());
        fx.app.shutdown(Duration::from_secs(1)).await;
        let restarted=fixture(&pool).await;
        assert!(matches!(reserve_resume_live(&restarted.app,id).await,Err(ExecutionError::Disposed)));
        assert!(resume_offline(&restarted.app,id,Arc::new(AtomicBool::new(false))).await.is_err());
        assert!(!journal::blocks_task(&pool,task.id().as_uuid()).await.unwrap());
        restarted.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn disposition_preserves_verified_prefix_and_definite_refusal_without_complete_handoff() {
    for refused in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let fx = fixture(&pool).await;
            let (task, mut stored) = pending(&fx).await;
            stored
                .journal
                .start(&stored.journal.expected(false).unwrap())
                .unwrap();
            save(&fx, &mut stored).await;
            verify_one(&fx, &mut stored).await;
            if refused {
                stored.journal.dispatch().unwrap();
                save(&fx, &mut stored).await;
                stored
                    .journal
                    .refused(&stored.journal.expected(false).unwrap(), false)
                    .unwrap();
            } else {
                stored
                    .journal
                    .stop(Status::Cancelled, "admission_denied")
                    .unwrap();
            }
            save(&fx, &mut stored).await;
            let original = stored.journal.snapshot().clone();
            let id = execution_id(&stored);
            abandon_remaining(
                &fx.app,
                id,
                stored.revision,
                &stored.journal.hash().unwrap(),
            )
            .await
            .unwrap();
            let result = journal::get(&pool, id).await.unwrap().unwrap();
            assert_eq!(result.journal.snapshot(), &original);
            assert_eq!(original.steps[0].status, StepStatus::Verified);
            assert!(
                original
                    .steps
                    .iter()
                    .any(|s| s.status == StepStatus::Pending)
            );
            assert!(!handoffs::captured(&pool, id).await.unwrap());
            assert!(sync_request_ids(&pool, id).await.is_empty());
            assert!(
                !journal::blocks_task(&pool, task.id().as_uuid())
                    .await
                    .unwrap()
            );
            assert!(dispositions::get(&pool, id).await.unwrap().is_some());
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn disposition_allows_abandoning_inflight_and_rejects_completed_execution() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, mut stored) = pending(&fx).await;
        let id = execution_id(&stored);
        stored
            .journal
            .start(&stored.journal.expected(false).unwrap())
            .unwrap();
        save(&fx, &mut stored).await;
        stored.journal.dispatch().unwrap();
        save(&fx, &mut stored).await;
        let (status, closed) = close_api(&fx, id, request(&stored)).await;
        assert_eq!(status, 200, "{closed}");
        assert!(
            !journal::blocks_task(&pool, task.id().as_uuid())
                .await
                .unwrap()
        );
        assert!(dispositions::get(&pool, id).await.unwrap().is_some());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;

    // A completed execution cannot be abandoned.
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (_, _, preview2, hash2, selected2) = setup(&fx).await;

        let mut stored2 =
            vane_server::organizer_execution::prepare_live(&fx.app, preview2, &hash2, selected2)
                .await
                .unwrap()
                .release()
                .await
                .unwrap();
        let id2 = execution_id(&stored2);
        stored2
            .journal
            .start(&stored2.journal.expected(false).unwrap())
            .unwrap();
        save(&fx, &mut stored2).await;
        while stored2.journal.current().is_some() {
            verify_one(&fx, &mut stored2).await;
        }
        assert_eq!(stored2.journal.snapshot().status, Status::Completed);
        assert_eq!(
            close_api(&fx, id2, request(&stored2)).await.1["error"]["code"],
            "organizer_disposition_ineligible"
        );
        assert!(dispositions::get(&pool, id2).await.unwrap().is_none());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn disposition_and_resume_share_rule_root_and_task_admission_locks() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, stored) = pending(&fx).await;
        let id = execution_id(&stored);
        let hash = stored.journal.hash().unwrap();
        let rule = Uuid::parse_str(&stored.journal.snapshot().rule_id).unwrap();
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
            assert!(matches!(
                abandon_remaining(&fx.app, id, stored.revision, &hash).await,
                Err(ExecutionError::Busy)
            ));
            guard.unlock().await.unwrap();
        }
        let resume = reserve_resume_live(&fx.app, id).await.unwrap();
        assert!(matches!(
            abandon_remaining(&fx.app, id, stored.revision, &hash).await,
            Err(ExecutionError::Busy)
        ));
        resume.release().await.unwrap();
        let (a, b) = tokio::join!(
            abandon_remaining(&fx.app, id, stored.revision, &hash),
            abandon_remaining(&fx.app, id, stored.revision, &hash)
        );
        assert!(a.is_ok() || b.is_ok());
        for result in [a, b] {
            assert!(result.is_ok() || matches!(result, Err(ExecutionError::Busy)));
        }
        assert!(matches!(
            reserve_resume_live(&fx.app, id).await,
            Err(ExecutionError::Disposed)
        ));
        assert_eq!(
            journal::get(&pool, id).await.unwrap().unwrap().revision,
            stored.revision + 1
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn disposition_transaction_rolls_back_record_and_revision_on_insert_failure() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, stored) = pending(&fx).await;
        let id = execution_id(&stored);
        let hash = stored.journal.hash().unwrap();
        sqlx::query(
            "ALTER TABLE organizer_execution_dispositions ADD CONSTRAINT reject_disposition CHECK(false) NOT VALID",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            abandon_remaining(&fx.app, id, stored.revision, &hash)
                .await
                .is_err()
        );
        assert!(dispositions::get(&pool, id).await.unwrap().is_none());
        assert_eq!(
            journal::get(&pool, id).await.unwrap().unwrap().revision,
            stored.revision
        );
        assert!(
            journal::blocks_task(&pool, task.id().as_uuid())
                .await
                .unwrap()
        );
        sqlx::query(
            "ALTER TABLE organizer_execution_dispositions DROP CONSTRAINT reject_disposition",
        )
        .execute(&pool)
        .await
        .unwrap();
        abandon_remaining(&fx.app, id, stored.revision, &hash)
            .await
            .unwrap();
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn disposition_corruption_cannot_release_claims() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, stored) = pending(&fx).await;
        let id = execution_id(&stored);
        let d = abandon_remaining(
            &fx.app,
            id,
            stored.revision,
            &stored.journal.hash().unwrap(),
        )
        .await
        .unwrap();
        let original = serde_json::to_value(d.snapshot()).unwrap();
        for field in [
            "version",
            "kind",
            "execution_id",
            "preview_run_id",
            "rule_id",
            "environment",
            "closed_revision",
            "journal_hash",
        ] {
            let mut value = original.clone();
            value[field] = json!("invalid");
            sqlx::query(
                "UPDATE organizer_execution_dispositions SET disposition=$2 WHERE execution_id=$1",
            )
            .bind(id)
            .bind(value)
            .execute(&pool)
            .await
            .unwrap();
            assert!(
                journal::blocks_task(&pool, task.id().as_uuid())
                    .await
                    .is_err()
            );
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

async fn waiting(pool: &PgPool, pattern: &str) {
    tokio::time::timeout(Duration::from_secs(5),async{loop{
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE $1").bind(pattern).fetch_one(pool).await.unwrap();
        if count>0{return;}tokio::time::sleep(Duration::from_millis(10)).await;
    }}).await.unwrap();
}
#[tokio::test]
#[ignore]
async fn disposition_revision_fences_a_checkpoint_already_waiting_on_the_execution_row() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, mut stored) = pending(&fx).await;
        let id = execution_id(&stored);
        let hash = stored.journal.hash().unwrap();
        let revision = stored.revision;
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM organizer_executions WHERE id=$1 FOR UPDATE")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let app = fx.app.clone();
        let close = tokio::spawn(async move { abandon_remaining(&app, id, revision, &hash).await });
        waiting(
            &pool,
            "SELECT revision,state_hash FROM organizer_executions%FOR UPDATE",
        )
        .await;
        stored
            .journal
            .start(&stored.journal.expected(false).unwrap())
            .unwrap();
        let p = pool.clone();
        let checkpoint = tokio::spawn(async move {
            journal::checkpoint(&p, &stored.plan, &stored.journal, revision, &"0".repeat(64)).await
        });
        waiting(&pool, "UPDATE organizer_executions SET status=%").await;
        tx.commit().await.unwrap();
        close.await.unwrap().unwrap();
        assert!(checkpoint.await.unwrap().is_err());
        assert_eq!(
            journal::get(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .journal
                .snapshot()
                .status,
            Status::Pending
        );
        assert!(
            !journal::blocks_task(&pool, task.id().as_uuid())
                .await
                .unwrap()
        );
        assert!(dispositions::get(&pool, id).await.unwrap().is_some());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn disposition_releases_only_its_execution_when_another_claim_remains() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (task, stored) = pending(&fx).await;
        let id = execution_id(&stored);
        let rule = Uuid::parse_str(&stored.journal.snapshot().rule_id).unwrap();
        let preview = vane_db::repos::organizer::save_plan(&pool, rule, &stored.plan)
            .await
            .unwrap();
        let other_id = Uuid::now_v7();
        let other = ExecutionJournal::new(
            other_id.to_string(),
            preview.to_string(),
            &stored.plan,
            stored.journal.snapshot().selected_item_ids.clone(),
            stored.journal.expected(false).unwrap(),
        )
        .unwrap();
        journal::insert_with_claims(
            &pool,
            &stored.plan,
            &other,
            vane_organizer::enums::OrganizerExecutionEnvironment::Open115,
            &[task.id().as_uuid()],
        )
        .await
        .unwrap();
        abandon_remaining(
            &fx.app,
            id,
            stored.revision,
            &stored.journal.hash().unwrap(),
        )
        .await
        .unwrap();
        assert!(
            journal::blocks_task(&pool, task.id().as_uuid())
                .await
                .unwrap()
        );
        assert!(matches!(
            fx.app
                .engine
                .reserve_fixed_path(
                    task.id(),
                    SyncRunId::generate(),
                    "ABP-123",
                    &FileId::new("901").unwrap()
                )
                .await,
            Err(vane_library_adapter::AdapterError::TaskBusy(_))
        ));
        abandon_remaining(&fx.app, other_id, 0, &other.hash().unwrap())
            .await
            .unwrap();
        assert!(
            !journal::blocks_task(&pool, task.id().as_uuid())
                .await
                .unwrap()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_upgrade_blocks_legacy_resume_and_retires_global_grant() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (_, stored) = pending(&fx).await;
        let id = execution_id(&stored);
        let snapshot = stored.journal.snapshot();
        let rule = Uuid::parse_str(&snapshot.rule_id).unwrap();
        let preview = Uuid::parse_str(&snapshot.preview_run_id).unwrap();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("ALTER TABLE organizer_runs DROP COLUMN scoped_authorization")
            .execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO application_settings(id,key,value) VALUES($1,'organizer_write','true')")
            .bind(Uuid::now_v7()).execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE organizer_rules SET config_json=config_json || $2 WHERE id=$1")
            .bind(rule).bind(json!({"auto_execute":true,"inbox_baseline":{"revision":Uuid::now_v7(),"protected":["1"]}}))
            .execute(&mut *tx).await.unwrap();
        for statement in include_str!("../../../vane-db/migrations/2026122601_organizer_authorization.sql")
            .split(';').filter(|sql| !sql.trim().is_empty()) {
            sqlx::query(statement).execute(&mut *tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        let row = vane_db::repos::organizer::get(&pool,rule).await.unwrap().unwrap();
        assert!(!row.enabled);
        assert!(row.rule().unwrap().params().config.inbox_baseline.is_none());
        assert!(!vane_db::repos::organizer::scoped_preview(&pool,preview).await.unwrap());
        // Even restoring the same binding does not convert a legacy journal into a grant.
        sqlx::query("UPDATE organizer_rules SET enabled=true, config_json=$2 WHERE id=$1")
            .bind(rule).bind(serde_json::to_value(&stored.plan.snapshot().config).unwrap())
            .execute(&pool).await.unwrap();
        assert!(matches!(reserve_resume_live(&fx.app,id).await,Err(ExecutionError::BindingChanged)));
        assert!(journal::get(&pool,id).await.unwrap().is_some());
        assert_eq!(close_api(&fx,id,request(&stored)).await.0,200);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
