use super::*;
use std::{path::Path, sync::atomic::Ordering::SeqCst};
use vane_cloud::credentials::{
    CredentialStore, CredentialStoreError, Credentials, StoredCredentials,
};
use vane_core::crypto::MasterKey;

fn durable(
    store: Arc<dyn CredentialStore>,
    driver: Arc<MockDriver>,
    id: AccountId,
    dir: &Path,
    cfg: OrchestratorConfig,
) -> TokenOrchestrator {
    let mut drivers = DriverRegistry::empty();
    drivers.register(driver);
    TokenOrchestrator::new(
        store,
        drivers,
        MockDirectory::arc(vec![MockDirectory::active(id)]),
        None,
        Arc::new(vane_cloud::quota::QuotaGovernor::new(
            vane_cloud::quota::SystemClock::shared(),
        )),
        cfg,
    )
    .with_recovery(dir, Arc::new(MasterKey::from_high_entropy([31; 32])))
    .unwrap()
}

struct HeldStore {
    inner: Arc<MemoryStore>,
    entered: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
}

#[tokio::test]
async fn caller_abort_while_waiting_for_refresh_response_still_persists_the_pair() {
    let dir = tempfile::tempdir().unwrap();
    let id = AccountId::generate();
    let db = MemoryStore::arc(creds("OLD", "R1", -1));
    let driver = MockDriver::shared();
    *driver.refresh_delay.lock().unwrap() = Duration::from_millis(50);
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let o = Arc::new(durable(
        db.clone(),
        driver.clone(),
        id,
        dir.path(),
        fast_cfg(),
    ));
    let caller = {
        let o = o.clone();
        tokio::spawn(async move { o.load(id).await })
    };
    tokio::time::timeout(Duration::from_secs(2), async {
        while driver.refresh_calls() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    caller.abort();
    let _ = caller.await;
    assert_eq!(
        o.drain_refreshes_until(tokio::time::Instant::now() + Duration::from_secs(2))
            .await,
        0
    );
    assert_eq!(db.current().credentials().access_token().expose(), "NEW");
    assert_eq!(driver.refresh_calls(), 1);
}
#[async_trait::async_trait]
impl CredentialStore for HeldStore {
    async fn load(&self, id: AccountId) -> Result<StoredCredentials, CredentialStoreError> {
        self.inner.load(id).await
    }
    async fn store_refreshed(
        &self,
        id: AccountId,
        version: u64,
        creds: &Credentials,
    ) -> Result<(), CredentialStoreError> {
        self.entered.notify_one();
        let permit = self.release.acquire().await.unwrap();
        permit.forget();
        self.inner.store_refreshed(id, version, creds).await
    }
}

#[tokio::test]
async fn caller_abort_during_first_cas_does_not_cancel_managed_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let id = AccountId::generate();
    let db = MemoryStore::arc(creds("OLD", "OLD_REFRESH", -1));
    let held = Arc::new(HeldStore {
        inner: db.clone(),
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Semaphore::new(0),
    });
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "NEW_REFRESH")));
    let orchestrator = Arc::new(durable(
        held.clone(),
        driver.clone(),
        id,
        dir.path(),
        fast_cfg(),
    ));
    let caller = {
        let o = orchestrator.clone();
        tokio::spawn(async move { o.load(id).await })
    };
    held.entered.notified().await;
    caller.abort();
    let _ = caller.await;
    assert!(
        dir.path()
            .join(format!("token-recovery/{id}.pending"))
            .is_file()
    );
    held.release.add_permits(1);
    assert_eq!(
        orchestrator
            .drain_refreshes_until(tokio::time::Instant::now() + Duration::from_secs(2))
            .await,
        0
    );
    assert_eq!(db.current().credentials().access_token().expose(), "NEW");
    assert_eq!(driver.refresh_calls(), 1);
    assert_eq!(
        std::fs::read_dir(dir.path().join("token-recovery"))
            .unwrap()
            .count(),
        0
    );
    assert!(matches!(
        orchestrator
            .refresh_rejected(id, db.current().credentials())
            .await,
        Err(OrchestrationError::ShuttingDown)
    ));
}

#[tokio::test]
async fn forced_shutdown_at_first_cas_or_backoff_recovers_without_refreshing_again() {
    for first_cas in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let id = AccountId::generate();
        let db = MemoryStore::arc(creds("OLD", "OLD_REFRESH", -1));
        let held = Arc::new(HeldStore {
            inner: db.clone(),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
        });
        let store: Arc<dyn CredentialStore> = if first_cas {
            held.clone()
        } else {
            *db.always_fail.lock().unwrap() = true;
            db.clone()
        };
        let driver = MockDriver::shared();
        driver.queue_refresh(Ok(tokens("NEW", "NEW_REFRESH")));
        let o = Arc::new(durable(
            store,
            driver.clone(),
            id,
            dir.path(),
            OrchestratorConfig {
                persist_backoff: Duration::from_secs(60),
                ..fast_cfg()
            },
        ));
        let caller = {
            let o = o.clone();
            tokio::spawn(async move { o.load(id).await })
        };
        if first_cas {
            held.entered.notified().await;
        } else {
            tokio::time::timeout(Duration::from_secs(2), async {
                while db.stores.load(SeqCst) == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
        assert_eq!(
            o.drain_refreshes_until(tokio::time::Instant::now()).await,
            1
        );
        assert!(matches!(
            caller.await.unwrap(),
            Err(OrchestrationError::ShuttingDown)
        ));
        drop(o);
        *db.always_fail.lock().unwrap() = false;
        let restarted = durable(db.clone(), driver.clone(), id, dir.path(), fast_cfg());
        restarted.recover_pending().await.unwrap();
        assert_eq!(
            restarted.load(id).await.unwrap().access_token().expose(),
            "NEW"
        );
        assert_eq!(db.current().token_version(), 2);
        assert_eq!(driver.refresh_calls(), 1);
        assert_eq!(
            std::fs::read_dir(dir.path().join("token-recovery"))
                .unwrap()
                .count(),
            0
        );
    }
}

// Invoked in a separate test process by the test below. exit skips all Rust
// destructors and loses all in-memory pending state, as a process crash does.
#[tokio::test]
async fn recovery_child_process() {
    let Ok(path) = std::env::var("VANE_RECOVERY_TEST_DIR") else {
        return;
    };
    let id = AccountId::from_uuid(
        std::env::var("VANE_RECOVERY_TEST_ID")
            .unwrap()
            .parse()
            .unwrap(),
    );
    let db = MemoryStore::arc(creds("OLD", "OLD_REFRESH", -1));
    *db.always_fail.lock().unwrap() = true;
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW_RECOVERY_ACCESS", "NEW_RECOVERY_REFRESH")));
    let o = durable(
        db,
        driver,
        id,
        Path::new(&path),
        OrchestratorConfig {
            persist_attempts: 1,
            ..fast_cfg()
        },
    );
    assert_eq!(
        o.load(id).await.unwrap().access_token().expose(),
        "NEW_RECOVERY_ACCESS"
    );
    std::process::exit(42);
}

#[tokio::test]
async fn process_exit_during_database_outage_replays_cas_handles_winner_and_deletion() {
    for state in ["unchanged", "winner", "deleted"] {
        let dir = tempfile::tempdir().unwrap();
        let id = AccountId::generate();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "recovery::recovery_child_process", "--nocapture"])
            .env("VANE_RECOVERY_TEST_DIR", dir.path())
            .env("VANE_RECOVERY_TEST_ID", id.to_string())
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(42),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        let bytes = std::fs::read(dir.path().join(format!("token-recovery/{id}.pending"))).unwrap();
        for secret in [
            b"NEW_RECOVERY_ACCESS".as_slice(),
            b"NEW_RECOVERY_REFRESH".as_slice(),
        ] {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret));
            assert!(!child.stdout.windows(secret.len()).any(|w| w == secret));
            assert!(!child.stderr.windows(secret.len()).any(|w| w == secret));
        }
        let db = MemoryStore::arc(creds("OLD", "OLD_REFRESH", -1));
        if state == "winner" {
            db.external_refresh(creds("WINNER", "WINNER_REFRESH", 3600));
        }
        if state == "deleted" {
            *db.inner.lock().unwrap() = None;
        }
        let driver = MockDriver::shared();
        let restarted = durable(db.clone(), driver.clone(), id, dir.path(), fast_cfg());
        if state == "winner" {
            db.fail_next_loads.store(1, SeqCst);
            assert!(restarted.recover_pending().await.is_err());
            assert!(
                dir.path()
                    .join(format!("token-recovery/{id}.pending"))
                    .is_file()
            );
        }
        restarted.recover_pending().await.unwrap();
        if state != "deleted" {
            assert_eq!(
                db.current().credentials().access_token().expose(),
                if state == "winner" {
                    "WINNER"
                } else {
                    "NEW_RECOVERY_ACCESS"
                }
            );
            assert_eq!(db.current().token_version(), 2);
        }
        assert_eq!(driver.refresh_calls(), 0);
        assert_eq!(
            std::fs::read_dir(dir.path().join("token-recovery"))
                .unwrap()
                .count(),
            0
        );
    }
}

#[tokio::test]
async fn disk_and_database_failure_keeps_pair_without_overwriting_unknown_files() {
    let dir = tempfile::tempdir().unwrap();
    let id = AccountId::generate();
    let db = MemoryStore::arc(creds("OLD", "R1", -1));
    *db.always_fail.lock().unwrap() = true;
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let o = durable(
        db.clone(),
        driver.clone(),
        id,
        dir.path(),
        OrchestratorConfig {
            persist_attempts: 1,
            ..fast_cfg()
        },
    );
    let path = dir.path().join(format!("token-recovery/{id}.pending"));
    std::fs::write(&path, b"unknown-existing-file").unwrap();
    assert!(matches!(
        o.load(id).await,
        Err(OrchestrationError::Recovery(_))
    ));
    assert_eq!(std::fs::read(&path).unwrap(), b"unknown-existing-file");
    std::fs::remove_file(path).unwrap(); // Remove only the test's injected file.
    *db.always_fail.lock().unwrap() = false;
    assert_eq!(o.load(id).await.unwrap().access_token().expose(), "NEW");
    assert_eq!(driver.refresh_calls(), 1);
}

#[tokio::test]
async fn recovery_refuses_database_version_rollback_and_preserves_record() {
    let dir = tempfile::tempdir().unwrap();
    let id = AccountId::generate();
    let db = MemoryStore::arc(creds("OLD", "R1", -1));
    db.set_version(7);
    *db.always_fail.lock().unwrap() = true;
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let o = durable(
        db.clone(),
        driver.clone(),
        id,
        dir.path(),
        OrchestratorConfig {
            persist_attempts: 1,
            ..fast_cfg()
        },
    );
    o.load(id).await.unwrap();
    o.drain_refreshes_until(tokio::time::Instant::now() + Duration::from_secs(1))
        .await;
    drop(o);
    db.set_version(1);
    *db.always_fail.lock().unwrap() = false;
    let restarted = durable(db.clone(), driver.clone(), id, dir.path(), fast_cfg());
    assert!(matches!(
        restarted.recover_pending().await,
        Err(OrchestrationError::Recovery(_))
    ));
    assert!(
        dir.path()
            .join(format!("token-recovery/{id}.pending"))
            .is_file()
    );
    assert_eq!(db.current().token_version(), 1);
    assert_eq!(driver.refresh_calls(), 1);
}

#[tokio::test]
async fn held_recovery_keeps_pending_rotation_and_refuses_replay_without_false_success() {
    let dir = tempfile::tempdir().unwrap();
    let id = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", -1));
    *store.always_fail.lock().unwrap() = true;
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let o = durable(store.clone(), driver.clone(), id, dir.path(), fast_cfg());
    assert_eq!(o.load(id).await.unwrap().access_token().expose(), "NEW");
    o.drain_refreshes_until(tokio::time::Instant::now() + Duration::from_secs(2))
        .await;
    drop(o);
    *store.always_fail.lock().unwrap() = false;
    let restored = durable(store.clone(), driver.clone(), id, dir.path(), fast_cfg());
    let protected = (*restored)
        .clone()
        .with_control(Arc::new(HeldRefreshControl));
    let before = store.stores.load(SeqCst);
    assert!(matches!(
        protected.recover_pending().await,
        Err(OrchestrationError::AdmissionDenied)
    ));
    assert!(matches!(
        protected.load(id).await,
        Err(OrchestrationError::AdmissionDenied)
    ));
    assert_eq!(store.stores.load(SeqCst), before);
    assert_eq!(store.current().token_version(), 1);
    assert_eq!(protected.pending_count(), 1);
    assert_eq!(driver.refresh_calls(), 1);
    assert!(
        dir.path()
            .join(format!("token-recovery/{id}.pending"))
            .is_file()
    );
}
