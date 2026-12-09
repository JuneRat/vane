//! Cancellation and the final recovery comparison use the same durable fence.
use super::*;

#[tokio::test]
#[ignore]
async fn recovery_copy_epoch_lock_precedes_account_and_cancelled_preparation_is_empty() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, _, prep) = fixture_prepared(&pool).await;
        let mut block = pool.begin().await.unwrap();
        sqlx::query("SELECT epoch FROM recovery_admission WHERE singleton FOR UPDATE").execute(&mut *block).await.unwrap();
        let pending = {let pool=pool.clone();let key=fx.app.key.clone();let prep=prep.clone();tokio::spawn(async move {store::prepare(&pool,&key,&prep).await})};
        assert!(until(|| async { sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE '%FROM recovery_admission%FOR UPDATE%')").fetch_one(&pool).await.unwrap() },Duration::from_secs(2)).await);
        let mut other = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL lock_timeout='500ms'").execute(&mut *other).await.unwrap();
        sqlx::query("SELECT id FROM accounts WHERE id=$1 FOR UPDATE").bind(account.as_uuid()).execute(&mut *other).await.unwrap();
        other.rollback().await.unwrap();
        pending.abort(); assert!(pending.await.unwrap_err().is_cancelled());
        block.rollback().await.unwrap();
        assert_eq!(counts(&pool).await,(0,0,0));
        store::prepare(&pool,&fx.app.key,&prep).await.unwrap();
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_copy_final_admission_rechecks_audit_even_when_counts_and_latest_are_unchanged() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _, _, prep) = fixture_prepared(&pool).await;
        let old = {let mut conn=pool.acquire().await.unwrap();recovery::snapshot(&mut conn).await.unwrap()};
        let hash="a".repeat(64);let evidence=json!({"version":1,"hash":hash});let epoch=prep.snapshot().review.epoch;
        store::prepare(&pool,&fx.app.key,&prep).await.unwrap();
        assert!(recovery::admit(&pool,epoch,&old,&hash,&evidence).await.is_err(),"a new preparation invalidates the previous snapshot");
        let attempt=next(&pool,&fx,&prep,&[]).await;store::attempt(&pool,&fx.app.key,&attempt).await.unwrap();
        let complete=terminal(&pool,&fx,&prep,&[attempt]).await;store::complete(&pool,&fx.app.key,&complete).await.unwrap();
        let snapshot={let mut conn=pool.acquire().await.unwrap();recovery::snapshot(&mut conn).await.unwrap()};
        assert!(snapshot["blockers"].as_object().unwrap().values().all(|n|n.as_u64()==Some(0)));
        sqlx::query("ALTER TABLE credential_recovery_completions DISABLE TRIGGER preserve_credential_recovery_completion").execute(&pool).await.unwrap();
        sqlx::query("UPDATE credential_recovery_completions SET snapshot_hash=$1").bind("b".repeat(64)).execute(&pool).await.unwrap();
        let same={let mut conn=pool.acquire().await.unwrap();recovery::snapshot(&mut conn).await.unwrap()};
        assert_eq!(same,snapshot,"count/latest alone cannot detect a damaged restored receipt");
        assert!(recovery::admit(&pool,epoch,&snapshot,&hash,&evidence).await.is_err());
        assert!(!recovery::allowed(&pool).await.unwrap());
        sqlx::query("UPDATE credential_recovery_completions SET snapshot_hash=$1").bind(complete.hash().unwrap()).execute(&pool).await.unwrap();
        sqlx::query("ALTER TABLE credential_recovery_completions ENABLE TRIGGER preserve_credential_recovery_completion").execute(&pool).await.unwrap();
        store::verify_restore(&pool).await.unwrap();
        assert!(store::require_no_file_references(&pool).await.is_err());
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}
