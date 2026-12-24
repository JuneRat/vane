#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Token orchestration state machine (architecture.md §5.1–§5.2, database.md
//! §5.1) against in-memory doubles. Test-only crate: helpers may `unwrap()`.
use vane_cloud::enums::AccountStatus;

mod common;

use std::{sync::Arc, time::Duration};

use common::*;
use vane_core::{ids::AccountId, secret::SecretString};
use vane_drivers::{DriverRegistry, ErrorKind, RefreshedTokens, StorageDriver};
use vane_server::{OrchestratorConfig, TokenOrchestrator, token::OrchestrationError};

fn fast_cfg() -> OrchestratorConfig {
    OrchestratorConfig {
        retry_attempts: 3,
        retry_backoff: Duration::from_millis(5),
        persist_attempts: 4,
        persist_backoff: Duration::from_millis(5),
        ..OrchestratorConfig::default()
    }
}

#[tokio::test]
async fn cloud_delayed_success_cannot_clear_a_new_cooldown() {
    use vane_cloud::{
        quota::{BreakerState, Channel, Domain, ManualClock, QuotaGovernor},
        upstream::UpstreamCalls,
    };
    use vane_core::enums::QuotaClass;
    let id = AccountId::generate();
    let directory = MockDirectory::arc(vec![MockDirectory::active(id)]);
    let info = directory.accounts.lock().unwrap()[0].clone();
    let governor = Arc::new(QuotaGovernor::new(ManualClock::shared()));
    let tokens = orchestrator_with_governor(
        MemoryStore::arc(creds("OLD", "R1", 3600)),
        MockDriver::shared(),
        directory.clone(),
        fast_cfg(),
        governor.clone(),
    );
    let cloud = UpstreamCalls::new(directory, Arc::new((**tokens).clone()));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let request = tokio::spawn({
        let entered = entered.clone();
        let release = release.clone();
        async move {
            cloud
                .call(
                    &info,
                    Channel::List,
                    QuotaClass::Incremental,
                    Duration::from_secs(1),
                    Duration::from_secs(5),
                    |_| {
                        let entered = entered.clone();
                        let release = release.clone();
                        async move {
                            entered.notify_one();
                            release.notified().await;
                            Ok(())
                        }
                    },
                )
                .await
        }
    });
    entered.notified().await;
    governor.on_rate_limited(id, Domain::Sync);
    release.notify_one();
    request.await.unwrap().unwrap();
    assert_eq!(governor.breaker_state(id, Domain::Sync), BreakerState::Open);
}

#[tokio::test]
async fn cloud_call_with_old_account_snapshot_keeps_the_committed_policy() {
    use vane_cloud::account::RateLimits;
    use vane_cloud::{
        quota::{Channel, ManualClock, PolicyRevision, QuotaGovernor},
        upstream::UpstreamCalls,
    };
    use vane_core::enums::QuotaClass;
    let id = AccountId::generate();
    let directory = MockDirectory::arc(vec![MockDirectory::active(id)]);
    let old_info = directory.accounts.lock().unwrap()[0].clone();
    let governor = Arc::new(QuotaGovernor::new(ManualClock::shared()));
    let tokens = orchestrator_with_governor(
        MemoryStore::arc(creds("OLD", "R1", 3600)),
        MockDriver::shared(),
        directory.clone(),
        fast_cfg(),
        governor.clone(),
    );
    let committed = RateLimits::new(0.25, 0.5).unwrap();
    governor.configure_versioned(id, PolicyRevision::new(2).unwrap(), committed);
    let cloud = UpstreamCalls::new(directory, Arc::new((**tokens).clone()));
    cloud
        .call(
            &old_info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_secs(1),
            Duration::from_secs(1),
            |_| async { Ok(()) },
        )
        .await
        .unwrap();
    assert_eq!(governor.limits(id), Some(committed));
}

#[tokio::test]
async fn cloud_cancelled_probe_releases_its_admission() {
    use vane_cloud::{
        quota::{BreakerState, Channel, Domain, ManualClock, QuotaGovernor},
        upstream::UpstreamCalls,
    };
    use vane_core::enums::QuotaClass;
    let id = AccountId::generate();
    let directory = MockDirectory::arc(vec![MockDirectory::active(id)]);
    let info = directory.accounts.lock().unwrap()[0].clone();
    let clock = ManualClock::shared();
    let governor = Arc::new(QuotaGovernor::new(clock.clone()));
    let tokens = orchestrator_with_governor(
        MemoryStore::arc(creds("OLD", "R1", 3600)),
        MockDriver::shared(),
        directory.clone(),
        fast_cfg(),
        governor.clone(),
    );
    governor.configure(id, info.limits());
    governor.on_rate_limited(id, Domain::Sync);
    clock.advance(Duration::from_secs(info.limits().sync_cooldown_secs()));
    let cloud = UpstreamCalls::new(directory, Arc::new((**tokens).clone()));
    let entered = Arc::new(tokio::sync::Notify::new());
    let request = tokio::spawn({
        let cloud = cloud.clone();
        let info = info.clone();
        let entered = entered.clone();
        async move {
            cloud
                .mutate(
                    &info,
                    Channel::List,
                    QuotaClass::Incremental,
                    Duration::from_secs(1),
                    Duration::from_secs(5),
                    |_| {
                        let entered = entered.clone();
                        async move {
                            entered.notify_one();
                            std::future::pending::<Result<(), vane_drivers::DriverError>>().await
                        }
                    },
                )
                .await
        }
    });
    entered.notified().await;
    assert_eq!(
        governor.breaker_state(id, Domain::Sync),
        BreakerState::HalfOpen
    );
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    clock.advance(Duration::from_secs(10));
    assert!(
        governor
            .try_acquire(id, Channel::List, QuotaClass::Incremental)
            .is_ok(),
        "cancelled probe kept the only half-open slot"
    );
}

fn orchestrator(
    store: Arc<MemoryStore>,
    driver: Arc<MockDriver>,
    directory: Arc<MockDirectory>,
    cfg: OrchestratorConfig,
) -> Arc<TokenOrchestrator> {
    orchestrator_with_governor(
        store,
        driver,
        directory,
        cfg,
        Arc::new(vane_cloud::quota::QuotaGovernor::new(
            vane_cloud::quota::SystemClock::shared(),
        )),
    )
}

fn orchestrator_with_governor(
    store: Arc<MemoryStore>,
    driver: Arc<MockDriver>,
    directory: Arc<MockDirectory>,
    cfg: OrchestratorConfig,
    governor: Arc<vane_cloud::quota::QuotaGovernor>,
) -> Arc<TokenOrchestrator> {
    let mut reg = DriverRegistry::empty();
    reg.register(driver as Arc<dyn StorageDriver>);
    Arc::new(TokenOrchestrator::new(
        store, reg, directory, None, governor, cfg,
    ))
}

fn count_op(
    n: Arc<std::sync::atomic::AtomicU32>,
    fail_until: u32,
    kind: DriverErrorKind,
) -> impl Fn(vane_cloud::credentials::Credentials) -> Fut {
    move |c: vane_cloud::credentials::Credentials| {
        let n = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if n < fail_until {
                Err(kind.into())
            } else {
                Ok(c.access_token().expose().to_owned())
            }
        })
    }
}

#[tokio::test]
async fn mutations_do_not_replay_uncertain_outcomes() {
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
    use vane_drivers::DriverError;

    for error in [
        DriverError::Transport("connection lost".into()),
        DriverError::Protocol("malformed response".into()),
        DriverErrorKind::Retryable.into(),
        DriverError::Upstream {
            code: 40140121,
            kind: ErrorKind::RefreshFailed,
            message: "failed".into(),
        },
    ] {
        let account = AccountId::generate();
        let store = MemoryStore::arc(creds("OLD", "R1", 3600));
        let driver = MockDriver::shared();
        let directory = MockDirectory::arc(vec![MockDirectory::active(account)]);
        let orch = orchestrator(store, driver.clone(), directory.clone(), fast_cfg());
        let attempts = AtomicU32::new(0);
        let admissions = AtomicU32::new(0);
        let result = orch
            .call_mutation_with_admission(
                account,
                || async {
                    admissions.fetch_add(1, SeqCst);
                    true
                },
                |_| {
                    attempts.fetch_add(1, SeqCst);
                    let error = match &error {
                        DriverError::AdmissionDenied => DriverError::AdmissionDenied,
                        DriverError::Transport(message) => DriverError::Transport(message.clone()),
                        DriverError::Protocol(message) => DriverError::Protocol(message.clone()),
                        DriverError::Upstream {
                            code,
                            kind,
                            message,
                        } => DriverError::Upstream {
                            code: *code,
                            kind: *kind,
                            message: message.clone(),
                        },
                    };
                    async move { Err::<(), _>(error) }
                },
            )
            .await;
        assert!(matches!(result, Err(OrchestrationError::Driver(_))));
        assert_eq!(attempts.load(SeqCst), 1);
        assert_eq!(admissions.load(SeqCst), 1);
        assert_eq!(driver.refresh_calls(), 0);
        assert!(directory.statuses.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn mutations_refresh_once_after_definite_auth_rejection_and_gate_the_replay() {
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
    for allow_replay in [true, false] {
        let account = AccountId::generate();
        let store = MemoryStore::arc(creds("OLD", "R1", 3600));
        let driver = MockDriver::shared();
        driver.queue_refresh(Ok(tokens("NEW", "R2")));
        let directory = MockDirectory::arc(vec![MockDirectory::active(account)]);
        let orch = orchestrator(store, driver.clone(), directory, fast_cfg());
        let attempts = Arc::new(AtomicU32::new(0));
        let admissions = AtomicU32::new(0);
        let result = orch
            .call_mutation_with_admission(
                account,
                || async { admissions.fetch_add(1, SeqCst) == 0 || allow_replay },
                count_op(attempts.clone(), 1, DriverErrorKind::AuthExpired),
            )
            .await;
        if allow_replay {
            assert_eq!(result.unwrap(), "NEW");
        } else {
            assert!(matches!(result, Err(OrchestrationError::AdmissionDenied)));
        }
        assert_eq!(attempts.load(SeqCst), if allow_replay { 2 } else { 1 });
        assert_eq!(admissions.load(SeqCst), 2);
        assert_eq!(driver.refresh_calls(), 1);
    }
}

#[tokio::test]
async fn every_auth_replay_and_transient_retry_requires_fresh_admission() {
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    for kind in [
        DriverErrorKind::AuthExpired,
        DriverErrorKind::RefreshThrottled,
        DriverErrorKind::Retryable,
    ] {
        let account = AccountId::generate();
        let store = MemoryStore::arc(creds("OLD", "R1", 3600));
        let driver = MockDriver::shared();
        driver.queue_refresh(Ok(tokens("NEW", "R2")));
        let directory = MockDirectory::arc(vec![MockDirectory::active(account)]);
        let orch = orchestrator(store.clone(), driver.clone(), directory.clone(), fast_cfg());
        let admissions = AtomicU32::new(0);
        let attempts = AtomicU32::new(0);
        let result = orch
            .call_with_admission(
                account,
                || async {
                    admissions.fetch_add(1, SeqCst);
                    true
                },
                |credentials| {
                    let first = attempts.fetch_add(1, SeqCst) == 0;
                    let store = store.clone();
                    async move {
                        if first {
                            if matches!(kind, DriverErrorKind::RefreshThrottled) {
                                store.external_refresh(creds("WINNER", "R2", 3600));
                            }
                            Err(kind.into())
                        } else {
                            Ok(credentials.access_token().expose().to_owned())
                        }
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(admissions.load(SeqCst), 2);
        assert_eq!(attempts.load(SeqCst), 2);
        assert_eq!(
            result,
            match kind {
                DriverErrorKind::AuthExpired => "NEW",
                DriverErrorKind::RefreshThrottled => "WINNER",
                _ => "OLD",
            }
        );
        assert!(directory.refresh_cooldown.lock().unwrap().is_none());
    }
}

#[tokio::test]
async fn admission_refusal_stops_http_replays_without_becoming_an_upstream_error() {
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    for allowed_attempts in [0, 1] {
        let account = AccountId::generate();
        let store = MemoryStore::arc(creds("OLD", "R1", 3600));
        let driver = MockDriver::shared();
        driver.queue_refresh(Ok(tokens("NEW", "R2")));
        let directory = MockDirectory::arc(vec![MockDirectory::active(account)]);
        let orch = orchestrator(store.clone(), driver.clone(), directory.clone(), fast_cfg());
        let admissions = AtomicU32::new(0);
        let attempts = Arc::new(AtomicU32::new(0));
        let error = orch
            .call_with_admission(
                account,
                || async { admissions.fetch_add(1, SeqCst) < allowed_attempts },
                count_op(attempts.clone(), 1, DriverErrorKind::AuthExpired),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, OrchestrationError::AdmissionDenied));
        assert_eq!(attempts.load(SeqCst), allowed_attempts);
        assert_eq!(admissions.load(SeqCst), allowed_attempts + 1);
        assert_eq!(driver.refresh_calls(), allowed_attempts as usize);
        assert_eq!(
            store.current().token_version(),
            u64::from(allowed_attempts) + 1
        );
        assert!(directory.statuses.lock().unwrap().is_empty());
        assert!(directory.refresh_cooldown.lock().unwrap().is_none());
    }
}

#[tokio::test]
async fn concurrent_auth_expired_refreshes_exactly_once_and_replays_with_new_tokens() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", 3600));
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(Arc::clone(&store), Arc::clone(&driver), dir, fast_cfg());

    // Eight concurrent callers all hit 40140125 with the same token_version.
    let mut handles = Vec::new();
    for _ in 0..8 {
        let orch = Arc::clone(&orch);
        handles.push(tokio::spawn(async move {
            orch.call(acct, fail_while("OLD", DriverErrorKind::AuthExpired))
                .await
        }));
    }
    let mut oks = 0;
    for h in handles {
        let r = h.await.unwrap();
        match r {
            Ok(token) => {
                assert_eq!(token, "NEW", "every caller replays with the refreshed pair");
                oks += 1;
            }
            Err(e) => panic!("unexpected {e:?}"),
        }
    }
    assert_eq!(oks, 8);
    assert_eq!(
        driver.refresh_calls(),
        1,
        "same token_version → exactly one refresh"
    );
    assert_eq!(store.current().token_version(), 2);
    // Refresh never extends the refresh token's absolute expiry.
    assert_eq!(
        store.current().credentials().refresh_token_expires_at(),
        ts(1_900_000_000)
    );
}

#[tokio::test]
async fn refresh_throttled_with_unchanged_version_cools_down_for_ten_minutes() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", 3600));
    let driver = MockDriver::shared();
    driver.queue_refresh(Err(DriverErrorKind::RefreshThrottled.into()));
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(
        Arc::clone(&store),
        Arc::clone(&driver),
        Arc::clone(&dir),
        OrchestratorConfig::default(),
    );

    // A `call` whose op reports 40140117 while nobody refreshed: real throttling.
    let r = orch
        .call(acct, fail_while("OLD", DriverErrorKind::RefreshThrottled))
        .await
        .unwrap_err();
    assert!(matches!(r, OrchestrationError::InCooldown { .. }), "{r:?}");
    let until = dir.refresh_cooldown.lock().unwrap().unwrap();
    let ten = until - now();
    assert!(
        ten > time::Duration::minutes(9) && ten <= time::Duration::minutes(10),
        "{ten:?}"
    );
    assert_eq!(
        driver.refresh_calls(),
        0,
        "40140117 on an API call never triggers a blind refresh"
    );

    // While cooling down, an expired access token is not refreshed either.
    *store.inner.lock().unwrap() = Some(
        vane_cloud::credentials::StoredCredentials::new(creds("EXPIRED", "R1", -10), 1).unwrap(),
    );
    let r = orch.load(acct).await.unwrap_err();
    assert!(matches!(r, OrchestrationError::InCooldown { .. }));
    assert_eq!(driver.refresh_calls(), 0);
}

#[tokio::test]
async fn refresh_throttled_with_advanced_version_replays_without_cooldown() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", 3600));
    let driver = MockDriver::shared();
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(
        Arc::clone(&store),
        Arc::clone(&driver),
        Arc::clone(&dir),
        fast_cfg(),
    );

    // The op answers 40140117 but, meanwhile, another process refreshed.
    let store2 = Arc::clone(&store);
    let r = orch
        .call(acct, move |c| {
            let fail = c.access_token().expose() == "OLD";
            let store = Arc::clone(&store2);
            Box::pin(async move {
                if fail {
                    store.external_refresh(creds("WINNER", "R2", 3600));
                    return Err(DriverErrorKind::RefreshThrottled.into());
                }
                Ok(c.access_token().expose().to_owned())
            })
        })
        .await
        .unwrap();
    assert_eq!(r, "WINNER", "replayed with the winner's tokens");
    assert!(
        dir.refresh_cooldown.lock().unwrap().is_none(),
        "no cooldown when token_version advanced"
    );
    assert_eq!(driver.refresh_calls(), 0);
    assert_eq!(store.current().token_version(), 2);
    assert_eq!(
        store.stores.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no refresh, no CAS write"
    );
}

#[tokio::test]
async fn refresh_call_itself_throttled_adopts_the_winner_or_cools_down() {
    for refusal in [
        DriverErrorKind::RefreshThrottled,
        DriverErrorKind::RateLimited,
    ] {
        let acct = AccountId::generate();
        let store = MemoryStore::arc(creds("EXPIRED", "R1", -10));
        let driver = MockDriver::shared();
        let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
        let orch = orchestrator(
            Arc::clone(&store),
            Arc::clone(&driver),
            Arc::clone(&dir),
            OrchestratorConfig::default(),
        );

        // (a) Another writer wins while our refresh is refused by the provider.
        let store2 = Arc::clone(&store);
        driver.on_refresh(move || store2.external_refresh(creds("WINNER", "R2", 3600)));
        driver.queue_refresh(Err(refusal.into()));
        let c = orch.load(acct).await.unwrap();
        assert_eq!(
            c.access_token().expose(),
            "WINNER",
            "adopted the winner's pair, no cooldown"
        );
        assert!(dir.refresh_cooldown.lock().unwrap().is_none());
        assert!(dir.sync_cooldown.lock().unwrap().is_none());
        assert_eq!(driver.refresh_calls(), 1);

        // (b) Nobody else refreshed: real throttling → 10-minute cooldown, no tokens.
        driver.clear_on_refresh();
        *store.inner.lock().unwrap() = Some(
            vane_cloud::credentials::StoredCredentials::new(creds("EXPIRED", "R3", -10), 5)
                .unwrap(),
        );
        *dir.refresh_cooldown.lock().unwrap() = None;
        driver.queue_refresh(Err(refusal.into()));
        let r = orch.load(acct).await.unwrap_err();
        assert!(matches!(r, OrchestrationError::InCooldown { .. }), "{r:?}");
        assert!(dir.refresh_cooldown.lock().unwrap().is_some());
        assert!(dir.sync_cooldown.lock().unwrap().is_some());
        assert_eq!(
            orch.governor()
                .factor(acct, vane_cloud::quota::Domain::Sync),
            1.0
        );
        assert!(matches!(
            orch.load(acct).await,
            Err(OrchestrationError::InCooldown {
                newly_recorded: false,
                ..
            })
        ));
        assert_eq!(driver.refresh_calls(), 2);
    }
}

#[tokio::test]
async fn app_misconfigured_alerts_but_never_touches_the_account() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", 3600));
    let driver = MockDriver::shared();
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(
        Arc::clone(&store),
        Arc::clone(&driver),
        Arc::clone(&dir),
        fast_cfg(),
    );
    let r = orch
        .call(acct, fail_while("OLD", DriverErrorKind::AppMisconfigured))
        .await
        .unwrap_err();
    assert!(matches!(
        r,
        OrchestrationError::Driver(vane_drivers::DriverError::Upstream {
            kind: ErrorKind::AppMisconfigured,
            ..
        })
    ));
    assert!(
        !dir.status_recorded(AccountStatus::ReauthRequired),
        "app errors are not account errors"
    );
    assert_eq!(
        dir.accounts.lock().unwrap()[0].status(),
        AccountStatus::Active
    );
    assert!(dir.refresh_cooldown.lock().unwrap().is_none());
    // Same during a refresh.
    *store.inner.lock().unwrap() = Some(
        vane_cloud::credentials::StoredCredentials::new(creds("EXPIRED", "R1", -10), 1).unwrap(),
    );
    driver.queue_refresh(Err(DriverErrorKind::AppMisconfigured.into()));
    let r = orch.load(acct).await.unwrap_err();
    assert!(matches!(
        r,
        OrchestrationError::Driver(vane_drivers::DriverError::Upstream {
            kind: ErrorKind::AppMisconfigured,
            ..
        })
    ));
    assert_eq!(
        dir.accounts.lock().unwrap()[0].status(),
        AccountStatus::Active
    );
}

#[tokio::test]
async fn reauth_required_marks_the_account_and_stops_retries() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", 3600));
    let driver = MockDriver::shared();
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(
        Arc::clone(&store),
        Arc::clone(&driver),
        Arc::clone(&dir),
        fast_cfg(),
    );
    let r = orch
        .call(acct, fail_while("OLD", DriverErrorKind::ReauthRequired))
        .await
        .unwrap_err();
    assert!(
        matches!(r, OrchestrationError::AccountUnavailable(_)),
        "{r:?}"
    );
    assert!(dir.status_recorded(AccountStatus::ReauthRequired));
    assert_eq!(driver.refresh_calls(), 0);
    // A REAUTH_REQUIRED account refuses further calls without touching the netdisk.
    let r = orch.call(acct, ok_op()).await.unwrap_err();
    assert!(matches!(r, OrchestrationError::AccountUnavailable(_)));
}

#[tokio::test]
async fn rate_limited_is_surfaced_untouched_and_retryable_backs_off() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", 3600));
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(
        Arc::clone(&store),
        MockDriver::shared(),
        Arc::clone(&dir),
        fast_cfg(),
    );

    // 429: no retry, no cooldown written by the orchestrator itself.
    let r = orch
        .call(acct, fail_while("OLD", DriverErrorKind::RateLimited))
        .await
        .unwrap_err();
    assert!(matches!(
        r,
        OrchestrationError::Driver(vane_drivers::DriverError::Upstream {
            kind: ErrorKind::RateLimited,
            ..
        })
    ));
    assert!(
        dir.sync_cooldown.lock().unwrap().is_none(),
        "the caller (resolver) decides to pause sync"
    );

    // Retryable twice, then success: bounded backoff, exactly three calls.
    let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let r = orch
        .call(
            acct,
            count_op(Arc::clone(&attempts), 2, DriverErrorKind::Retryable),
        )
        .await
        .unwrap();
    assert_eq!(r, "OLD");
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);

    // Exhausted retries surface the error.
    let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let r = orch
        .call(
            acct,
            count_op(Arc::clone(&attempts), 10, DriverErrorKind::RefreshFailed),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        r,
        OrchestrationError::Driver(vane_drivers::DriverError::Upstream {
            kind: ErrorKind::RefreshFailed,
            ..
        })
    ));
    assert_eq!(
        attempts.load(std::sync::atomic::Ordering::SeqCst),
        4,
        "initial + 3 retries"
    );
}

#[tokio::test]
async fn proactive_refresh_only_when_expired_and_double_checked_under_lock() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("VALID", "R1", 3600));
    let driver = MockDriver::shared();
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(
        Arc::clone(&store),
        Arc::clone(&driver),
        Arc::clone(&dir),
        fast_cfg(),
    );
    assert_eq!(
        orch.load(acct).await.unwrap().access_token().expose(),
        "VALID"
    );
    assert_eq!(
        driver.refresh_calls(),
        0,
        "a valid token is never refreshed"
    );

    // Expired: one refresh; a second concurrent load re-reads under the lock and
    // simply uses the winner's pair.
    *store.inner.lock().unwrap() = Some(
        vane_cloud::credentials::StoredCredentials::new(creds("EXPIRED", "R1", -10), 7).unwrap(),
    );
    driver.queue_refresh(Ok(tokens("FRESH", "R2")));
    let (a, b) = tokio::join!(orch.load(acct), orch.load(acct));
    assert_eq!(a.unwrap().access_token().expose(), "FRESH");
    assert_eq!(b.unwrap().access_token().expose(), "FRESH");
    assert_eq!(driver.refresh_calls(), 1);
    assert_eq!(store.current().token_version(), 8);
    assert_eq!(
        store.current().credentials().refresh_token_expires_at(),
        ts(1_900_000_000),
        "absolute refresh expiry preserved"
    );
}

#[tokio::test]
async fn db_blips_while_persisting_retry_and_never_lose_the_new_tokens() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("EXPIRED", "R1", -10));
    store
        .fail_next_stores
        .store(2, std::sync::atomic::Ordering::SeqCst);
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("FRESH", "R2")));
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(
        Arc::clone(&store),
        Arc::clone(&driver),
        Arc::clone(&dir),
        fast_cfg(),
    );
    let c = orch.load(acct).await.unwrap();
    assert_eq!(c.access_token().expose(), "FRESH");
    assert_eq!(
        store.stores.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "two blips then success"
    );
    assert_eq!(store.current().token_version(), 2);

    // DB stays down: after bounded retries the pair is buffered in memory; the
    // next load serves it and persists once the DB recovers.
    *store.always_fail.lock().unwrap() = true;
    *store.inner.lock().unwrap() = Some(
        vane_cloud::credentials::StoredCredentials::new(creds("EXPIRED2", "R3", -10), 2).unwrap(),
    );
    driver.queue_refresh(Ok(tokens("FRESH2", "R4")));
    let c = orch.load(acct).await.unwrap();
    assert_eq!(c.access_token().expose(), "FRESH2");
    assert_eq!(
        store.current().credentials().access_token().expose(),
        "EXPIRED2",
        "not persisted yet"
    );
    *store.always_fail.lock().unwrap() = false;
    let c = orch.load(acct).await.unwrap();
    assert_eq!(c.access_token().expose(), "FRESH2");
    assert_eq!(
        store.current().credentials().access_token().expose(),
        "FRESH2",
        "buffered pair persisted on the next load"
    );
    assert_eq!(store.current().token_version(), 3);
    assert_eq!(
        driver.refresh_calls(),
        2,
        "no second refresh for the same version"
    );
}

#[tokio::test]
async fn version_conflict_during_persist_adopts_the_winner() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("EXPIRED", "R1", -10));
    let driver = MockDriver::shared();
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    // The other writer lands while our refresh call is in flight.
    let store2 = Arc::clone(&store);
    driver.on_refresh(move || store2.external_refresh(creds("THEIRS", "R9", 3600)));
    driver.queue_refresh(Ok(RefreshedTokens {
        access_token: SecretString::new("OURS"),
        refresh_token: SecretString::new("R2"),
        expires_in: 7200,
    }));
    let orch = orchestrator(
        Arc::clone(&store),
        Arc::clone(&driver),
        Arc::clone(&dir),
        fast_cfg(),
    );
    let c = orch.load(acct).await.unwrap();
    assert_eq!(
        c.access_token().expose(),
        "THEIRS",
        "the CAS lost: the winner's stored pair is what gets used"
    );
    assert_eq!(c.refresh_token().expose(), "R9", "pair is coherent");
    // CAS lost: nothing overwritten, the stored pair is the winner's.
    assert_eq!(
        store.stores.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "exactly one CAS attempt"
    );
    assert_eq!(
        store.current().credentials().access_token().expose(),
        "THEIRS"
    );
    assert_eq!(store.current().token_version(), 2);
    assert!(
        dir.refresh_cooldown.lock().unwrap().is_none(),
        "a lost CAS is not throttling"
    );
}

#[tokio::test]
async fn transient_failure_before_auth_expired_still_gets_its_refresh() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", 3600));
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(Arc::clone(&store), Arc::clone(&driver), dir, fast_cfg());
    // Call 1: a transport blip; call 2 (same token): 40140125; call 3: ok.
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let calls2 = Arc::clone(&calls);
    let r = orch
        .call(acct, move |c| {
            let n = calls2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let stale = c.access_token().expose() == "OLD";
            let token = c.access_token().expose().to_owned();
            Box::pin(async move {
                match (n, stale) {
                    (0, _) => Err(DriverErrorKind::Retryable.into()),
                    (_, true) => Err(DriverErrorKind::AuthExpired.into()),
                    (_, false) => Ok(token),
                }
            })
        })
        .await
        .unwrap();
    assert_eq!(
        r, "NEW",
        "the retry budget must not consume the one refresh"
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(driver.refresh_calls(), 1);
    assert_eq!(store.current().token_version(), 2);
}

#[tokio::test]
async fn buffered_tokens_are_served_without_touching_a_broken_store() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("EXPIRED", "R1", -10));
    *store.always_fail.lock().unwrap() = true;
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("FRESH", "R2")));
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(Arc::clone(&store), Arc::clone(&driver), dir, fast_cfg());
    // Writes fail: after bounded retries the pair is buffered.
    let c = orch.load(acct).await.unwrap();
    assert_eq!(c.access_token().expose(), "FRESH");
    // Reads fail too now: the buffered pair is still served, straight from
    // memory, instead of the follow-up store read failing the whole load.
    store
        .fail_next_loads
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let reads_before = store.loads.load(std::sync::atomic::Ordering::SeqCst);
    let c = orch.load(acct).await.unwrap();
    assert_eq!(c.access_token().expose(), "FRESH");
    assert_eq!(
        store.loads.load(std::sync::atomic::Ordering::SeqCst),
        reads_before,
        "no store read while a buffered pair is pending and unpersistable"
    );
    // Recovery persists the buffer under its successor version.
    *store.always_fail.lock().unwrap() = false;
    let c = orch.load(acct).await.unwrap();
    assert_eq!(c.access_token().expose(), "FRESH");
    assert_eq!(store.current().token_version(), 2);
    assert_eq!(
        store.current().credentials().access_token().expose(),
        "FRESH"
    );
    assert_eq!(driver.refresh_calls(), 1);
}

#[tokio::test]
async fn refresh_rejected_refreshes_a_kicked_token_once_and_reuses_the_stored_successor() {
    use vane_server::AccountDirectory;
    let acct = AccountId::generate();
    // Stored pair looks valid for another hour, yet 115 refuses it (kicked).
    let store = MemoryStore::arc(creds("OLD", "R1", 3600));
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(
        Arc::clone(&store),
        Arc::clone(&driver),
        Arc::clone(&dir),
        fast_cfg(),
    );
    let kicked = creds("OLD", "R1", 3600);
    let c = orch.refresh_rejected(acct, &kicked).await.unwrap();
    assert_eq!(
        c.access_token().expose(),
        "NEW",
        "the refused pair is refreshed"
    );
    assert_eq!(c.refresh_token().expose(), "R2");
    assert_eq!(driver.refresh_calls(), 1);
    assert_eq!(store.current().token_version(), 2);
    // Asked again with the same stale pair: the store already moved on, so
    // the stored successor is returned without a second refresh.
    let c = orch.refresh_rejected(acct, &kicked).await.unwrap();
    assert_eq!(c.access_token().expose(), "NEW");
    assert_eq!(driver.refresh_calls(), 1);
    assert_eq!(store.current().token_version(), 2);
    // An account that is already REAUTH_REQUIRED is refused without a call.
    dir.set_status(acct, AccountStatus::ReauthRequired)
        .await
        .unwrap();
    let r = orch.refresh_rejected(acct, &kicked).await.unwrap_err();
    assert!(matches!(r, OrchestrationError::AccountUnavailable(_)));
    assert_eq!(driver.refresh_calls(), 1);
}

#[tokio::test]
async fn disabled_accounts_and_unknown_drivers_are_refused() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("VALID", "R1", 3600));
    let mut info = MockDirectory::active(acct);
    info = info.with_status(AccountStatus::Disabled);
    let dir = MockDirectory::arc(vec![info]);
    let orch = orchestrator(store, MockDriver::shared(), dir, fast_cfg());
    let r = orch.load(acct).await.unwrap_err();
    assert!(matches!(r, OrchestrationError::AccountUnavailable(_)));
}

#[tokio::test]
async fn rejected_pending_pair_never_falls_back_or_refreshes_an_unpersisted_version() {
    use std::sync::atomic::Ordering::SeqCst;
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("A", "RA", -10));
    *store.always_fail.lock().unwrap() = true;
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("B", "RB")));
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(store.clone(), driver.clone(), dir, fast_cfg());
    let rejected = orch.load(acct).await.unwrap();
    assert_eq!(rejected.access_token().expose(), "B");
    assert_eq!(store.current().credentials().access_token().expose(), "A");
    let reads = store.loads.load(SeqCst);
    // Both readable-but-unwritable and fully unavailable stores preserve B.
    for failed_reads in [0, 1] {
        store.fail_next_loads.store(failed_reads, SeqCst);
        let mut calls = Vec::new();
        for _ in 0..8 {
            let orch = orch.clone();
            let rejected = rejected.clone();
            calls.push(tokio::spawn(async move {
                orch.refresh_rejected(acct, &rejected).await
            }));
        }
        for call in calls {
            assert!(
                matches!(call.await.unwrap(), Err(OrchestrationError::PersistencePending(id)) if id == acct)
            );
        }
        assert_eq!(store.loads.load(SeqCst), reads);
        assert_eq!(driver.refresh_calls(), 1);
        assert_eq!(orch.load(acct).await.unwrap().access_token().expose(), "B");
    }
    store.fail_next_loads.store(0, SeqCst);
    *store.always_fail.lock().unwrap() = false;
    driver.queue_refresh(Ok(tokens("C", "RC")));
    let (first, second) = tokio::join!(
        orch.refresh_rejected(acct, &rejected),
        orch.refresh_rejected(acct, &rejected)
    );
    for result in [first, second] {
        let pair = result.unwrap();
        assert_eq!(pair.access_token().expose(), "C");
        assert_eq!(pair.refresh_token().expose(), "RC");
    }
    assert_eq!(store.current().token_version(), 3);
    assert_eq!(
        driver.refresh_calls(),
        2,
        "B persisted before its one refresh, concurrent callers share C"
    );
}

#[tokio::test]
async fn rejected_pending_pair_adopts_reauthorization_only_after_reading_the_winner() {
    use std::sync::atomic::Ordering::SeqCst;
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("A", "RA", -10));
    *store.always_fail.lock().unwrap() = true;
    let driver = MockDriver::shared();
    driver.queue_refresh(Ok(tokens("B", "RB")));
    let dir = MockDirectory::arc(vec![MockDirectory::active(acct)]);
    let orch = orchestrator(store.clone(), driver.clone(), dir, fast_cfg());
    let rejected = orch.load(acct).await.unwrap();
    store.external_refresh(creds("REAUTHORIZED", "NEW_REFRESH", 3600));
    *store.always_fail.lock().unwrap() = false;
    store.fail_next_loads.store(1, SeqCst);
    assert!(matches!(
        orch.refresh_rejected(acct, &rejected).await,
        Err(OrchestrationError::Store(_))
    ));
    // A failed winner read must not discard the sole buffered pair. If writes
    // fail again, it remains protected instead of silently selecting old state.
    *store.always_fail.lock().unwrap() = true;
    assert!(matches!(
        orch.refresh_rejected(acct, &rejected).await,
        Err(OrchestrationError::PersistencePending(_))
    ));
    *store.always_fail.lock().unwrap() = false;
    let pair = orch.refresh_rejected(acct, &rejected).await.unwrap();
    assert_eq!(pair.access_token().expose(), "REAUTHORIZED");
    assert_eq!(pair.refresh_token().expose(), "NEW_REFRESH");
    assert_eq!(store.current().token_version(), 2);
    assert_eq!(
        driver.refresh_calls(),
        1,
        "the reauthorization winner needs no refresh"
    );
    assert_eq!(orch.load(acct).await.unwrap(), pair);
}

#[tokio::test]
async fn account_disabled_while_waiting_for_quota_never_sends_the_operation() {
    use vane_server::AccountDirectory;
    let id = AccountId::generate();
    let directory = MockDirectory::arc(vec![MockDirectory::active(id)]);
    let driver = MockDriver::shared();
    let o = orchestrator(
        MemoryStore::arc(creds("OLD", "R1", 3600)),
        driver.clone(),
        directory.clone(),
        fast_cfg(),
    );
    let result: Result<(), OrchestrationError> = o
        .call_mutation_with_admission(
            id,
            || async {
                directory
                    .set_status(id, AccountStatus::Disabled)
                    .await
                    .unwrap();
                true
            },
            |_| async { panic!("disabled account sent an upstream operation") },
        )
        .await;
    assert!(
        matches!(result, Err(OrchestrationError::AccountUnavailable(account)) if account == id)
    );
    assert_eq!(driver.refresh_calls(), 0);
}

#[tokio::test]
async fn rotation_during_quota_wait_uses_the_winner_on_the_first_attempt() {
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
    let id = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", 3600));
    let driver = MockDriver::shared();
    let o = orchestrator(
        store.clone(),
        driver.clone(),
        MockDirectory::arc(vec![MockDirectory::active(id)]),
        fast_cfg(),
    );
    let attempts = AtomicU32::new(0);
    let result = o
        .call_with_admission(
            id,
            || async {
                if store.current().token_version() == 1 {
                    store.external_refresh(creds("WINNER", "R2", 3600));
                }
                true
            },
            |credentials| {
                attempts.fetch_add(1, SeqCst);
                async move {
                    if credentials.access_token().expose() == "OLD" {
                        Err(DriverErrorKind::AuthExpired.into())
                    } else {
                        Ok(credentials.access_token().expose().to_owned())
                    }
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(result, "WINNER");
    assert_eq!(attempts.load(SeqCst), 1);
    assert_eq!(driver.refresh_calls(), 0);
    assert_eq!(store.current().token_version(), 2);
}

#[tokio::test]
async fn cloud_services_share_cooldown_without_consuming_playback_or_replaying_writes() {
    use vane_cloud::{
        quota::{Channel, ManualClock, QuotaGovernor},
        upstream::UpstreamCalls,
    };
    use vane_core::enums::QuotaClass;
    let id = AccountId::generate();
    let directory = MockDirectory::arc(vec![MockDirectory::active(id)]);
    let info = directory.accounts.lock().unwrap()[0].clone();
    let governor = Arc::new(QuotaGovernor::new(Arc::new(ManualClock::new())));
    let o = orchestrator_with_governor(
        MemoryStore::arc(creds("OLD", "R1", 3600)),
        MockDriver::shared(),
        directory.clone(),
        fast_cfg(),
        governor.clone(),
    );
    let shared = Arc::new((**o).clone());
    let background = UpstreamCalls::new(directory.clone(), shared.clone());
    let playback = UpstreamCalls::new(directory.clone(), shared);
    let result: Result<(), OrchestrationError> = background
        .call(
            &info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_millis(100),
            Duration::from_secs(1),
            |_| async { Err(DriverErrorKind::RateLimited.into()) },
        )
        .await;
    assert!(matches!(result, Err(OrchestrationError::Driver(_))));
    assert!(directory.sync_cooldown.lock().unwrap().is_some());
    let refused: Result<(), OrchestrationError> = background
        .mutate(
            &info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_millis(100),
            Duration::from_secs(1),
            |_| async { panic!("cooling background sent a write") },
        )
        .await;
    assert!(matches!(refused, Err(OrchestrationError::AdmissionDenied)));
    let played = playback
        .call(
            &info,
            Channel::Downurl,
            QuotaClass::Playback,
            Duration::from_millis(100),
            Duration::from_secs(1),
            |_| async { Ok(302) },
        )
        .await
        .unwrap();
    assert_eq!(played, 302);
    assert!(
        governor
            .retry_after(id, vane_cloud::quota::Domain::Sync)
            .is_some()
    );
    assert!(
        governor
            .retry_after(id, vane_cloud::quota::Domain::Playback)
            .is_none()
    );
}

#[test]
fn cloud_failures_do_not_display_provider_or_storage_secrets() {
    let storage =
        OrchestrationError::Store(vane_cloud::credentials::CredentialStoreError::Backend(
            Box::new(std::io::Error::other("private-token-value")),
        ));
    let provider = OrchestrationError::Driver(vane_drivers::DriverError::Transport(
        "private-cookie-value".into(),
    ));
    for error in [storage, provider] {
        assert!(!error.to_string().contains("private-"));
        assert!(!format!("{error:?}").contains("private-"));
    }
    for version in [0, i64::MAX as u64, u64::MAX] {
        assert!(vane_cloud::token::PendingPersist::new(version, creds("NEW", "R2", 3600)).is_err());
    }
}

#[tokio::test]
async fn exhausted_stored_version_refuses_refresh_before_rotating_the_provider_pair() {
    let id = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", -1));
    store.set_version(i64::MAX as u64);
    let driver = MockDriver::shared();
    let o = orchestrator(
        store.clone(),
        driver.clone(),
        MockDirectory::arc(vec![MockDirectory::active(id)]),
        fast_cfg(),
    );
    assert!(matches!(
        o.load(id).await,
        Err(OrchestrationError::Store(
            vane_cloud::credentials::CredentialStoreError::InvalidVersion(_)
        ))
    ));
    assert_eq!(driver.refresh_calls(), 0);
    assert_eq!(store.stores.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(o.pending_count(), 0);
    assert_eq!(store.current().credentials().access_token().expose(), "OLD");
}
