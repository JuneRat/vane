//! Database protocol tests. Copy observations are fixture evidence only; this
//! suite never copies files and cannot constitute paired-file acceptance.
use super::*;
use vane_cloud::recovery_journal::{
    Review,
    disposition::{
        Action, Attempt, AttemptObservation, Completion, CopyObservation, CopyReview, Layout,
        Preparation,
    },
};
use vane_db::repos::{
    credential_recovery_dispositions as store, credential_recovery_journal as journal,
};

#[path = "credential_disposition_fences.rs"]
mod fences;

#[path = "credential_catalogue.rs"]
mod paired_files;

async fn fixture_prepared(pool: &PgPool) -> (Fixture, AccountId, Vec<u8>, Preparation) {
    let (fx, account, bytes) = credential_journals::held_pending(pool).await;
    credential_journals::fresh(pool, &fx, account).await;
    let (status, body) = credential_journals::check(&fx, account).await;
    assert_eq!(status, 200, "{body}");
    let review = Review::restore(serde_json::from_value(body["review"].clone()).unwrap()).unwrap();
    let prep = Preparation::new(
        Uuid::now_v7(),
        &review,
        &review.hash().unwrap(),
        Action::SupersedeByReauthorization,
    )
    .unwrap();
    (fx, account, bytes, prep)
}

fn layout(prep: &Preparation, attempts: &[Attempt], complete: bool) -> Layout {
    let r = &prep.snapshot().review;
    Layout {
        directory: r.observation.directory.clone(),
        sources: r
            .observation
            .sources
            .iter()
            .enumerate()
            .map(|(i, s)| CopyObservation {
                index: i as u32,
                object: Some(s.object.clone()),
                ciphertext_digest: Some(s.ciphertext_digest.clone()),
            })
            .collect(),
        attempts: attempts
            .iter()
            .map(|a| AttemptObservation {
                attempt_id: a.snapshot().id,
                attempt_hash: a.hash().unwrap(),
                copies: r
                    .observation
                    .sources
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let mut object = s.object.clone();
                        object.inode = (100 + a.snapshot().ordinal * 100 + i as u32).to_string();
                        CopyObservation {
                            index: i as u32,
                            object: complete.then_some(object),
                            ciphertext_digest: complete.then(|| s.ciphertext_digest.clone()),
                        }
                    })
                    .collect(),
            })
            .collect(),
    }
}
async fn next(pool: &PgPool, fx: &Fixture, prep: &Preparation, prior: &[Attempt]) -> Attempt {
    let input = journal::load(
        pool,
        &fx.app.key,
        AccountId::from_uuid(prep.snapshot().review.account_id),
    )
    .await
    .unwrap()
    .input;
    let review = CopyReview::new(&input, prep, prior, layout(prep, prior, false)).unwrap();
    Attempt::new(Uuid::now_v7(), &review, prep, prior).unwrap()
}
async fn terminal(
    pool: &PgPool,
    fx: &Fixture,
    prep: &Preparation,
    attempts: &[Attempt],
) -> Completion {
    let input = journal::load(
        pool,
        &fx.app.key,
        AccountId::from_uuid(prep.snapshot().review.account_id),
    )
    .await
    .unwrap()
    .input;
    let review = CopyReview::new(&input, prep, attempts, layout(prep, attempts, true)).unwrap();
    Completion::new(Uuid::now_v7(), &review, prep, attempts).unwrap()
}
async fn business(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar("SELECT jsonb_build_object('accounts',(SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM accounts a),'identities',(SELECT jsonb_agg(to_jsonb(i) ORDER BY account_id) FROM account_115_identities i),'proofs',(SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM credential_recovery_authorizations p),'tasks',(SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM sync_tasks t),'requests',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM library_requests r),'migrations',(SELECT jsonb_agg(to_jsonb(m) ORDER BY version) FROM _sqlx_migrations m))")
        .fetch_one(pool).await.unwrap()
}
async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as("SELECT (SELECT count(*) FROM credential_recovery_preparations),(SELECT count(*) FROM credential_recovery_archive_attempts),(SELECT count(*) FROM credential_recovery_completions)")
        .fetch_one(pool).await.unwrap()
}

#[tokio::test]
#[ignore]
async fn recovery_copy_receipts_are_immutable_idempotent_and_preserve_business_and_files() {
    event_cases::with_event_database(|pool| async move {
        let (fx,account,bytes,prep) = fixture_prepared(&pool).await;
        let before = business(&pool).await;
        let probes = fx.storage.identity_calls.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(store::prepare(&pool,&fx.app.key,&prep).await.unwrap(),prep);
        assert_eq!(store::prepare(&pool,&fx.app.key,&prep).await.unwrap(),prep);
        let attempt = next(&pool,&fx,&prep,&[]).await;
        assert_eq!(store::attempt(&pool,&fx.app.key,&attempt).await.unwrap(),attempt);
        assert_eq!(store::attempt(&pool,&fx.app.key,&attempt).await.unwrap(),attempt);
        let complete = terminal(&pool,&fx,&prep,std::slice::from_ref(&attempt)).await;
        assert_eq!(store::complete(&pool,&fx.app.key,&complete).await.unwrap(),complete);
        assert_eq!(store::complete(&pool,&fx.app.key,&complete).await.unwrap(),complete);
        assert_eq!(counts(&pool).await,(1,1,1));
        let catalogue = store::catalogue(&pool).await.unwrap();
        assert_eq!(catalogue[0].preparation(),&prep);
        assert_eq!(catalogue[0].attempts(),[attempt]);
        assert_eq!(catalogue[0].completion(),Some(&complete));
        assert_eq!(business(&pool).await,before);
        assert_eq!(fx.storage.identity_calls.load(std::sync::atomic::Ordering::SeqCst),probes);
        for name in [format!("{account}.pending"),format!("{account}.complete.tmp")] {
            assert_eq!(std::fs::read(format!("{}/token-recovery/{name}",fx.root())).unwrap(),bytes);
        }
        for table in ["credential_recovery_preparations","credential_recovery_archive_attempts","credential_recovery_completions"] {
            assert!(sqlx::query(&format!("UPDATE {table} SET recorded_at=now()")).execute(&pool).await.is_err());
            assert!(sqlx::query(&format!("DELETE FROM {table}")).execute(&pool).await.is_err());
        }
        store::verify_restore(&pool).await.unwrap();
        assert!(store::require_no_file_references(&pool).await.is_err(),"DB evidence cannot replace actual file verification");
        assert_eq!(admin_call(fx.app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(json!({"epoch":prep.snapshot().review.epoch,"evidence_hash":"a".repeat(64),"acknowledge_current_state":true}))).await.0,409);
        assert!(!recovery::allowed(&pool).await.unwrap());
        let text = serde_json::to_string(&catalogue[0].snapshot()).unwrap();
        assert!(text.contains("authorization_evidence"));
        for secret in ["journal-old-access","journal-old-refresh","fresh-auth-access","fresh-auth-refresh"] { assert!(!text.contains(secret)); }
        let env = fx.env.0.lock().unwrap().clone();
        let output = tokio::task::spawn_blocking(move || std::process::Command::new(env!("CARGO_BIN_EXE_vane")).arg("verify-restore").env_clear().envs(env).output().unwrap()).await.unwrap();
        assert!(!output.status.success(),"key-only directory with file references must refuse");
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_copy_failed_inserts_and_cancelled_commit_publish_no_receipts_or_file_effects() {
    event_cases::with_event_database(|pool| async move {
        let (fx,account,bytes,prep) = fixture_prepared(&pool).await;
        let before = business(&pool).await;
        sqlx::raw_sql("CREATE FUNCTION refuse_copy_receipt() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture'; END $$; CREATE TRIGGER refuse_copy_receipt BEFORE INSERT ON credential_recovery_preparations FOR EACH ROW EXECUTE FUNCTION refuse_copy_receipt()")
            .execute(&pool).await.unwrap();
        assert!(store::prepare(&pool,&fx.app.key,&prep).await.is_err());
        assert_eq!(counts(&pool).await,(0,0,0));
        sqlx::query("DROP TRIGGER refuse_copy_receipt ON credential_recovery_preparations").execute(&pool).await.unwrap();
        store::prepare(&pool,&fx.app.key,&prep).await.unwrap();
        let attempt = next(&pool,&fx,&prep,&[]).await;
        sqlx::query("CREATE TRIGGER refuse_copy_receipt BEFORE INSERT ON credential_recovery_archive_attempts FOR EACH ROW EXECUTE FUNCTION refuse_copy_receipt()")
            .execute(&pool).await.unwrap();
        assert!(store::attempt(&pool,&fx.app.key,&attempt).await.is_err());
        assert_eq!(counts(&pool).await,(1,0,0));
        sqlx::query("DROP TRIGGER refuse_copy_receipt ON credential_recovery_archive_attempts").execute(&pool).await.unwrap();
        store::attempt(&pool,&fx.app.key,&attempt).await.unwrap();
        let complete = terminal(&pool,&fx,&prep,&[attempt]).await;
        sqlx::query("CREATE TRIGGER refuse_copy_receipt BEFORE INSERT ON credential_recovery_completions FOR EACH ROW EXECUTE FUNCTION refuse_copy_receipt()")
            .execute(&pool).await.unwrap();
        assert!(store::complete(&pool,&fx.app.key,&complete).await.is_err());
        assert_eq!(counts(&pool).await,(1,1,0));
        sqlx::query("DROP TRIGGER refuse_copy_receipt ON credential_recovery_completions").execute(&pool).await.unwrap();
        let mut block = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE credential_recovery_completions IN SHARE MODE").execute(&mut *block).await.unwrap();
        let pending = {let pool=pool.clone();let key=fx.app.key.clone();let completion=complete.clone();tokio::spawn(async move {store::complete(&pool,&key,&completion).await})};
        assert!(until(|| async { sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'INSERT INTO credential_recovery_completions%')").fetch_one(&pool).await.unwrap() },Duration::from_secs(2)).await);
        pending.abort(); assert!(pending.await.unwrap_err().is_cancelled());
        block.rollback().await.unwrap();
        assert_eq!(counts(&pool).await,(1,1,0));
        assert_eq!(business(&pool).await,before);
        assert_eq!(std::fs::read(format!("{}/token-recovery/{account}.pending",fx.root())).unwrap(),bytes);
        store::complete(&pool,&fx.app.key,&complete).await.unwrap();
        assert_eq!(counts(&pool).await,(1,1,1));
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_copy_old_confirmations_cannot_cross_binding_or_restore_epoch_changes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, _, prep) = fixture_prepared(&pool).await;
        store::prepare(&pool, &fx.app.key, &prep).await.unwrap();
        let stale = next(&pool, &fx, &prep, &[]).await;
        sqlx::query("UPDATE accounts SET quota_config=jsonb_set(quota_config,'{list_qps}','0.1'::jsonb) WHERE id=$1")
            .bind(account.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        assert!(store::attempt(&pool, &fx.app.key, &stale).await.is_err());
        let first = next(&pool, &fx, &prep, &[]).await;
        store::attempt(&pool, &fx.app.key, &first).await.unwrap();
        let old_completion = terminal(&pool, &fx, &prep, std::slice::from_ref(&first)).await;
        credential_journals::fresh(&pool, &fx, account).await;
        assert!(
            store::complete(&pool, &fx.app.key, &old_completion)
                .await
                .is_err()
        );
        let before_epoch = prep.snapshot().review.epoch;
        fx.app.shutdown(Duration::from_secs(3)).await;
        let epoch = prepare_after_stop(&pool, Some(Uuid::now_v7())).await.epoch;
        assert_ne!(epoch, before_epoch);
        assert!(
            journal::load(&pool, &fx.app.key, account).await.is_err(),
            "old proofs cannot qualify a new restore"
        );
        assert!(store::attempt(&pool, &fx.app.key, &stale).await.is_err());
        credential_journals::fresh(&pool, &fx, account).await;
        let resumed = next(&pool, &fx, &prep, std::slice::from_ref(&first)).await;
        assert_eq!(resumed.snapshot().ordinal, 1);
        store::attempt(&pool, &fx.app.key, &resumed).await.unwrap();
        let complete = terminal(&pool, &fx, &prep, &[first, resumed]).await;
        assert_eq!(complete.snapshot().review.epoch, epoch);
        store::complete(&pool, &fx.app.key, &complete)
            .await
            .unwrap();
        credential_journals::fresh(&pool, &fx, account).await;
        store::verify_restore(&pool).await.unwrap();
        let catalogue = store::catalogue(&pool).await.unwrap();
        assert_eq!(
            catalogue[0].preparation(),
            &prep,
            "original review is immutable across restores"
        );
        assert_eq!(
            catalogue[0].completion(),
            Some(&complete),
            "later versions do not revoke historical completion"
        );
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_copy_account_cas_serializes_preparations_and_continuous_attempt_ordinals() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _, _, prep) = fixture_prepared(&pool).await;
        let review = Review::restore(prep.snapshot().review.clone()).unwrap();
        let other = Preparation::new(
            Uuid::now_v7(),
            &review,
            &review.hash().unwrap(),
            Action::SupersedeByReauthorization,
        )
        .unwrap();
        let (a, b) = tokio::join!(
            store::prepare(&pool, &fx.app.key, &prep),
            store::prepare(&pool, &fx.app.key, &other)
        );
        assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
        let prep = store::catalogue(&pool).await.unwrap()[0]
            .preparation()
            .clone();
        let a = next(&pool, &fx, &prep, &[]).await;
        let b = next(&pool, &fx, &prep, &[]).await;
        let (a, b) = tokio::join!(
            store::attempt(&pool, &fx.app.key, &a),
            store::attempt(&pool, &fx.app.key, &b)
        );
        assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
        let mut attempts = store::catalogue(&pool).await.unwrap()[0]
            .attempts()
            .to_vec();
        for ordinal in 1..32 {
            let attempt = next(&pool, &fx, &prep, &attempts).await;
            assert_eq!(attempt.snapshot().ordinal, ordinal);
            store::attempt(&pool, &fx.app.key, &attempt).await.unwrap();
            attempts.push(attempt);
        }
        assert_eq!(counts(&pool).await, (1, 32, 0));
        let input = journal::load(
            &pool,
            &fx.app.key,
            AccountId::from_uuid(prep.snapshot().review.account_id),
        )
        .await
        .unwrap()
        .input;
        let r = CopyReview::new(&input, &prep, &attempts, layout(&prep, &attempts, false)).unwrap();
        assert!(Attempt::new(Uuid::now_v7(), &r, &prep, &attempts).is_err());
        store::verify_restore(&pool).await.unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let snapshot = recovery::snapshot(&mut conn).await.unwrap();
        assert_eq!(snapshot["blockers"]["credential_preparations"], 1);
        assert_eq!(snapshot["credential_archive_attempts"]["count"], 32);
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn recovery_copy_restore_rejects_corrupt_columns_hashes_and_exact_proof_references() {
    event_cases::with_event_database(|pool| async move {
        let (fx,_,_,prep) = fixture_prepared(&pool).await;
        store::prepare(&pool,&fx.app.key,&prep).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_preparations DISABLE TRIGGER preserve_credential_recovery_preparation").execute(&pool).await.unwrap();
        sqlx::query("UPDATE credential_recovery_preparations SET snapshot_hash=$1").bind("a".repeat(64)).execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE credential_recovery_preparations SET snapshot_hash=$1").bind(prep.hash().unwrap()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE credential_recovery_preparations SET snapshot=jsonb_set(snapshot,'{extra}','true'::jsonb)").execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE credential_recovery_preparations SET snapshot=$1").bind(serde_json::to_value(prep.snapshot()).unwrap()).execute(&pool).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_authorizations DISABLE TRIGGER preserve_credential_recovery_authorization").execute(&pool).await.unwrap();
        let proof = &prep.snapshot().review.authorization;
        sqlx::query("UPDATE credential_recovery_authorizations SET credential_digest=$1 WHERE epoch=$2 AND account_id=$3").bind("b".repeat(64)).bind(proof.epoch).bind(proof.account_id).execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err(),"an existing but changed proof is not the named proof");
        sqlx::query("UPDATE credential_recovery_authorizations SET credential_digest=$1 WHERE epoch=$2 AND account_id=$3").bind(&proof.credential_digest).bind(proof.epoch).bind(proof.account_id).execute(&pool).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_authorizations ENABLE TRIGGER preserve_credential_recovery_authorization").execute(&pool).await.unwrap();
        sqlx::query("UPDATE recovery_admission_audit SET evidence=$1 WHERE epoch=$2 AND action='prepared'").bind(json!({"version":99,"restore_id":proof.epoch})).bind(proof.epoch).execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE recovery_admission_audit SET evidence='{}'::jsonb WHERE epoch=$1 AND action='prepared'").bind(proof.epoch).execute(&pool).await.unwrap();
        let attempt = next(&pool,&fx,&prep,&[]).await;
        store::attempt(&pool,&fx.app.key,&attempt).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_archive_attempts DISABLE TRIGGER preserve_credential_recovery_archive_attempt").execute(&pool).await.unwrap();
        sqlx::query("UPDATE credential_recovery_archive_attempts SET ordinal=1").execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE credential_recovery_archive_attempts SET ordinal=0").execute(&pool).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_archive_attempts ENABLE TRIGGER preserve_credential_recovery_archive_attempt").execute(&pool).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_preparations ENABLE TRIGGER preserve_credential_recovery_preparation").execute(&pool).await.unwrap();
        store::verify_restore(&pool).await.unwrap();
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_copy_schema_absence_is_readonly_only_for_real_earlier_migrations() {
    event_cases::with_event_database(|pool| async move {
        let (fx,_,_,_) = fixture_prepared(&pool).await;
        let before = business(&pool).await;
        store::require_no_file_references(&pool).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_completions RENAME TO copy_completion_saved").execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err());
        sqlx::query("ALTER TABLE credential_recovery_archive_attempts RENAME TO copy_attempt_saved").execute(&pool).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_preparations RENAME TO copy_preparation_saved").execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err());
        let later_version: i64 = sqlx::query_scalar("SELECT max(version)+1 FROM _sqlx_migrations")
            .fetch_one(&pool).await.unwrap();
        sqlx::query("UPDATE _sqlx_migrations SET version=$1 WHERE version=37").bind(later_version).execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err(),"later migration without 0037 is damaged modern schema");
        sqlx::query("UPDATE _sqlx_migrations SET version=37,success=false WHERE version=$1").bind(later_version).execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE _sqlx_migrations SET success=true WHERE version=37").execute(&pool).await.unwrap();
        let migrations: serde_json::Value = sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(m) ORDER BY version) FROM _sqlx_migrations m WHERE version>=37").fetch_one(&pool).await.unwrap();
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version=37").execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err(),"later recorded migrations do not make a missing 0037 an earlier schema");
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version>=37").execute(&pool).await.unwrap();
        store::require_no_file_references(&pool).await.unwrap();
        sqlx::query("ALTER TABLE copy_preparation_saved RENAME TO credential_recovery_preparations").execute(&pool).await.unwrap();
        assert!(store::verify_restore(&pool).await.is_err(),"modern table without migration is not an old schema");
        sqlx::query("ALTER TABLE copy_attempt_saved RENAME TO credential_recovery_archive_attempts").execute(&pool).await.unwrap();
        sqlx::query("ALTER TABLE copy_completion_saved RENAME TO credential_recovery_completions").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO _sqlx_migrations SELECT * FROM jsonb_populate_recordset(NULL::_sqlx_migrations,$1)").bind(migrations).execute(&pool).await.unwrap();
        store::verify_restore(&pool).await.unwrap();
        assert_eq!(business(&pool).await,before,"readonly inspection never rewrites originals");
        println!("credential schema: earlier migration readonly and current catalogue preserved");
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}
