//! Independent persistence clocks; ordinary statistics cannot delay protection retries.

use std::{future::Future, time::Duration};

use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior, interval_at},
};

const PROTECTION_INTERVAL: Duration = Duration::from_secs(2);
const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(30);

pub(crate) async fn run<P, PF, S, SF>(
    mut stopped: watch::Receiver<bool>,
    mut protections: P,
    mut snapshots: S,
) where
    P: FnMut() -> PF,
    PF: Future<Output = ()>,
    S: FnMut() -> SF,
    SF: Future<Output = ()>,
{
    let mut protection_stop = stopped.clone();
    tokio::join!(
        periodic(
            &mut protection_stop,
            PROTECTION_INTERVAL,
            Duration::ZERO,
            &mut protections,
        ),
        periodic(
            &mut stopped,
            SNAPSHOT_INTERVAL,
            SNAPSHOT_INTERVAL,
            &mut snapshots,
        ),
    );
    // Keep the final pass within App's existing shared shutdown deadline.
    protections().await;
    snapshots().await;
}

async fn periodic<F, Fut>(
    stopped: &mut watch::Receiver<bool>,
    interval: Duration,
    first_after: Duration,
    persist: &mut F,
) where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    let mut tick = interval_at(Instant::now() + first_after, interval);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = stopped.changed() => break,
            _ = tick.tick() => persist().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use serde_json::Value;
    use tokio::sync::Notify;
    use vane_cloud::{
        account::RateLimits,
        quota::{
            Channel, CooldownError, CooldownSink, CooldownWrite, Domain, ManualClock,
            QuotaGovernor, SnapshotError, SnapshotSink,
        },
    };
    use vane_core::{enums::QuotaClass, ids::AccountId};

    use super::*;

    #[derive(Default)]
    struct Sink {
        snapshots: Mutex<Vec<Value>>,
        cooldowns: AtomicUsize,
        attempts: AtomicUsize,
        fail: AtomicBool,
    }

    #[async_trait::async_trait]
    impl SnapshotSink for Sink {
        async fn persist(&self, _: AccountId, snapshot: Value) -> Result<(), SnapshotError> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            if self.fail.load(Ordering::SeqCst) {
                return Err(SnapshotError);
            }
            self.snapshots.lock().unwrap().push(snapshot);
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl CooldownSink for Sink {
        async fn persist_cooldown(&self, _: &CooldownWrite) -> Result<(), CooldownError> {
            self.cooldowns.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn fixture() -> (Arc<ManualClock>, Arc<QuotaGovernor>, AccountId, Arc<Sink>) {
        let clock = ManualClock::shared();
        let governor = Arc::new(QuotaGovernor::new(clock.clone()));
        let account = AccountId::generate();
        governor.configure(account, RateLimits::default());
        (clock, governor, account, Arc::new(Sink::default()))
    }

    fn spawn(
        governor: Arc<QuotaGovernor>,
        sink: Arc<Sink>,
    ) -> (watch::Sender<bool>, tokio::task::JoinHandle<()>) {
        let (stop, stopped) = watch::channel(false);
        let handle = tokio::spawn(async move {
            run(
                stopped,
                || async {
                    governor.flush_cooldowns(sink.as_ref()).await;
                },
                || async {
                    governor.flush(sink.as_ref()).await;
                },
            )
            .await;
        });
        (stop, handle)
    }

    async fn advance(clock: &ManualClock, seconds: u64) {
        clock.advance(Duration::from_secs(seconds));
        tokio::time::advance(Duration::from_secs(seconds)).await;
        tokio::task::yield_now().await;
    }

    #[tokio::test(start_paused = true)]
    async fn ordinary_changes_coalesce_into_the_latest_thirty_second_snapshot() {
        let (clock, governor, account, sink) = fixture();
        governor
            .try_acquire(account, Channel::Downurl, QuotaClass::Playback)
            .unwrap();
        let (stop, handle) = spawn(governor.clone(), sink.clone());
        tokio::task::yield_now().await;
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 0);
        advance(&clock, 5).await;
        governor
            .try_acquire(account, Channel::Downurl, QuotaClass::Playback)
            .unwrap();
        advance(&clock, 24).await;
        governor
            .try_acquire(account, Channel::Downurl, QuotaClass::Playback)
            .unwrap();
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 0);
        advance(&clock, 1).await;
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(sink.snapshots.lock().unwrap()[0]["windows"]["minute"], 3);
        stop.send(true).unwrap();
        handle.await.unwrap();
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn protection_retries_and_shutdown_do_not_wait_for_the_snapshot_period() {
        let (clock, governor, account, sink) = fixture();
        let (stop, handle) = spawn(governor.clone(), sink.clone());
        tokio::task::yield_now().await;
        advance(&clock, 1).await;
        governor.on_rate_limited(account, Domain::Sync);
        advance(&clock, 1).await;
        assert_eq!(sink.cooldowns.load(Ordering::SeqCst), 1);
        assert!(governor.pending_cooldowns(account).is_empty());
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 0);
        advance(&clock, 1).await;
        governor.on_rate_limited(account, Domain::Playback);
        stop.send(true).unwrap();
        handle.await.unwrap();
        assert!(governor.pending_cooldowns(account).is_empty());
        assert_eq!(sink.cooldowns.load(Ordering::SeqCst), 3);
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(
            sink.snapshots.lock().unwrap()[0]["breakers"]["playback"]["state"],
            "open"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn failed_snapshot_retries_the_latest_state_on_the_next_batch() {
        let (clock, governor, account, sink) = fixture();
        sink.fail.store(true, Ordering::SeqCst);
        let (stop, handle) = spawn(governor.clone(), sink.clone());
        tokio::task::yield_now().await;
        advance(&clock, 30).await;
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 1);
        assert!(governor.dirty(account));
        sink.fail.store(false, Ordering::SeqCst);
        governor
            .try_acquire(account, Channel::Downurl, QuotaClass::Playback)
            .unwrap();
        advance(&clock, 29).await;
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 1);
        advance(&clock, 1).await;
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 2);
        assert_eq!(sink.snapshots.lock().unwrap()[0]["windows"]["minute"], 1);
        stop.send(true).unwrap();
        handle.await.unwrap();
        assert_eq!(sink.attempts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn slow_snapshot_does_not_block_protection_retries() {
        let protections = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let first = AtomicBool::new(true);
        let (stop, stopped) = watch::channel(false);
        let count = protections.clone();
        let started = entered.clone();
        let unblocked = release.clone();
        let handle = tokio::spawn(async move {
            run(
                stopped,
                || async {
                    count.fetch_add(1, Ordering::SeqCst);
                },
                || async {
                    if first.swap(false, Ordering::SeqCst) {
                        started.notify_one();
                        unblocked.notified().await;
                    }
                },
            )
            .await;
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(30)).await;
        entered.notified().await;
        let before = protections.load(Ordering::SeqCst);
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::task::yield_now().await;
        assert!(protections.load(Ordering::SeqCst) > before);
        stop.send(true).unwrap();
        release.notify_one();
        handle.await.unwrap();
    }
}
