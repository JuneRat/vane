//! Per-account GCRA rate limiters (architecture.md §5.3, Phase 1: one bucket
//! per channel). `vane-sync` owns the `list_qps` bucket; `vane-server` reuses
//! the same type for its `downurl_qps` bucket so both channels share one
//! implementation and one clock.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use governor::{DefaultDirectRateLimiter, Quota, RateLimiter};
use vane_core::ids::AccountId;

/// One GCRA bucket (`quanta` clock, no middleware) — `RateLimiter::direct`.
type Limiter = DefaultDirectRateLimiter;

/// Channel a bucket belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Directory listings (scans and remote rechecks).
    List,
    /// Download-link requests (playback / metadata fetch).
    Downurl,
}

type BucketKey = (AccountId, Channel);
type Bucket = (f32, Arc<Limiter>);

/// Limiter set keyed by `(account, channel)`. Buckets are rebuilt when the
/// configured QPS changes.
pub struct RateLimiters {
    buckets: Mutex<HashMap<BucketKey, Bucket>>,
}

impl Default for RateLimiters {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimiters {
    /// Empty set.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn bucket(&self, account: AccountId, channel: Channel, qps: f32) -> Arc<Limiter> {
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let key = (account, channel);
        if let Some((configured, limiter)) = buckets.get(&key)
            && (*configured - qps).abs() < f32::EPSILON
        {
            return limiter.clone();
        }
        let limiter = Arc::new(build_limiter(qps));
        buckets.insert(key, (qps, limiter.clone()));
        limiter
    }

    /// Block until one request on `channel` is allowed for `account`.
    pub async fn wait(&self, account: AccountId, channel: Channel, qps: f32) {
        self.bucket(account, channel, qps).until_ready().await;
    }

    /// Like [`RateLimiters::wait`] but bounded by `timeout`; `false` on timeout.
    pub async fn wait_within(
        &self,
        account: AccountId,
        channel: Channel,
        qps: f32,
        timeout: Duration,
    ) -> bool {
        let limiter = self.bucket(account, channel, qps);
        matches!(
            tokio::time::timeout(timeout, limiter.until_ready()).await,
            Ok(())
        )
    }
}

/// `qps` is validated upstream (`RateLimits`), so the period is always positive;
/// a degenerate value falls back to one request per second.
fn build_limiter(qps: f32) -> Limiter {
    let period = Duration::from_secs_f32(1.0 / qps.max(f32::MIN_POSITIVE));
    let quota =
        Quota::with_period(period).unwrap_or_else(|| Quota::per_second(std::num::NonZeroU32::MIN));
    RateLimiter::direct(quota)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bucket_replenishes_at_the_configured_rate() {
        let rl = RateLimiters::new();
        let acct = AccountId::generate();
        // 1 qps: the second call waits ~1 s of real time for the next token.
        let start = std::time::Instant::now();
        rl.wait(acct, Channel::List, 1.0).await;
        rl.wait(acct, Channel::List, 1.0).await;
        assert!(
            start.elapsed() >= Duration::from_millis(900),
            "{:?}",
            start.elapsed()
        );
        // Other channels / accounts have independent, full buckets.
        let start = std::time::Instant::now();
        rl.wait(acct, Channel::Downurl, 100.0).await;
        rl.wait(AccountId::generate(), Channel::List, 1.0).await;
        assert!(start.elapsed() < Duration::from_millis(200));
        // Bounded wait times out instead of blocking for the next token.
        assert!(
            !rl.wait_within(acct, Channel::List, 1.0, Duration::from_millis(50))
                .await
        );
        // A changed QPS rebuilds the bucket.
        let start = std::time::Instant::now();
        rl.wait(acct, Channel::List, 1000.0).await;
        rl.wait(acct, Channel::List, 1000.0).await;
        assert!(start.elapsed() < Duration::from_millis(200));
    }
}
