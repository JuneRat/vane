//! Shared in-flight limits only. Request pacing belongs to the account governor.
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
// A checked account attempt has already obtained one wire permit. Only the
// matching transport can take it, and only once.
tokio::task_local! { static RESERVED: std::cell::RefCell<Option<Permit>>; }
pub(crate) async fn reserved<T>(permit: Option<Permit>, future: impl Future<Output = T>) -> T {
    RESERVED
        .scope(std::cell::RefCell::new(permit), future)
        .await
}
tokio::task_local! { static PLAYBACK: bool; }
tokio::task_local! { static SEND_CHECK: Arc<dyn SendCheck>; }
/// An optional caller-owned fact check immediately after wire concurrency waiting.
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
                active: [0; 2],
                waiting: [0; 2],
                closed: false,
            }),
            changed: Notify::new(),
        })
    }
    /// Preserve in-flight counts across both increases and decreases.
    pub fn configure(&self, policy: ResourcePolicy) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).policy = policy;
        self.changed.notify_waiters();
    }
    pub fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.changed.notify_waiters();
    }
    pub(crate) fn try_now(
        self: &Arc<Self>,
        priority: usize,
    ) -> Result<Option<Permit>, AdmissionError> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.closed {
            return Err(AdmissionError);
        }
        let p = s.policy.params();
        if s.active[priority]
            >= [p.cloud_background_in_flight, p.cloud_playback_in_flight][priority]
        {
            return Ok(None);
        }
        s.active[priority] += 1;
        Ok(Some(Permit {
            traffic: self.clone(),
            priority,
        }))
    }

    pub async fn acquire(self: &Arc<Self>) -> Result<Permit, AdmissionError> {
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
                if let Some(permit) = self.try_now(priority)? {
                    return Ok(permit);
                }
                changed.await;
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
            Some(t) => {
                let held = RESERVED
                    .try_with(|slot| {
                        let mut slot = slot.borrow_mut();
                        if slot.as_ref().is_some_and(|p| Arc::ptr_eq(&p.traffic, &t)) {
                            slot.take()
                        } else {
                            None
                        }
                    })
                    .ok()
                    .flatten();
                match held {
                    Some(p) => Ok(Some(p)),
                    None => t.acquire().await.map(Some),
                }
            }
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
    async fn sequential_requests_never_wait_for_a_shared_rate_budget() {
        let gate = Gate::default();
        gate.install(Traffic::new(ResourcePolicy::default()));
        let start = Instant::now();
        for _ in 0..20 {
            for lane in [
                Lane::Read,
                Lane::Write,
                Lane::Event,
                Lane::Auth,
                Lane::Content,
            ] {
                drop(gate.acquire(lane).await.unwrap());
            }
            drop(
                scope(QuotaClass::Playback, gate.acquire(Lane::Downurl))
                    .await
                    .unwrap(),
            );
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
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
        let busy = t.acquire().await.unwrap();
        let worker = {
            let t = t.clone();
            tokio::spawn(async move { t.acquire().await })
        };
        tokio::task::yield_now().await;
        let play = scope(QuotaClass::Playback, t.acquire()).await.unwrap();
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
        assert!(t.acquire().await.is_err());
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
        let busy = t.acquire().await.unwrap();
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
    async fn resizing_wakes_waiters_without_revoking_inflight_requests() {
        let t = Traffic::new(
            ResourcePolicy::try_from(ResourceParams {
                cloud_background_in_flight: 1,
                ..Default::default()
            })
            .unwrap(),
        );
        let first = t.acquire().await.unwrap();
        let worker = {
            let t = t.clone();
            tokio::spawn(async move { t.acquire().await.unwrap() })
        };
        tokio::task::yield_now().await;
        assert_eq!(t.snapshot().background_waiting, 1);
        t.configure(ResourcePolicy::default());
        let second = worker.await.unwrap();
        assert_eq!(t.snapshot().background_active, 2);
        drop((first, second));
        assert_eq!(t.snapshot().background_active, 0);
    }
}
