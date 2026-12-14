use super::*;
use std::{
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::Semaphore;
use vane_cloud::enums::AccountStatus;
use vane_cloud::{
    account::AccountDirectory,
    quota::{Channel, Clock},
};
use vane_core::{enums::QuotaClass, ids::SyncRunId};
use vane_db::{
    credential_store::PgCredentialStore,
    repos::{events, pending_deletes},
};
use vane_library_adapter::{ApprovalSelection, RunOptions, RunOutcome};
use vane_server::{App, BootstrapDeps, PgAccountDirectory, ReloadSource};

/// Hold one actual quota sleep, signal its entry, then advance deterministically.
#[derive(Debug)]
struct HeldClock {
    nanos: AtomicU64,
    armed: AtomicBool,
    entered: Semaphore,
    release: Semaphore,
}
impl HeldClock {
    fn shared() -> Arc<Self> {
        Arc::new(Self {
            nanos: AtomicU64::new(0),
            armed: AtomicBool::new(false),
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
        })
    }
    fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }
    async fn wait(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
    }
    fn resume(&self) {
        self.release.add_permits(1);
    }
}
impl Clock for HeldClock {
    fn now(&self) -> Duration {
        Duration::from_nanos(self.nanos.load(Ordering::SeqCst))
    }
    fn sleep_until(&self, until: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            if self.armed.swap(false, Ordering::SeqCst) {
                self.entered.add_permits(1);
                self.release.acquire().await.unwrap().forget();
            }
            self.nanos
                .fetch_max(u64::try_from(until.as_nanos()).unwrap(), Ordering::SeqCst);
        })
    }
}

async fn setup(pool: &PgPool) -> (Fixture, Arc<HeldClock>, Arc<MockServer>, AccountId, TaskId) {
    let wire = Arc::new(MockServer::start().await);
    mount_instant_flow(&wire).await;
    let storage = MockDriver::shared();
    let dir = tempfile::tempdir().unwrap();
    let env = test_env(dir.path(), pool.connect_options().to_url_lossy().as_str());
    let cfg = vane_core::config::StaticConfig::load_with(&Default::default(), &env, &[]).unwrap();
    let clock = HeldClock::shared();
    let app = App::bootstrap_with_clock(
        cfg,
        ReloadSource {
            cli: Default::default(),
            env: Box::new(env.clone()),
            default_paths: vec![],
        },
        BootstrapDeps {
            open115: Arc::new(
                Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 1000).unwrap(),
            ),
            storage_overrides: vec![storage.clone()],
            events: Some(Arc::new(vane_server::events::EventService::with_client(
                vane_drivers::open115::events::EventClient::with_bases(
                    &wire.uri(),
                    &wire.uri(),
                    &wire.uri(),
                )
                .unwrap(),
            ))),
            combined_auth: None,
            browser_sessions: None,
        },
        clock.clone(),
    )
    .await
    .unwrap();
    configure_test_app_id(&app).await;
    vane_server::library::suspend_for_test(&app).await;
    let fx = Fixture {
        app,
        env,
        storage,
        tag: uuid::Uuid::now_v7().simple().to_string(),
        _dir: dir,
        _wire: wire.clone(),
    };
    let account = create_account(&fx.app, "cloud-wait").await;
    let (task, _) = create_task(&fx.app, account, format!("{}/library", fx.root()), None).await;
    wire.reset().await;
    (fx, clock, wire, account, task)
}

async fn prime(app: &App, account: AccountId, channel: Channel, clock: &HeldClock) {
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(account)
        .await
        .unwrap();
    app.governor
        .configure_versioned(account, info.quota_revision(), info.limits());
    app.governor.seed_cooldowns(
        account,
        info.sync_cooldown_until(),
        info.playback_cooldown_until(),
    );
    app.governor
        .acquire_owned(account, channel, QuotaClass::Incremental)
        .await
        .unwrap()
        .success();
    clock.arm();
}
async fn rotate(app: &App, account: AccountId) {
    let store = PgCredentialStore::new(app.pool.clone(), app.key.clone());
    let current = store.load(account).await.unwrap();
    store
        .store_refreshed(
            account,
            current.token_version(),
            &creds("AT-WAIT-WINNER", "RT-WAIT-WINNER", 3600),
        )
        .await
        .unwrap();
}
async fn released(app: &App, task: TaskId) {
    let guard = app
        .locks
        .try_acquire(LockDomain::SyncTask, task.as_uuid())
        .await
        .unwrap()
        .expect("task lock released");
    guard.unlock().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn listing_wait_reloads_shared_credentials_and_rejects_disabled_accounts() {
    for disabled in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, clock, _wire, account, task) = setup(&pool).await;
            set_listing(
                &fx.storage,
                vec![sfile("101", "Movie.mkv", 700 * 1024 * 1024, "pc-video")],
            );
            prime(&fx.app, account, Channel::List, &clock).await;
            let engine = fx.app.engine.clone();
            let run = tokio::spawn(async move {
                engine
                    .run_scoped_full(task, "", RunOptions::default())
                    .await
                    .unwrap()
            });
            clock.wait().await;
            assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
            if disabled {
                accounts::set_status(&pool, account, AccountStatus::Disabled)
                    .await
                    .unwrap();
            } else {
                rotate(&fx.app, account).await;
            }
            clock.resume();
            let result = run.await.unwrap();
            if disabled {
                assert!(matches!(result, RunOutcome::Aborted(_)), "{result:?}");
                assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
            } else {
                assert!(matches!(result, RunOutcome::Completed(_)), "{result:?}");
                assert!(
                    fx.storage
                        .listing_tokens
                        .lock()
                        .unwrap()
                        .iter()
                        .all(|token| token == "AT-WAIT-WINNER")
                );
                assert!(!fx.storage.listing_tokens.lock().unwrap().is_empty());
            }
            assert_eq!(fx.storage.refresh_calls(), 0);
            released(&fx.app, task).await;
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn persistent_cancel_during_listing_wait_sends_nothing_and_releases_lock() {
    event_cases::with_event_database(|pool| async move {
        let (fx, clock, _wire, account, task) = setup(&pool).await;
        prime(&fx.app, account, Channel::List, &clock).await;
        let engine = fx.app.engine.clone();
        let run = tokio::spawn(async move {
            engine
                .run_scoped_full(task, "", RunOptions::default())
                .await
                .unwrap()
        });
        clock.wait().await;
        let rows = sync_runs::list_for_task(&pool, task, 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(
            sync_runs::request_cancel(&pool, SyncRunId::from_uuid(rows[0].id))
                .await
                .unwrap()
        );
        let result = tokio::time::timeout(Duration::from_secs(3), run)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, RunOutcome::Cancelled(_)), "{result:?}");
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        released(&fx.app, task).await;
        clock.resume();
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn attachment_wait_preserves_completed_video_and_foreign_files() {
    for disabled in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, clock, wire, account, task) = setup(&pool).await;
            set_listing(
                &fx.storage,
                vec![
                    sfile("101", "Movie.mkv", 700 * 1024 * 1024, "pc-video"),
                    sfile("102", "Movie.srt", 8, "pc-subtitle"),
                ],
            );
            std::fs::create_dir_all(format!("{}/library", fx.root())).unwrap();
            let foreign = format!("{}/library/foreign.txt", fx.root());
            std::fs::write(&foreign, b"untouched").unwrap();
            fx.storage.default_download(
                Box::leak(format!("{}/subtitle", wire.uri()).into_boxed_str()),
                Some(7200),
            );
            Mock::given(path("/subtitle"))
                .respond_with(ResponseTemplate::new(200).set_body_string("subtitle"))
                .expect(if disabled { 0 } else { 1 })
                .mount(&wire)
                .await;
            prime(&fx.app, account, Channel::Downurl, &clock).await;
            let engine = fx.app.engine.clone();
            let run = tokio::spawn(async move {
                engine
                    .run_scoped_full(task, "", RunOptions::default())
                    .await
                    .unwrap()
            });
            clock.wait().await;
            assert!(std::path::Path::new(&format!("{}/library/Movie.strm", fx.root())).exists());
            assert!(fx.storage.download_calls().is_empty());
            if disabled {
                accounts::set_status(&pool, account, AccountStatus::Disabled)
                    .await
                    .unwrap();
            } else {
                rotate(&fx.app, account).await;
            }
            clock.resume();
            let result = run.await.unwrap();
            if disabled {
                assert!(matches!(result, RunOutcome::Aborted(_)), "{result:?}");
                assert!(fx.storage.download_calls().is_empty());
            } else {
                assert!(matches!(result, RunOutcome::Completed(_)), "{result:?}");
                assert_eq!(
                    *fx.storage.download_tokens.lock().unwrap(),
                    vec!["AT-WAIT-WINNER"]
                );
            }
            assert!(std::path::Path::new(&format!("{}/library/Movie.strm", fx.root())).exists());
            assert_eq!(std::fs::read(&foreign).unwrap(), b"untouched");
            wire.verify().await;
            released(&fx.app, task).await;
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn delete_recheck_wait_reloads_credentials_or_keeps_unverified_entries_pending() {
    for disabled in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, clock, _wire, account, task) = setup(&pool).await;
            sqlx::query("UPDATE sync_tasks SET delete_budget_config=$2 WHERE id=$1")
                .bind(task.as_uuid())
                .bind(serde_json::json!({"video":{"max_count":0,"min_count":0,"percent":0}}))
                .execute(&pool)
                .await
                .unwrap();
            set_listing(
                &fx.storage,
                vec![sfile("101", "Movie.mkv", 700 * 1024 * 1024, "pc-video")],
            );
            let initial = fx
                .app
                .engine
                .run_scoped_full(task, "", RunOptions::default())
                .await
                .unwrap();
            assert!(matches!(initial, RunOutcome::Completed(_)));
            // Two distinct complete Missing observations and independent time
            // grace qualify the real freeze path before the held quota wait.
            set_listing(&fx.storage, vec![]);
            fx.storage
                .presence_results
                .lock()
                .unwrap()
                .push_back(vane_drivers::ObjectPresence::Missing);
            let first = fx
                .app
                .engine
                .run_scoped_full(task, "", RunOptions::default())
                .await
                .unwrap();
            assert!(matches!(first, RunOutcome::Completed(_)), "{first:?}");
            super::library_cases::age_missing(&pool, task).await;
            fx.storage
                .presence_results
                .lock()
                .unwrap()
                .push_back(vane_drivers::ObjectPresence::Missing);
            let freeze_run = fx
                .app
                .engine
                .run_scoped_full(task, "", RunOptions::default())
                .await
                .unwrap();
            assert!(
                matches!(freeze_run, RunOutcome::DeleteFrozen(_)),
                "{freeze_run:?}"
            );
            assert_eq!(
                pending_deletes::list_pending(&pool, task)
                    .await
                    .unwrap()
                    .len(),
                1
            );
            fx.storage.presence_results.lock().unwrap().push_back(
                vane_drivers::ObjectPresence::Present(vane_core::ids::FileId::new("101").unwrap()),
            );
            fx.storage.recheck_tokens.lock().unwrap().clear();
            fx.storage.presence_calls.lock().unwrap().clear();
            let listings_before = fx.storage.listing_calls.lock().unwrap().len();
            prime(&fx.app, account, Channel::List, &clock).await;
            let engine = fx.app.engine.clone();
            let run = tokio::spawn(async move {
                engine
                    .approve_pending(task, ApprovalSelection::All)
                    .await
                    .unwrap()
            });
            clock.wait().await;
            assert!(fx.storage.recheck_tokens.lock().unwrap().is_empty());
            if disabled {
                accounts::set_status(&pool, account, AccountStatus::Disabled)
                    .await
                    .unwrap();
            } else {
                rotate(&fx.app, account).await;
            }
            clock.resume();
            let report = run.await.unwrap();
            if disabled {
                assert_eq!(report.left_pending, 1);
                assert!(fx.storage.presence_calls.lock().unwrap().is_empty());
                assert!(fx.storage.recheck_tokens.lock().unwrap().is_empty());
                assert_eq!(
                    fx.storage.listing_calls.lock().unwrap().len(),
                    listings_before
                );
                assert_eq!(
                    pending_deletes::list_pending(&pool, task)
                        .await
                        .unwrap()
                        .len(),
                    1
                );
                assert!(
                    fx.storage
                        .listing_tokens
                        .lock()
                        .unwrap()
                        .iter()
                        .all(|t| t == "AT-NEW")
                );
            } else {
                assert_eq!(report.cancelled_reappeared.len(), 1);
                assert!(
                    pending_deletes::list_pending(&pool, task)
                        .await
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(
                    *fx.storage.recheck_tokens.lock().unwrap(),
                    vec!["AT-WAIT-WINNER"]
                );
                assert_eq!(*fx.storage.presence_calls.lock().unwrap(), vec!["101"]);
            }
            assert!(std::path::Path::new(&format!("{}/library/Movie.strm", fx.root())).exists());
            released(&fx.app, task).await;
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn cookie_event_wait_rechecks_generation_enabled_account_and_persisted_cooldown() {
    for change in ["generation", "enabled", "account", "cooldown"] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, clock, wire, account, _task) = setup(&pool).await;
            let cookie = b"UID=42_A1; CID=old; SEID=s; KID=k";
            let encrypted = fx
                .app
                .key
                .seal(cookie, &vane_core::crypto::RowAad::EventCookie(account))
                .unwrap();
            events::save_cookie(&pool, account, &encrypted)
                .await
                .unwrap();
            Mock::given(path("/android/behavior/detail"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"state":true,"data":{"list":[]}})),
                )
                .expect(0)
                .mount(&wire)
                .await;
            prime(&fx.app, account, Channel::List, &clock).await;
            let app = fx.app.clone();
            let tick = tokio::spawn(async move { app.events.tick(&app).await.unwrap() });
            clock.wait().await;
            match change {
                "generation" => events::save_cookie(&pool, account, &encrypted)
                    .await
                    .unwrap(),
                "enabled" => events::set_enabled(&pool, account, false).await.unwrap(),
                "account" => {
                    accounts::set_status(&pool, account, AccountStatus::Disabled)
                        .await
                        .unwrap();
                }
                "cooldown" => {
                    accounts::extend_cooldown(
                        &pool,
                        account,
                        vane_library_adapter::Domain::Sync,
                        time::OffsetDateTime::now_utc() + time::Duration::minutes(5),
                    )
                    .await
                    .unwrap();
                }
                _ => unreachable!(),
            }
            clock.resume();
            tick.await.unwrap();
            let guard = fx
                .app
                .locks
                .try_acquire(LockDomain::AccountEvents, account.as_uuid())
                .await
                .unwrap()
                .expect("event lock released");
            guard.unlock().await.unwrap();
            assert!(wire.received_requests().await.unwrap().is_empty());
            let source = events::source(&pool, account).await.unwrap().unwrap();
            assert_ne!(source.issue_code.as_deref(), Some("AUTH_REQUIRED"));
            assert!(source.last_success_at.is_none());
            wire.verify().await;
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}
