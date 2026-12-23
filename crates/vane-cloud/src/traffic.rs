//! One shared wire-request budget, including auth, retries and CDN metadata.
//! No credentials, account identities or business queues live here.
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};
use vane_core::{enums::QuotaClass, resources::ResourcePolicy};

#[derive(Clone, Copy, Debug)]
pub enum Lane {
    Read,
    Downurl,
    Write,
    Auth,
    Event,
    Content,
}
/// Wire admissions for one scoped future, excluding unrelated concurrent work.
#[derive(Default, Debug)]
pub struct WireStats {
    pub reads: u64,
    pub writes: u64,
    pub wait: Duration,
}
tokio::task_local! { static STATS: std::cell::RefCell<WireStats>; }
pub(crate) fn record_wait(duration: Duration) {
    let _ = STATS.try_with(|s| s.borrow_mut().wait += duration);
}
/// Monotone within a measured task. Serial callers can attribute retries
/// to the enclosing operation without tagging requests or credentials.
pub fn read_count() -> u64 {
    STATS.try_with(|s| s.borrow().reads).unwrap_or_default()
}
pub async fn measure<T>(future: impl Future<Output = T>) -> (T, WireStats) {
    STATS
        .scope(Default::default(), async {
            let result = future.await;
            (result, STATS.with(|s| s.take()))
        })
        .await
}
tokio::task_local! { static PLAYBACK: bool; }
tokio::task_local! { static SEND_CHECK: Arc<dyn SendCheck>; }
/// An optional caller-owned fact check immediately after wire quota waiting.
/// The gate owns no account, credential or business facts itself.
#[async_trait::async_trait]
pub trait SendCheck: Send + Sync {
    async fn check(&self) -> Result<(), AdmissionError>;
}
pub async fn with_send_check<T>(check: Arc<dyn SendCheck>, future: impl Future<Output = T>) -> T {
    SEND_CHECK.scope(check, future).await
}
pub fn current_class() -> QuotaClass {
    if PLAYBACK.try_with(|p| *p).unwrap_or(false) {
        QuotaClass::Playback
    } else {
        QuotaClass::Background
    }
}
pub async fn scope<T>(class: QuotaClass, future: impl Future<Output = T>) -> T {
    PLAYBACK.scope(class == QuotaClass::Playback, future).await
}

pub struct Traffic {
    state: Mutex<State>,
    changed: Notify,
}
/// Current process-local wire admission; carries no account or request data.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct TrafficSnapshot {
    pub background_active: usize,
    pub playback_active: usize,
    pub background_waiting: usize,
    pub playback_waiting: usize,
    pub closed: bool,
}
struct State {
    policy: ResourcePolicy,
    /// Per-lane timestamps (`0..6`) plus background-only cap timestamp (`6`).
    last: [Option<Instant>; 7],
    /// Global `cloud_qps` token debt and its observation timestamp.
    last_global_at: Option<Instant>,
    global_debt: f64,
    active: [usize; 2],
    waiting: [usize; 2],
    closed: bool,
}
pub struct Permit {
    traffic: Arc<Traffic>,
    priority: usize,
}
struct Waiter {
    traffic: Arc<Traffic>,
    priority: usize,
}
#[derive(Debug, thiserror::Error)]
#[error("cloud request admission unavailable")]
pub struct AdmissionError;

impl Traffic {
    pub fn snapshot(&self) -> TrafficSnapshot {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        TrafficSnapshot {
            background_active: state.active[0],
            playback_active: state.active[1],
            background_waiting: state.waiting[0],
            playback_waiting: state.waiting[1],
            closed: state.closed,
        }
    }

    pub fn new(policy: ResourcePolicy) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                policy,
                last: [None; 7],
                last_global_at: None,
                global_debt: 0.0,
                active: [0; 2],
                waiting: [0; 2],
                closed: false,
            }),
            changed: Notify::new(),
        })
    }
    /// Preserve actual sends and in-flight counts across both increases and decreases.
    pub fn configure(&self, policy: ResourcePolicy) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).policy = policy;
        self.changed.notify_waiters();
    }
    pub fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.changed.notify_waiters();
    }
    pub async fn acquire(self: &Arc<Self>, lane: Lane) -> Result<Permit, AdmissionError> {
        let priority = usize::from(PLAYBACK.try_with(|p| *p).unwrap_or(false));
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.closed || s.waiting[priority] >= [128, 32][priority] {
                return Err(AdmissionError);
            }
            s.waiting[priority] += 1;
        }
        let _waiter = Waiter {
            traffic: self.clone(),
            priority,
        };
        let timeout = Duration::from_secs(if priority == 1 { 3 } else { 30 });
        tokio::time::timeout(timeout, async {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                let delay = {
                    let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if s.closed {
                        return Err(AdmissionError);
                    }
                    let p = s.policy.params();
                    let max = [p.cloud_background_in_flight, p.cloud_playback_in_flight][priority];
                    let now = Instant::now();
                    let lane_index = lane as usize;
                    let lane_qps = [
                        p.read_qps,
                        p.downurl_qps,
                        p.write_qps,
                        p.auth_qps,
                        p.event_qps,
                        p.content_qps,
                    ][lane_index];
                    let mut delay = Duration::ZERO;
                    for (index, qps) in [
                        (lane_index, lane_qps),
                        (6, p.cloud_qps * (1.0 - p.playback_reserve)),
                    ] {
                        if index == 6 && priority == 1 {
                            continue;
                        }
                        if let Some(last) = s.last[index] {
                            delay = delay.max(
                                (last + Duration::from_secs_f64(1.0 / qps))
                                    .saturating_duration_since(now),
                            );
                        }
                    }
                    let decayed_debt = match s.last_global_at {
                        Some(last) => {
                            let elapsed = now.saturating_duration_since(last).as_secs_f64();
                            (s.global_debt - elapsed * p.cloud_qps).max(0.0)
                        }
                        None => 0.0,
                    };
                    // Playback (P0) gets 1 dedicated burst credit on the global
                    // `cloud_qps` pacemaker so a just-sent background call does
                    // not stall a cold downurl for a full 1/cloud_qps interval.
                    let allowed_debt = if priority == 1 { 1.0 } else { 0.0 };
                    if decayed_debt > allowed_debt + 1e-9 {
                        delay = delay.max(Duration::from_secs_f64(
                            (decayed_debt - allowed_debt) / p.cloud_qps,
                        ));
                    }
                    if s.active[priority] < max
                        && (priority == 1 || s.waiting[1] == 0)
                        && delay.is_zero()
                    {
                        s.last[lane_index] = Some(now);
                        s.last_global_at = Some(now);
                        s.global_debt = decayed_debt + 1.0;
                        if priority == 0 {
                            s.last[6] = Some(now);
                        }
                        s.active[priority] += 1;
                        return Ok(Permit {
                            traffic: self.clone(),
                            priority,
                        });
                    }
                    delay.max(Duration::from_millis(10))
                };
                tokio::select! { () = tokio::time::sleep(delay) => {}, () = &mut changed => {} }
            }
        })
        .await
        .map_err(|_| AdmissionError)?
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.traffic
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active[self.priority] -= 1;
        self.traffic.changed.notify_waiters();
    }
}
impl Drop for Waiter {
    fn drop(&mut self) {
        self.traffic
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waiting[self.priority] -= 1;
        self.traffic.changed.notify_waiters();
    }
}

/// Transport installation belongs to the composition root. Test clients may omit it.
#[derive(Default)]
pub struct Gate(Mutex<Option<Arc<Traffic>>>);
impl Gate {
    pub fn install(&self, traffic: Arc<Traffic>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(traffic);
    }
    pub async fn acquire(&self, lane: Lane) -> Result<Option<Permit>, AdmissionError> {
        let traffic = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let start = Instant::now();
        let permit = match traffic {
            Some(t) => t.acquire(lane).await.map(Some),
            None => Ok(None),
        };
        record_wait(start.elapsed());
        let permit = permit?;
        if let Ok(check) = SEND_CHECK.try_with(Arc::clone) {
            check.check().await?;
        }
        let _ = STATS.try_with(|s| match lane {
            Lane::Read => s.borrow_mut().reads += 1,
            Lane::Write => s.borrow_mut().writes += 1,
            _ => {}
        });
        Ok(permit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vane_core::resources::ResourceParams;
    #[tokio::test(start_paused = true)]
    async fn every_lane_shares_total_budget_and_reload_keeps_debt() {
        let t = Traffic::new(ResourcePolicy::default());
        drop(t.acquire(Lane::Read).await.unwrap());
        let begin = Instant::now();
        drop(t.acquire(Lane::Auth).await.unwrap());
        assert!(begin.elapsed() >= Duration::from_secs_f64(1.0 / (8.0 * 0.65)));
        t.configure(
            ResourcePolicy::try_from(ResourceParams {
                cloud_qps: 1.0,
                ..Default::default()
            })
            .unwrap(),
        );
        let begin = Instant::now();
        drop(t.acquire(Lane::Write).await.unwrap());
        assert!(begin.elapsed() >= Duration::from_secs_f64(1.0 / 0.65));
    }
    #[tokio::test(start_paused = true)]
    async fn playback_has_independent_concurrency_and_cancel_releases_waiter() {
        let t = Traffic::new(
            ResourcePolicy::try_from(ResourceParams {
                cloud_background_in_flight: 1,
                ..Default::default()
            })
            .unwrap(),
        );
        let busy = t.acquire(Lane::Read).await.unwrap();
        let worker = {
            let t = t.clone();
            tokio::spawn(async move { t.acquire(Lane::Read).await })
        };
        tokio::task::yield_now().await;
        let play = scope(QuotaClass::Playback, t.acquire(Lane::Downurl))
            .await
            .unwrap();
        assert!(!worker.is_finished());
        let usage = t.snapshot();
        assert_eq!(usage.background_active, 1);
        assert_eq!(usage.playback_active, 1);
        assert_eq!(usage.background_waiting, 1);
        assert_eq!(usage.playback_waiting, 0);
        worker.abort();
        let _ = worker.await;
        drop(busy);
        drop(play);
        assert_eq!(t.state.lock().unwrap().waiting, [0, 0]);
        assert_eq!(t.state.lock().unwrap().active, [0, 0]);
        t.close();
        assert!(t.snapshot().closed);
        assert!(t.acquire(Lane::Auth).await.is_err());
    }
    #[tokio::test]
    async fn wire_stats_are_scoped_and_exclude_other_lanes() {
        let gate = Gate::default();
        let (inner, outer) = measure(async {
            assert_eq!(read_count(), 0);
            gate.acquire(Lane::Read).await.unwrap();
            gate.acquire(Lane::Auth).await.unwrap();
            assert_eq!(read_count(), 1);
            measure(gate.acquire(Lane::Write)).await.1
        })
        .await;
        assert_eq!((inner.reads, inner.writes), (0, 1));
        assert_eq!((outer.reads, outer.writes), (1, 0));
    }
    #[tokio::test]
    async fn scoped_send_check_runs_after_wire_waiting_and_refusal_releases_its_permit() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        struct Check {
            allowed: AtomicBool,
            calls: AtomicUsize,
        }
        #[async_trait::async_trait]
        impl SendCheck for Check {
            async fn check(&self) -> Result<(), AdmissionError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if self.allowed.load(Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err(AdmissionError)
                }
            }
        }
        let t = Traffic::new(
            ResourcePolicy::try_from(ResourceParams {
                cloud_background_in_flight: 1,
                ..Default::default()
            })
            .unwrap(),
        );
        let busy = t.acquire(Lane::Read).await.unwrap();
        let gate = Arc::new(Gate::default());
        gate.install(t.clone());
        let check = Arc::new(Check {
            allowed: AtomicBool::new(true),
            calls: AtomicUsize::new(0),
        });
        let task = {
            let gate = gate.clone();
            let check = check.clone();
            tokio::spawn(async move { with_send_check(check, gate.acquire(Lane::Read)).await })
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            while t.snapshot().background_waiting == 0 {
                tokio::task::yield_now().await
            }
        })
        .await
        .unwrap();
        assert_eq!(check.calls.load(Ordering::SeqCst), 0);
        check.allowed.store(false, Ordering::SeqCst);
        drop(busy);
        assert!(task.await.unwrap().is_err());
        assert_eq!(check.calls.load(Ordering::SeqCst), 1);
        assert_eq!(t.snapshot().background_active, 0);
        assert_eq!(t.snapshot().background_waiting, 0);
        assert!(
            gate.acquire(Lane::Read).await.is_ok(),
            "the check is scoped to its caller"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn playback_uses_one_burst_credit_without_exceeding_steady_cloud_qps() {
        let t = Traffic::new(ResourcePolicy::default());
        let start = Instant::now();
        // Background consumes the current global token at t = 0.
        drop(t.acquire(Lane::Read).await.unwrap());
        // First P0 playback downurl immediately spends its dedicated burst credit (0 ms wait).
        let play_first = Instant::now();
        drop(
            scope(QuotaClass::Playback, t.acquire(Lane::Downurl))
                .await
                .unwrap(),
        );
        assert_eq!(play_first.elapsed(), Duration::ZERO);

        // A second back-to-back playback call cannot burst again and must wait ~1/cloud_qps.
        let play_second = Instant::now();
        drop(
            scope(QuotaClass::Playback, t.acquire(Lane::Auth))
                .await
                .unwrap(),
        );
        assert!(
            play_second.elapsed() >= Duration::from_millis(120),
            "second playback call must pay global cloud_qps pacing, waited {:?}",
            play_second.elapsed()
        );

        // Next background call waits until the global debt (3 sends at 8 QPS = 375 ms) clears.
        drop(t.acquire(Lane::Write).await.unwrap());
        assert!(
            start.elapsed() >= Duration::from_millis(370),
            "background must repay P0 burst debt so average rate obeys cloud_qps, elapsed {:?}",
            start.elapsed()
        );
    }
}
