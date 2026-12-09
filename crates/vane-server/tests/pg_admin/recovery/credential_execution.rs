//! Actual application service, committed receipts, EXCL copies and settlement.
use super::*;
use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use vane_cloud::recovery_journal::{
    Error,
    disposition::{Action, Attempt, Completion, CopyReview, Preparation},
    service::SettlementReview,
};
use vane_db::repos::credential_recovery_dispositions as receipts;
use vane_server::{
    credential_recovery::{
        Command, Receipt, pending_count_for_test, pending_version_for_test, perform,
        set_checkpoint_for_test, wait_worker_for_test,
    },
    token::{ArchiveEvent, RecoveryError},
};

async fn prepared(pool: &PgPool) -> (Fixture, AccountId, Vec<u8>, Preparation) {
    let (fx, account, bytes) = credential_journals::held_pending(pool).await;
    credential_journals::fresh(pool, &fx, account).await;
    let review = vane_server::credential_recovery::review(&fx.app, account)
        .await
        .unwrap();
    let receipt = perform(
        &fx.app,
        account,
        Command::Prepare {
            epoch: review.snapshot().epoch,
            hash: review.hash().unwrap(),
            action: Action::SupersedeByReauthorization,
        },
    )
    .await
    .unwrap();
    let Receipt::Preparation(prep) = receipt else {
        panic!("preparation receipt required")
    };
    (fx, account, bytes, prep)
}
async fn copy_review(fx: &Fixture, account: AccountId) -> CopyReview {
    let Receipt::CopyReview(r) = perform(&fx.app, account, Command::ReviewCopy)
        .await
        .unwrap()
    else {
        panic!("copy review required")
    };
    r
}
async fn copy(fx: &Fixture, account: AccountId) -> Attempt {
    let r = copy_review(fx, account).await;
    let Receipt::Attempt(a) = perform(
        &fx.app,
        account,
        Command::Copy {
            epoch: r.snapshot().epoch,
            hash: r.hash().unwrap(),
        },
    )
    .await
    .unwrap() else {
        panic!("attempt receipt required")
    };
    a
}
async fn complete(fx: &Fixture, account: AccountId) -> Completion {
    let r = copy_review(fx, account).await;
    let Receipt::Completion(c) = perform(
        &fx.app,
        account,
        Command::Complete {
            epoch: r.snapshot().epoch,
            hash: r.hash().unwrap(),
        },
    )
    .await
    .unwrap() else {
        panic!("completion receipt required")
    };
    c
}
async fn settlement(fx: &Fixture, account: AccountId, prep: &Preparation) -> SettlementReview {
    let Receipt::SettlementReview(r) = perform(
        &fx.app,
        account,
        Command::ReviewSettlement {
            preparation: prep.snapshot().id,
        },
    )
    .await
    .unwrap() else {
        panic!("settlement review required")
    };
    r
}
async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as("SELECT (SELECT count(*) FROM credential_recovery_preparations),(SELECT count(*) FROM credential_recovery_archive_attempts),(SELECT count(*) FROM credential_recovery_completions)").fetch_one(pool).await.unwrap()
}
fn files(fx: &Fixture) -> std::collections::BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(format!("{}/token-recovery", fx.root()))
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().into_string().unwrap(),
                std::fs::read(e.path()).unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
#[ignore]
async fn recovery_execution_copies_synchronizes_settles_and_reauthorizes_historical_completion() {
    event_cases::with_event_database(|pool| async move {
        let (fx,account,bytes,prep)=prepared(&pool).await;
        // The shared governor periodically persists runtime windows; stable configuration and cooldown columns remain exact.
        let before:serde_json::Value=sqlx::query_scalar("SELECT jsonb_build_object('account',(SELECT to_jsonb(a) FROM accounts a WHERE id=$1),'identity',(SELECT to_jsonb(i) FROM account_115_identities i WHERE account_id=$1),'quota',(SELECT to_jsonb(q)-'updated_at'-'window_snapshot' FROM account_quota_states q WHERE account_id=$1))").bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        let path=format!("{}/token-recovery/{account}.pending",fx.root());
        let metadata=std::fs::metadata(&path).unwrap();
        let attempt=copy(&fx,account).await;
        assert_eq!(counts(&pool).await,(1,1,0));
        assert_eq!(pending_count_for_test(&fx.app),1);
        for index in 0..2 { let p=format!("{}/token-recovery/{}",fx.root(),attempt.target_name(index).unwrap());assert_eq!(std::fs::read(&p).unwrap(),bytes);assert_eq!(std::fs::metadata(p).unwrap().mode() & 0o777,0o600); }
        let c=complete(&fx,account).await;
        assert_eq!(counts(&pool).await,(1,1,1));assert_eq!(pending_count_for_test(&fx.app),0);
        let after:serde_json::Value=sqlx::query_scalar("SELECT jsonb_build_object('account',(SELECT to_jsonb(a) FROM accounts a WHERE id=$1),'identity',(SELECT to_jsonb(i) FROM account_115_identities i WHERE account_id=$1),'quota',(SELECT to_jsonb(q)-'updated_at'-'window_snapshot' FROM account_quota_states q WHERE account_id=$1))").bind(account.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(before,after);let m=std::fs::metadata(&path).unwrap();assert_eq!((m.ino(),m.mtime_nsec(),m.ctime_nsec()),(metadata.ino(),metadata.mtime_nsec(),metadata.ctime_nsec()));
        let originals=files(&fx);assert_eq!(fx.storage.refresh_calls(),1);
        let fx=held_restart_with(&pool,fx,Some(Uuid::now_v7())).await;
        assert_eq!(pending_count_for_test(&fx.app),0);
        assert!(perform(&fx.app,account,Command::ReviewSettlement{preparation:prep.snapshot().id}).await.is_err());
        credential_journals::fresh(&pool,&fx,account).await;
        let r=settlement(&fx,account,&prep).await;
        assert_ne!(r.snapshot().epoch,c.snapshot().review.epoch);
        let receipt=perform(&fx.app,account,Command::Settle{preparation:prep.snapshot().id,epoch:r.snapshot().epoch,hash:r.hash().unwrap()}).await.unwrap();
        let Receipt::Completion(saved)=receipt else {panic!("completion required")};assert_eq!(saved,c);
        assert_eq!(files(&fx),originals);assert_eq!(counts(&pool).await,(1,1,1));
        let whole=review(&fx.app).await;assert!(whole["blockers"].get("credential_journal").is_none());assert_eq!(whole["blockers"]["credential_preparations"],0);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_execution_failed_preparation_or_attempt_has_zero_file_effects() {
    event_cases::with_event_database(|pool| async move {
        let (fx,account,_)=credential_journals::held_pending(&pool).await;credential_journals::fresh(&pool,&fx,account).await;
        let originals=files(&fx);
        sqlx::raw_sql("CREATE FUNCTION refuse_execution_receipt() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture'; END $$; CREATE TRIGGER refuse_execution_receipt BEFORE INSERT ON credential_recovery_preparations FOR EACH ROW EXECUTE FUNCTION refuse_execution_receipt()").execute(&pool).await.unwrap();
        let r=vane_server::credential_recovery::review(&fx.app,account).await.unwrap();
        assert!(perform(&fx.app,account,Command::Prepare{epoch:r.snapshot().epoch,hash:r.hash().unwrap(),action:Action::SupersedeByReauthorization}).await.is_err());
        assert_eq!(counts(&pool).await,(0,0,0));assert_eq!(files(&fx),originals);
        sqlx::query("DROP TRIGGER refuse_execution_receipt ON credential_recovery_preparations").execute(&pool).await.unwrap();
        perform(&fx.app,account,Command::Prepare{epoch:r.snapshot().epoch,hash:r.hash().unwrap(),action:Action::SupersedeByReauthorization}).await.unwrap();
        sqlx::query("CREATE TRIGGER refuse_execution_receipt BEFORE INSERT ON credential_recovery_archive_attempts FOR EACH ROW EXECUTE FUNCTION refuse_execution_receipt()").execute(&pool).await.unwrap();
        let r=copy_review(&fx,account).await;
        assert!(perform(&fx.app,account,Command::Copy{epoch:r.snapshot().epoch,hash:r.hash().unwrap()}).await.is_err());
        assert_eq!(counts(&pool).await,(1,0,0));assert_eq!(files(&fx),originals);assert_eq!(pending_count_for_test(&fx.app),1);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

fn suspension(
    fx: &Fixture,
    terminal: bool,
) -> (tokio::sync::oneshot::Receiver<()>, mpsc::Sender<()>) {
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let started = Mutex::new(Some(started_tx));
    let (release_tx, release_rx) = mpsc::channel();
    let release = Mutex::new(release_rx);
    let fired = AtomicBool::new(false);
    set_checkpoint_for_test(
        &fx.app,
        Some(Arc::new(move |event| {
            let matches = if terminal {
                matches!(event, ArchiveEvent::BeforeSettlement)
            } else {
                matches!(event,ArchiveEvent::Copy{index:0,written} if written>0)
            };
            if matches && !fired.swap(true, Ordering::SeqCst) {
                let _ = started.lock().unwrap().take().unwrap().send(());
                release.lock().unwrap().recv().unwrap();
                return Err(RecoveryError::Storage);
            }
            Ok(())
        })),
    )
    .unwrap();
    (started_rx, release_tx)
}

#[tokio::test]
#[ignore]
async fn recovery_execution_rechecks_fresh_authority_after_filesystem_reservation_wait() {
    event_cases::with_event_database(|pool| async move {
        let (fx,account,_,_)=prepared(&pool).await;let r=copy_review(&fx,account).await;let originals=files(&fx);
        let mut barrier=pool.begin().await.unwrap();sqlx::query("LOCK TABLE credential_recovery_archive_attempts IN SHARE MODE").execute(&mut *barrier).await.unwrap();
        let app=fx.app.clone();let task=tokio::spawn(async move {perform(&app,account,Command::Copy{epoch:r.snapshot().epoch,hash:r.hash().unwrap()}).await});
        assert!(until(|| async {sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'INSERT INTO credential_recovery_archive_attempts%')").fetch_one(&pool).await.unwrap()},Duration::from_secs(10)).await);
        let mut holds=Vec::new();let mut releases=Vec::new();
        for _ in 0..4 {
            let (started_tx,started_rx)=tokio::sync::oneshot::channel();let (release_tx,release_rx)=mpsc::channel();let worker=fx.app.engine.blocking_fs.clone();
            holds.push(tokio::spawn(async move {worker.run(move || {let _=started_tx.send(());release_rx.recv().map_err(std::io::Error::other)?;Ok(())}).await}));
            tokio::time::timeout(Duration::from_secs(2),started_rx).await.unwrap().unwrap();releases.push(release_tx);
        }
        barrier.rollback().await.unwrap();
        assert!(until(|| async {counts(&pool).await==(1,1,0)},Duration::from_secs(5)).await);
        let calls=fx.storage.identity_calls.load(Ordering::SeqCst);credential_journals::fresh(&pool,&fx,account).await;
        for release in releases {release.send(()).unwrap();}for hold in holds {hold.await.unwrap().unwrap();}
        assert_eq!(task.await.unwrap().unwrap_err(),Error::Changed);
        assert_eq!(fx.storage.identity_calls.load(Ordering::SeqCst),calls);assert_eq!(files(&fx),originals);assert_eq!(counts(&pool).await,(1,1,0));assert_eq!(pending_count_for_test(&fx.app),1);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_execution_cancelled_copy_holds_account_until_worker_finishes_and_resumes_new_attempt()
 {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, bytes, _) = prepared(&pool).await;
        let r = copy_review(&fx, account).await;
        let (started, release) = suspension(&fx, false);
        let app = fx.app.clone();
        let task = tokio::spawn(async move {
            perform(
                &app,
                account,
                Command::Copy {
                    epoch: r.snapshot().epoch,
                    hash: r.hash().unwrap(),
                },
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(10), started)
            .await
            .unwrap()
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(
            fx.app
                .locks
                .try_acquire(vane_db::LockDomain::AccountTokenRefresh, account.as_uuid())
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(counts(&pool).await, (1, 1, 0));
        release.send(()).unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            wait_worker_for_test(&fx.app, account),
        )
        .await
        .unwrap()
        .unwrap();
        set_checkpoint_for_test(&fx.app, None).unwrap();
        let old = receipts::catalogue(&pool).await.unwrap()[0].attempts()[0].clone();
        let first = format!(
            "{}/token-recovery/{}",
            fx.root(),
            old.target_name(0).unwrap()
        );
        assert_eq!(std::fs::read(&first).unwrap(), bytes);
        assert!(
            !std::path::Path::new(&format!(
                "{}/token-recovery/{}",
                fx.root(),
                old.target_name(1).unwrap()
            ))
            .exists()
        );
        let fx = held_restart(&pool, fx).await;
        let next = copy(&fx, account).await;
        assert_ne!(next.snapshot().id, old.snapshot().id);
        assert_eq!(next.snapshot().ordinal, 1);
        complete(&fx, account).await;
        assert_eq!(counts(&pool).await, (1, 2, 1));
        assert_eq!(std::fs::read(first).unwrap(), bytes);
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_execution_failed_completion_and_lost_terminal_receipt_resume_without_copy_replay()
{
    event_cases::with_event_database(|pool| async move {
        let (fx,account,_,prep)=prepared(&pool).await;copy(&fx,account).await;let original=files(&fx);
        sqlx::raw_sql("CREATE FUNCTION refuse_execution_complete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture'; END $$; CREATE TRIGGER refuse_execution_complete BEFORE INSERT ON credential_recovery_completions FOR EACH ROW EXECUTE FUNCTION refuse_execution_complete()").execute(&pool).await.unwrap();
        let r=copy_review(&fx,account).await;
        assert!(perform(&fx.app,account,Command::Complete{epoch:r.snapshot().epoch,hash:r.hash().unwrap()}).await.is_err());
        assert_eq!(counts(&pool).await,(1,1,0));assert_eq!(files(&fx),original);assert_eq!(pending_count_for_test(&fx.app),1);
        sqlx::query("DROP TRIGGER refuse_execution_complete ON credential_recovery_completions").execute(&pool).await.unwrap();
        let (started,release)=suspension(&fx,true);let app=fx.app.clone();
        let task=tokio::spawn(async move {admin_call(app,"POST",&format!("/api/v1/recovery/credentials/{account}/complete"),Some(TOKEN),Some(json!({"epoch":r.snapshot().epoch,"evidence_hash":r.hash().unwrap(),"action":"supersede_by_reauthorization","acknowledge_current_state":true}))).await});
        tokio::time::timeout(Duration::from_secs(10),started).await.unwrap().unwrap();assert_eq!(counts(&pool).await,(1,1,1));
        task.abort();assert!(task.await.unwrap_err().is_cancelled());release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5),wait_worker_for_test(&fx.app,account)).await.unwrap().unwrap();set_checkpoint_for_test(&fx.app,None).unwrap();
        assert_eq!(pending_count_for_test(&fx.app),1);
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/review",Some(TOKEN),None).await.0,409);
        let (status,list)=admin_call(fx.app.clone(),"GET","/api/v1/recovery/credentials",Some(TOKEN),None).await;
        assert_eq!(status,200);assert!(list["records"].as_array().unwrap().iter().any(|r| r["preparation_id"]==json!(prep.snapshot().id) && r["completion_id"].is_string()));
        let (status,r)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/recovery/credentials/{account}/settlement-review"),Some(TOKEN),Some(json!({"preparation_id":prep.snapshot().id}))).await;assert_eq!(status,200,"{r}");
        let (status,body)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/recovery/credentials/{account}/settle"),Some(TOKEN),Some(json!({"preparation_id":prep.snapshot().id,"epoch":r["review"]["epoch"],"evidence_hash":r["evidence_hash"],"action":"supersede_by_reauthorization","acknowledge_current_state":true}))).await;assert_eq!(status,200,"{body}");
        assert_eq!(pending_count_for_test(&fx.app),0);assert_eq!(files(&fx),original);assert_eq!(counts(&pool).await,(1,1,1));
        let fx=held_restart(&pool,fx).await;assert_eq!(pending_count_for_test(&fx.app),0);assert_eq!(files(&fx),original);fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_execution_terminal_settlement_preserves_newer_pending_and_rejects_stale_confirmations()
 {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, bytes, prep) = prepared(&pool).await;
        copy(&fx, account).await;
        complete(&fx, account).await;
        let old = settlement(&fx, account, &prep).await;
        credential_journals::fresh(&pool, &fx, account).await;
        assert_eq!(
            perform(
                &fx.app,
                account,
                Command::Settle {
                    preparation: prep.snapshot().id,
                    epoch: old.snapshot().epoch,
                    hash: old.hash().unwrap()
                }
            )
            .await
            .unwrap_err(),
            Error::Changed
        );
        let mut plain = fx
            .app
            .key
            .open(&bytes, &vane_core::crypto::RowAad::TokenRecovery(account))
            .unwrap();
        let start = b"vane-token-recovery-v1\0".len();
        plain[start..start + 8].copy_from_slice(&100u64.to_be_bytes());
        let new = fx
            .app
            .key
            .seal(&plain, &vane_core::crypto::RowAad::TokenRecovery(account))
            .unwrap();
        let path = format!(
            "{}/token-recovery/{account}.{}.pending",
            fx.root(),
            Uuid::now_v7()
        );
        std::fs::write(&path, &new).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let fx = held_restart(&pool, fx).await;
        assert_eq!(pending_version_for_test(&fx.app, account).unwrap(), 100);
        let r = settlement(&fx, account, &prep).await;
        perform(
            &fx.app,
            account,
            Command::Settle {
                preparation: prep.snapshot().id,
                epoch: r.snapshot().epoch,
                hash: r.hash().unwrap(),
            },
        )
        .await
        .unwrap();
        assert_eq!(pending_version_for_test(&fx.app, account).unwrap(), 100);
        assert_eq!(std::fs::read(path).unwrap(), new);
        assert_eq!(review(&fx.app).await["blockers"]["credential_journal"], 1);
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}
