#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `DirectLinkResolver` singleflight, fail-closed lookup, TTL policy and the
//! playback-side token state machine (architecture.md §3.2, §4, §5.2).
//! Built with the `test-hooks` feature for deterministic interleavings.
//! Test-only crate: helpers may `unwrap()`.
use vane_cloud::enums::AccountStatus;

mod common;

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::SeqCst},
    },
    time::Duration,
};

use common::*;
use vane_core::{
    enums::QuotaClass,
    ids::{AccountId, PlayKey, TaskId},
};
use vane_drivers::{DriverRegistry, StorageDriver};
use vane_library_adapter::{BreakerState, Domain, ManualClock, QuotaGovernor};
use vane_proxy::{LinkResolver, ResolveError, ResolveRequest, ResolvedLink};
use vane_server::{
    AccountInfo, DirectLinkResolver, OrchestratorConfig, ResolverConfig, TokenOrchestrator,
};

fn req<'a>(
    pk: &'a PlayKey,
    ua: &'a str,
    allowed: Option<&'a std::collections::HashSet<TaskId>>,
) -> ResolveRequest<'a> {
    ResolveRequest {
        user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
        driver: vane_core::enums::DriverKind::Open115,
        play_key: pk,
        media_server_id: allowed
            .map(|_| vane_core::ids::MediaServerId::from_uuid(uuid::Uuid::from_u128(1))),
        user_agent: ua,
        client_ip: Some("203.0.113.9".parse().unwrap()),
        class: QuotaClass::Playback,
    }
}

fn fast_orchestrator(
    store: Arc<MemoryStore>,
    driver: Arc<MockDriver>,
    dir: Arc<MockDirectory>,
    governor: Arc<QuotaGovernor>,
) -> Arc<TokenOrchestrator> {
    let mut reg = DriverRegistry::empty();
    reg.register(driver as Arc<dyn StorageDriver>);
    Arc::new(TokenOrchestrator::new(
        store,
        reg,
        dir,
        None,
        governor,
        OrchestratorConfig {
            retry_backoff: Duration::from_millis(5),
            persist_backoff: Duration::from_millis(5),
            ..OrchestratorConfig::default()
        },
    ))
}

struct Fixture {
    resolver: Arc<DirectLinkResolver>,
    lookup: Arc<MockLookup>,
    dir: Arc<MockDirectory>,
    driver: Arc<MockDriver>,
    store: Arc<MemoryStore>,
    task: TaskId,
    key: PlayKey,
    /// The governor's clock: tests move it instead of waiting.
    clock: Arc<ManualClock>,
    governor: Arc<QuotaGovernor>,
}

fn fixture(accounts: Vec<AccountInfo>, store: Arc<MemoryStore>) -> Fixture {
    fixture_with_resolver_config(accounts, store, ResolverConfig::default())
}

fn fixture_with_resolver_config(
    accounts: Vec<AccountInfo>,
    store: Arc<MemoryStore>,
    resolver_config: ResolverConfig,
) -> Fixture {
    let driver = MockDriver::shared();
    let account = accounts[0].id();
    let dir = MockDirectory::arc(accounts);
    let lookup = MockLookup::arc();
    let task = TaskId::generate();
    let key = PlayKey::new("dtctprlmfkl4exiok").unwrap();
    lookup.add(key.as_str(), account, task);
    let clock = ManualClock::shared();
    let governor = Arc::new(QuotaGovernor::new(clock.clone()));
    let orchestrator = fast_orchestrator(
        Arc::clone(&store),
        Arc::clone(&driver),
        Arc::clone(&dir),
        governor.clone(),
    );
    let resolver = DirectLinkResolver::new(
        Arc::clone(&lookup) as Arc<dyn vane_server::ManagedLookup>,
        Arc::clone(&dir) as Arc<dyn vane_server::AccountDirectory>,
        orchestrator,
        {
            let mut reg = DriverRegistry::empty();
            reg.register(Arc::clone(&driver) as Arc<dyn StorageDriver>);
            reg
        },
        resolver_config,
    )
    .unwrap();
    Fixture {
        resolver: Arc::new(resolver),
        lookup,
        dir,
        driver,
        store,
        task,
        key,
        clock,
        governor,
    }
}

#[tokio::test]
async fn first_caller_dropped_mid_flight_does_not_double_fetch_and_still_caches() {
    let acct = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(acct)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    f.driver.queue_download(Download::Delay(
        Duration::from_millis(300),
        Box::new(Download::Ok {
            url: "https://cdn.example/a.mkv?t=1",
            expires_in_secs: Some(7200),
        }),
    ));
    let allowed = std::collections::HashSet::from([f.task]);

    // Caller A starts the fetch and is cancelled while the netdisk "thinks".
    let a = tokio::spawn({
        let r = Arc::clone(&f.resolver);
        let key = f.key.clone();
        let allowed = allowed.clone();
        async move { r.resolve(req(&key, "Lavf/61.7.100", Some(&allowed))).await }
    });
    wait_for(|| f.driver.download_calls().len() == 1).await;
    a.abort();
    assert!(a.await.is_err(), "caller A was dropped mid-flight");

    // Caller B joins the in-flight cell and receives the background result.
    let b = f
        .resolver
        .resolve(req(&f.key, "Lavf/61.7.100", Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(b.location, "https://cdn.example/a.mkv?t=1");
    assert_eq!(
        f.driver.download_calls().len(),
        1,
        "exactly one upstream call"
    );
    assert_eq!(
        f.resolver.cache_len().await,
        1,
        "the link was cached by the background task"
    );
    assert_eq!(f.resolver.inflight_len(), 0, "the cell was cleaned up");

    // A third caller is served from the cache.
    let c = f
        .resolver
        .resolve(req(&f.key, "Lavf/61.7.100", Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(c, b);
    assert_eq!(f.driver.download_calls().len(), 1);
}

#[tokio::test]
async fn playback_timeout_releases_shared_fetch_and_never_caches_a_late_link() {
    let account = AccountId::generate();
    let f = fixture_with_resolver_config(
        vec![MockDirectory::active(account)],
        MemoryStore::arc(creds("T", "R", 3600)),
        ResolverConfig {
            hard_timeout: Duration::from_millis(80),
            ..Default::default()
        },
    );
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    f.driver.queue_download(Download::Gate(
        release.clone(),
        Box::new(Download::Ok {
            url: "https://cdn.example/late",
            expires_in_secs: Some(7200),
        }),
    ));
    let allowed = std::collections::HashSet::from([f.task]);
    let resolve = || f.resolver.resolve(req(&f.key, "client", Some(&allowed)));
    let (a, b) = tokio::join!(resolve(), resolve());
    assert!(a.is_err() && b.is_err());
    wait_for(|| f.resolver.inflight_len() == 0).await;
    assert_eq!(f.driver.download_calls().len(), 1);
    release.add_permits(1);
    assert_eq!(f.resolver.cache_len().await, 0);
    f.driver
        .default_download("https://cdn.example/new", Some(7200));
    f.clock.advance(Duration::from_secs(1));
    assert_eq!(resolve().await.unwrap().location, "https://cdn.example/new");
}

#[tokio::test]
async fn playback_timeout_does_not_cancel_token_rotation_or_persistence() {
    let acct = AccountId::generate();
    let store = MemoryStore::arc(creds("OLD", "R1", -10));
    let f = fixture_with_resolver_config(
        vec![MockDirectory::active(acct)],
        Arc::clone(&store),
        ResolverConfig {
            hard_timeout: Duration::from_millis(20),
            ..ResolverConfig::default()
        },
    );
    f.driver.queue_refresh(Ok(tokens("NEW", "R2")));
    *f.driver.refresh_delay.lock().unwrap() = Duration::from_millis(100);
    f.driver
        .default_download("https://cdn.example/rotated.mkv", Some(7200));
    let allowed = std::collections::HashSet::from([f.task]);

    let err = f
        .resolver
        .resolve(req(&f.key, "Lavf/61.7.100", Some(&allowed)))
        .await
        .unwrap_err();
    assert!(matches!(err, ResolveError::Upstream(_)));
    wait_for(|| f.resolver.inflight_len() == 0).await;

    wait_for(|| store.current().credentials().access_token().expose() == "NEW").await;
    assert_eq!(driver_refresh_calls(&f.driver), 1);
    assert!(f.driver.download_calls().is_empty());
    assert_eq!(f.resolver.cache_len().await, 0);
    assert_eq!(f.resolver.drain_fetches(Duration::from_secs(1)).await, 0);
}

fn driver_refresh_calls(driver: &MockDriver) -> usize {
    driver.refresh_calls.lock().unwrap().len()
}

async fn wait_for(mut cond: impl FnMut() -> bool) {
    for _ in 0..500 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("condition never met");
}

#[tokio::test]
async fn critical_section_double_check_hits_the_cache_filled_meanwhile() {
    let acct = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(acct)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    f.driver
        .default_download("https://cdn.example/b.mkv", Some(7200));
    let allowed = std::collections::HashSet::from([f.task]);

    // The hook blocks the *first* caller after its initial cache miss (B) and
    // lets later ones through (A), so B resumes only after A filled the cache
    // and removed its cell — the exact interleaving §4.4 demands the second
    // `moka.get` for.
    let release = Arc::new(tokio::sync::Notify::new());
    let hits = Arc::new(AtomicU32::new(0));
    let (release2, hits2) = (Arc::clone(&release), Arc::clone(&hits));
    f.resolver.set_after_initial_miss(Arc::new(move || {
        let n = hits2.fetch_add(1, SeqCst);
        let release = Arc::clone(&release2);
        Box::pin(async move {
            if n == 0 {
                release.notified().await;
            }
        })
    }));

    let b = tokio::spawn({
        let r = Arc::clone(&f.resolver);
        let key = f.key.clone();
        let allowed = allowed.clone();
        async move { r.resolve(req(&key, "UA-B", Some(&allowed))).await }
    });
    // Wait until B is parked inside the hook.
    wait_for(|| hits.load(SeqCst) >= 1).await;
    let a = f
        .resolver
        .resolve(req(&f.key, "UA-B", Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(a.location, "https://cdn.example/b.mkv");
    assert_eq!(f.driver.download_calls().len(), 1);
    assert_eq!(f.resolver.inflight_len(), 0, "A's cell is gone");
    release.notify_one();
    let b = b.await.unwrap().unwrap();
    assert_eq!(b, a);
    assert_eq!(
        f.driver.download_calls().len(),
        1,
        "B's second cache read inside the critical section found A's entry"
    );
    assert_eq!(hits.load(SeqCst), 2);
}

#[tokio::test]
async fn drain_refuses_fetch_from_a_request_released_after_admission_closes() {
    let account = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(account)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    let started = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (hook_started, hook_gate) = (started.clone(), gate.clone());
    f.resolver.set_after_initial_miss(Arc::new(move || {
        let started = hook_started.clone();
        let gate = hook_gate.clone();
        Box::pin(async move {
            started.notify_one();
            gate.acquire().await.unwrap().forget();
        })
    }));
    let resolver = f.resolver.clone();
    let key = f.key.clone();
    let task = f.task;
    let request = tokio::spawn(async move {
        resolver
            .resolve(req(
                &key,
                "late",
                Some(&std::collections::HashSet::from([task])),
            ))
            .await
    });
    started.notified().await;
    assert_eq!(f.resolver.drain_fetches(Duration::ZERO).await, 0);
    gate.add_permits(1);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), request)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(f.driver.download_calls().is_empty());
    assert_eq!(f.resolver.inflight_len(), 0);
}

#[tokio::test]
async fn cross_account_play_key_collision_fails_closed_without_guessing() {
    let a1 = AccountId::generate();
    let a2 = AccountId::generate();
    let driver = MockDriver::shared();
    let dir = MockDirectory::arc(vec![MockDirectory::active(a1), MockDirectory::active(a2)]);
    let lookup = MockLookup::arc();
    let key = PlayKey::new("sharedkey0000001").unwrap();
    let (t1, t2) = (TaskId::generate(), TaskId::generate());
    lookup.add(key.as_str(), a1, t1);
    lookup.add(key.as_str(), a2, t2);
    let resolver = DirectLinkResolver::new(
        lookup,
        Arc::clone(&dir) as Arc<dyn vane_server::AccountDirectory>,
        fast_orchestrator(
            MemoryStore::arc(creds("T", "R", 3600)),
            Arc::clone(&driver),
            dir,
            Arc::new(QuotaGovernor::new(ManualClock::shared())),
        ),
        {
            let mut reg = DriverRegistry::empty();
            reg.register(Arc::clone(&driver) as Arc<dyn StorageDriver>);
            reg
        },
        ResolverConfig::default(),
    )
    .unwrap();

    // Shared :19798 mode sees both owners → refuse, never order by last_seen.
    let err = resolver.resolve(req(&key, "UA", None)).await.unwrap_err();
    assert!(
        matches!(&err, ResolveError::Ambiguous { accounts } if accounts.len() == 2),
        "{err:?}"
    );
    assert!(
        driver.download_calls().is_empty(),
        "no link is ever fetched for an ambiguous key"
    );

    // Neither entrance may guess when identity data is inconsistent.
    assert!(matches!(
        resolver
            .resolve(req(
                &key,
                "UA",
                Some(&std::collections::HashSet::from([t1]))
            ))
            .await,
        Err(ResolveError::Ambiguous { .. })
    ));

    // Unknown key → 404 without touching the netdisk.
    let unknown = PlayKey::new("unknown00000001").unwrap();
    assert_eq!(
        resolver
            .resolve(req(&unknown, "UA", None))
            .await
            .unwrap_err(),
        ResolveError::NotFound
    );
    assert!(driver.download_calls().is_empty());
}

#[tokio::test]
async fn playback_429_opens_the_breakers_persists_cooldowns_and_fails_fast_until_half_open() {
    let acct = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(acct)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    f.driver
        .queue_download(Download::Err(DriverErrorKind::RateLimited));
    let allowed = std::collections::HashSet::from([f.task]);
    let err = f
        .resolver
        .resolve(req(&f.key, "UA", Some(&allowed)))
        .await
        .unwrap_err();
    assert_eq!(err, ResolveError::RateLimited, "the proxy maps this to 503");
    // Both cooldown columns are written from the breakers' own deadlines:
    // the account's `sync_cooldown_secs` (30 min, the §5.2 linkage) and
    // `playback_cooldown_secs` (60 s).
    let sync_in = f.dir.sync_cooldown.lock().unwrap().unwrap() - now();
    assert!(
        sync_in > time::Duration::minutes(29) && sync_in <= time::Duration::minutes(30),
        "{sync_in:?}"
    );
    let playback_in = f.dir.playback_cooldown.lock().unwrap().unwrap() - now();
    assert!(
        playback_in > time::Duration::seconds(55) && playback_in <= time::Duration::seconds(60),
        "{playback_in:?}"
    );
    assert_eq!(
        f.governor.breaker_state(acct, Domain::Playback),
        BreakerState::Open
    );
    assert_eq!(
        f.governor.breaker_state(acct, Domain::Sync),
        BreakerState::Open
    );
    assert_eq!(
        f.governor.factor(acct, Domain::Playback),
        0.5,
        "AIMD halved the playback rate"
    );
    assert_eq!(f.resolver.cache_len().await, 0, "errors are never cached");
    assert_eq!(
        f.resolver.inflight_len(),
        0,
        "cell cleaned up after an error"
    );

    // While the breaker is open a retry fails fast: 503 without touching the
    // driver, and without moving the clock.
    f.driver
        .default_download("https://cdn.example/ok.mkv", Some(7200));
    let before = f.clock.reading();
    let err = f
        .resolver
        .resolve(req(&f.key, "UA", Some(&allowed)))
        .await
        .unwrap_err();
    assert_eq!(err, ResolveError::RateLimited, "open breaker → fast 503");
    assert_eq!(
        f.driver.download_calls().len(),
        1,
        "no upstream call while open"
    );
    assert_eq!(f.clock.reading(), before, "no queueing on an open breaker");

    // Past the playback cooldown the retry is the half-open probe: it goes
    // through, succeeds, and closes the breaker (at the halved rate).
    f.clock.advance(Duration::from_secs(61));
    assert!(
        f.resolver
            .resolve(req(&f.key, "UA", Some(&allowed)))
            .await
            .is_ok()
    );
    assert_eq!(f.driver.download_calls().len(), 2);
    assert_eq!(
        f.governor.breaker_state(acct, Domain::Playback),
        BreakerState::Closed
    );
    assert_eq!(
        f.governor.factor(acct, Domain::Playback),
        0.5,
        "closed at the halved rate"
    );
    // The sync breaker is still open: playback recovery never closes it.
    assert_eq!(
        f.governor.breaker_state(acct, Domain::Sync),
        BreakerState::Open
    );
}

#[tokio::test]
async fn refresh_throttling_pauses_sync_for_the_account_policy_without_a_quota_incident() {
    let account = AccountId::generate();
    let mut info = MockDirectory::active(account);
    info = info.with_policy(
        vane_cloud::quota::PolicyRevision::new(2).unwrap(),
        vane_cloud::account::RateLimits::from_params(vane_cloud::account::QuotaParams {
            sync_cooldown_secs: 317,
            ..vane_cloud::account::QuotaParams::DEFAULT
        })
        .unwrap(),
    );
    let f = fixture(vec![info], MemoryStore::arc(creds("T", "R", 3600)));
    f.driver
        .queue_download(Download::Err(DriverErrorKind::RefreshThrottled));
    let allowed = std::collections::HashSet::from([f.task]);
    assert_eq!(
        f.resolver
            .resolve(req(&f.key, "UA", Some(&allowed)))
            .await
            .unwrap_err(),
        ResolveError::RateLimited
    );
    let sync_remaining = f.dir.sync_cooldown.lock().unwrap().unwrap() - now();
    assert!(
        sync_remaining > time::Duration::seconds(315)
            && sync_remaining <= time::Duration::seconds(317),
        "{sync_remaining:?}"
    );
    let monotonic = f.governor.retry_after(account, Domain::Sync).unwrap();
    assert!(monotonic <= Duration::from_secs(317));
    assert!(monotonic > Duration::from_millis(316_950));
    let refresh_remaining = f.dir.refresh_cooldown.lock().unwrap().unwrap() - now();
    assert!(refresh_remaining > time::Duration::minutes(9));
    assert_eq!(f.governor.factor(account, Domain::Sync), 1.0);
    assert_eq!(
        f.governor.breaker_state(account, Domain::Playback),
        BreakerState::Closed
    );
    assert!(f.dir.playback_cooldown.lock().unwrap().is_none());
    assert_eq!(f.driver.refresh_calls(), 0);

    // A later expired pair observes the same stored refresh refusal. Neither
    // the known incident's fixed sync deadline nor its AIMD factor is renewed.
    let deadline = f.dir.sync_cooldown.lock().unwrap().unwrap();
    f.store.external_refresh(creds("EXPIRED", "R", -1));
    f.clock.advance(Duration::from_secs(5));
    {
        let mut accounts = f.dir.accounts.lock().unwrap();
        accounts[0] = accounts[0].clone().with_policy(
            vane_cloud::quota::PolicyRevision::new(3).unwrap(),
            vane_cloud::account::RateLimits::from_params(vane_cloud::account::QuotaParams {
                sync_cooldown_secs: 1800,
                ..vane_cloud::account::QuotaParams::DEFAULT
            })
            .unwrap(),
        );
    }
    for _ in 0..2 {
        assert_eq!(
            f.resolver
                .resolve(req(&f.key, "UA", Some(&allowed)))
                .await
                .unwrap_err(),
            ResolveError::RateLimited
        );
        assert_eq!(*f.dir.sync_cooldown.lock().unwrap(), Some(deadline));
        assert_eq!(f.governor.factor(account, Domain::Sync), 1.0);
        let remaining = f.governor.retry_after(account, Domain::Sync).unwrap();
        assert!(remaining <= Duration::from_secs(312));
        assert!(remaining > Duration::from_millis(311_950));
    }
    assert_eq!(f.driver.refresh_calls(), 0);
    assert_eq!(f.driver.download_calls().len(), 1);
}

#[tokio::test]
async fn new_refresh_refusal_uses_the_accepted_policy_instead_of_the_calls_old_snapshot() {
    let account = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(account)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    f.governor.configure_versioned(
        account,
        vane_cloud::quota::PolicyRevision::new(2).unwrap(),
        vane_cloud::account::RateLimits::from_params(vane_cloud::account::QuotaParams {
            sync_cooldown_secs: 431,
            ..vane_cloud::account::QuotaParams::DEFAULT
        })
        .unwrap(),
    );
    f.driver
        .queue_download(Download::Err(DriverErrorKind::RefreshThrottled));
    let allowed = std::collections::HashSet::from([f.task]);
    assert_eq!(
        f.resolver
            .resolve(req(&f.key, "UA", Some(&allowed)))
            .await
            .unwrap_err(),
        ResolveError::RateLimited
    );
    let remaining = f.dir.sync_cooldown.lock().unwrap().unwrap() - now();
    assert!(
        remaining > time::Duration::seconds(430) && remaining <= time::Duration::seconds(431),
        "{remaining:?}"
    );
    assert_eq!(f.governor.factor(account, Domain::Sync), 1.0);
    assert_eq!(f.driver.download_calls().len(), 1);
    assert_eq!(f.driver.refresh_calls(), 0);
}

#[tokio::test]
async fn background_probes_yield_to_an_open_sync_breaker_but_playback_flows() {
    let acct = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(acct)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    f.driver
        .default_download("https://cdn.example/ok.mkv", Some(7200));
    // A sync 429 (a scan) opens only the Sync breaker.
    f.governor.on_rate_limited(acct, Domain::Sync);
    // A :19798 background probe (P2) is refused fast, upstream untouched…
    let mut probe = req(&f.key, "Lavf/61.7.100", None);
    probe.class = QuotaClass::Background;
    assert_eq!(
        f.resolver.resolve(probe).await.unwrap_err(),
        ResolveError::RateLimited,
        "P2 cannot fetch while the SyncBreaker is open"
    );
    assert!(f.driver.download_calls().is_empty());
    // …while an :8097 playback (P0) resolves normally — physical isolation.
    let allowed = std::collections::HashSet::from([f.task]);
    assert!(
        f.resolver
            .resolve(req(&f.key, "UA", Some(&allowed)))
            .await
            .is_ok()
    );
    assert_eq!(f.driver.download_calls().len(), 1);
    assert_eq!(
        f.governor.breaker_state(acct, Domain::Playback),
        BreakerState::Closed
    );
    assert_eq!(
        f.governor.breaker_state(acct, Domain::Sync),
        BreakerState::Open
    );
}

#[tokio::test]
async fn dynamic_ttl_caps_at_fifty_minutes_and_falls_back_to_fifteen() {
    let cfg = ResolverConfig::default();
    let now = now();
    let link = |expires: Option<i64>| ResolvedLink {
        location: "https://cdn/x".into(),
        expires_at: expires.map(|s| now + time::Duration::seconds(s)),
    };
    assert_eq!(
        ttl(&link(Some(7200))),
        Some(Duration::from_secs(50 * 60)),
        "two hours left → capped at 50m"
    );
    let ten = ttl(&link(Some(600))).unwrap();
    assert!(
        ten.abs_diff(Duration::from_secs(5 * 60)) < Duration::from_millis(20),
        "10m left → 10m − 5m safety: {ten:?}"
    );
    assert_eq!(ttl(&link(Some(300))), None, "exactly 5m left → not cached");
    assert_eq!(ttl(&link(Some(240))), None, "under 5m left → not cached");
    assert_eq!(
        ttl(&link(None)),
        Some(Duration::from_secs(15 * 60)),
        "no expiry → 15m fallback"
    );
    let _ = cfg;

    // Reads never extend an entry: the expiry policy hands back the remaining
    // duration untouched, and `expire_after_update` keeps the insert-time TTL.
    let key = vane_server::resolver::CacheKey {
        account: AccountId::generate(),
        play_key: PlayKey::new("k").unwrap(),
        ua_hash: [0; 16],
        ip_scope: String::new(),
    };
    let value = vane_server::resolver::CachedLink {
        link: link(None),
        ttl: Duration::from_secs(15 * 60),
    };
    let expiry = vane_server::resolver::LinkExpiry;
    use moka::Expiry;
    let t = std::time::Instant::now();
    assert_eq!(
        expiry.expire_after_create(&key, &value, t),
        Some(Duration::from_secs(15 * 60))
    );
    assert_eq!(
        expiry.expire_after_update(&key, &value, t, Some(Duration::from_secs(60))),
        Some(Duration::from_secs(15 * 60))
    );
    assert_eq!(
        expiry.expire_after_read(&key, &value, t, Some(Duration::from_secs(60)), t),
        Some(Duration::from_secs(60)),
        "no renewal on read"
    );

    // End to end: a link with under five minutes left is served but not cached;
    // one without expiry is cached for the fallback window.
    let acct = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(acct)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    f.driver.queue_download(Download::Ok {
        url: "https://cdn.example/short.mkv",
        expires_in_secs: Some(240),
    });
    let allowed = std::collections::HashSet::from([f.task]);
    let r = f
        .resolver
        .resolve(req(&f.key, "UA", Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(r.location, "https://cdn.example/short.mkv");
    assert_eq!(f.resolver.cache_len().await, 0);
    f.driver.queue_download(Download::Ok {
        url: "https://cdn.example/noexp.mkv",
        expires_in_secs: None,
    });
    f.resolver
        .resolve(req(&f.key, "UA", Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(f.resolver.cache_len().await, 1);
}

fn ttl(link: &ResolvedLink) -> Option<Duration> {
    vane_server::resolver::ttl_for(link, now(), &ResolverConfig::default())
}

#[tokio::test]
async fn user_agent_is_forwarded_byte_for_byte_and_isolates_cache_entries() {
    let acct = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(acct)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    f.driver
        .default_download("https://cdn.example/ua.mkv", Some(7200));
    let allowed = std::collections::HashSet::from([f.task]);
    let ua = "Lavf/61.7.100 (compatible; ffmpeg 61.7.100) 中文";
    f.resolver
        .resolve(req(&f.key, ua, Some(&allowed)))
        .await
        .unwrap();
    f.resolver
        .resolve(req(&f.key, ua, Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(f.driver.download_calls().len(), 1, "same UA → cache hit");
    assert_eq!(
        f.driver.download_calls()[0],
        format!("{}|{}", f.key.as_str(), ua),
        "UA byte-for-byte"
    );
    f.resolver
        .resolve(req(&f.key, "Mozilla/5.0", Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(
        f.driver.download_calls().len(),
        2,
        "different UA → UA-bound links are never shared"
    );
    assert_eq!(f.resolver.cache_len().await, 2);
}

#[tokio::test]
async fn inactive_accounts_are_not_found() {
    let acct = AccountId::generate();
    let mut info = MockDirectory::active(acct);
    info = info.with_status(AccountStatus::ReauthRequired);
    let f = fixture(vec![info], MemoryStore::arc(creds("T", "R", 3600)));
    f.driver
        .default_download("https://cdn.example/x.mkv", Some(7200));
    let allowed = std::collections::HashSet::from([f.task]);
    assert_eq!(
        f.resolver
            .resolve(req(&f.key, "UA", Some(&allowed)))
            .await
            .unwrap_err(),
        ResolveError::NotFound
    );
    assert!(f.driver.download_calls().is_empty());
}

#[tokio::test]
async fn fetch_side_auth_expired_refreshes_once_and_replays() {
    let acct = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(acct)],
        MemoryStore::arc(creds("OLD", "R1", 3600)),
    );
    f.driver
        .queue_download(Download::Err(DriverErrorKind::AuthExpired));
    f.driver.queue_download(Download::Ok {
        url: "https://cdn.example/after-refresh.mkv",
        expires_in_secs: Some(7200),
    });
    f.driver.queue_refresh(Ok(tokens("NEW", "R2")));
    let allowed = std::collections::HashSet::from([f.task]);
    let r = f
        .resolver
        .resolve(req(&f.key, "UA", Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(r.location, "https://cdn.example/after-refresh.mkv");
    assert_eq!(f.driver.refresh_calls(), 1);
    assert_eq!(
        f.driver.download_calls().len(),
        2,
        "one replay with the refreshed pair"
    );
    assert_eq!(f.store.current().token_version(), 2);
    assert!(!f.dir.status_recorded(AccountStatus::ReauthRequired));
}

#[tokio::test]
async fn immediate_cache_hit_skips_redundant_lookup_while_waited_paths_revalidate() {
    let acct = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(acct)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    f.driver
        .default_download("https://cdn.example/hot.mkv", Some(7200));
    let allowed = std::collections::HashSet::from([f.task]);

    // 1. Cold miss + singleflight wait queries lookup twice (initial + post-wait revalidation).
    let link = f
        .resolver
        .resolve(req(&f.key, "UA", Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(link.location, "https://cdn.example/hot.mkv");
    assert_eq!(f.lookup.calls.load(SeqCst), 2);

    // 2. Immediate in-memory cache hit queries lookup only once (no redundant round-trip).
    let hit = f
        .resolver
        .resolve(req(&f.key, "UA", Some(&allowed)))
        .await
        .unwrap();
    assert_eq!(hit.location, "https://cdn.example/hot.mkv");
    assert_eq!(f.lookup.calls.load(SeqCst), 3);

    // 3. Revocation before a cache hit still fails closed on the initial lookup.
    f.lookup.hits.lock().unwrap().clear();
    assert_eq!(
        f.resolver
            .resolve(req(&f.key, "UA", Some(&allowed)))
            .await
            .unwrap_err(),
        ResolveError::NotFound
    );
    assert_eq!(f.lookup.calls.load(SeqCst), 4);

    // 4. Revocation while waiting between initial miss and critical-section cache hit
    //    must still trigger post-wait revalidation and fail closed.
    f.lookup.add(f.key.as_str(), acct, f.task);
    let lookup_for_hook = Arc::clone(&f.lookup);
    let resolver_for_hook = Arc::clone(&f.resolver);
    let key_for_hook = f.key.clone();
    let allowed_for_hook = allowed.clone();
    let first = Arc::new(AtomicU32::new(0));
    f.resolver.set_after_initial_miss(Arc::new(move || {
        let lookup = Arc::clone(&lookup_for_hook);
        let resolver = Arc::clone(&resolver_for_hook);
        let key = key_for_hook.clone();
        let allowed = allowed_for_hook.clone();
        let first = Arc::clone(&first);
        Box::pin(async move {
            if first.fetch_add(1, SeqCst) == 0 {
                // Another request fills the cache for UA2 while this caller is paused,
                // then authorization is revoked before this caller finishes.
                let _ = resolver
                    .resolve(req(&key, "UA2", Some(&allowed)))
                    .await
                    .unwrap();
                lookup.hits.lock().unwrap().clear();
            }
        })
    }));
    assert_eq!(
        f.resolver
            .resolve(req(&f.key, "UA2", Some(&allowed)))
            .await
            .unwrap_err(),
        ResolveError::NotFound
    );
}

#[tokio::test]
async fn account_disabled_while_fetching_never_receives_the_link() {
    let acct = AccountId::generate();
    let f = fixture(
        vec![MockDirectory::active(acct)],
        MemoryStore::arc(creds("T", "R", 3600)),
    );
    f.driver.queue_download(Download::Delay(
        Duration::from_millis(300),
        Box::new(Download::Ok {
            url: "https://cdn.example/disabled.mkv",
            expires_in_secs: Some(7200),
        }),
    ));
    let disable = async {
        wait_for(|| !f.driver.download_calls().is_empty()).await;
        let mut accounts = f.dir.accounts.lock().unwrap();
        accounts[0] = accounts[0].clone().with_status(AccountStatus::Disabled);
    };
    let (result, ()) = tokio::join!(f.resolver.resolve(req(&f.key, "UA", None)), disable);
    assert_eq!(result.unwrap_err(), ResolveError::NotFound);
    assert_eq!(
        f.resolver
            .resolve(req(&f.key, "UA", None))
            .await
            .unwrap_err(),
        ResolveError::NotFound
    );
    assert_eq!(f.driver.download_calls().len(), 1);
}
