//! Workload shares. Independent lanes prevent one background producer taking every slot.
use std::sync::Arc;
use vane_core::resources::ResourcePolicy;
use vane_jobs::capacity::Capacity;

pub struct Background {
    pub sync: Arc<Capacity>,
    pub organizer: Arc<Capacity>,
    pub prewarm: Arc<Capacity>,
    pub refresh: Arc<Capacity>,
}
impl Background {
    pub fn new(policy: ResourcePolicy) -> Self {
        let p = policy.params();
        Self {
            sync: Capacity::new(p.sync_running, 0),
            organizer: Capacity::new(p.organizer_running, p.organizer_waiting),
            prewarm: Capacity::new(p.prewarm_running, 0),
            // Match the debouncer's hard dispatch ceiling so a live decrease
            // cannot drop a key that was already dispatched but has not started.
            refresh: Capacity::new(p.refresh_running, 16),
        }
    }
    pub fn configure(&self, policy: ResourcePolicy) {
        let p = policy.params();
        self.sync.configure(p.sync_running, 0);
        self.organizer
            .configure(p.organizer_running, p.organizer_waiting);
        self.prewarm.configure(p.prewarm_running, 0);
        self.refresh.configure(p.refresh_running, 16);
    }
    pub fn close(&self) {
        for lane in [&self.sync, &self.organizer, &self.prewarm, &self.refresh] {
            lane.close();
        }
    }
    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({ "sync": self.sync.snapshot(), "organizer": self.organizer.snapshot(), "prewarm": self.prewarm.snapshot(), "refresh": self.refresh.snapshot() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn shrinking_refresh_keeps_all_previously_dispatched_keys() {
        let background = Background::new(
            ResourcePolicy::try_from(vane_core::resources::ResourceParams {
                refresh_running: 16,
                ..Default::default()
            })
            .unwrap(),
        );
        let active = background.refresh.try_acquire().unwrap();
        background.configure(ResourcePolicy::default());
        let mut keys = Vec::new();
        for _ in 0..15 {
            let capacity = background.refresh.clone();
            keys.push(tokio::spawn(async move {
                capacity.acquire(Duration::from_secs(5)).await.map(drop)
            }));
        }
        tokio::task::yield_now().await;
        assert_eq!(background.refresh.snapshot().waiting, 15);
        drop(active);
        for key in keys {
            key.await.unwrap().unwrap();
        }
        assert_eq!(background.refresh.snapshot().running, 0);
        assert_eq!(background.refresh.snapshot().waiting, 0);
    }
}
