//! Bounded polling and request lifecycle. Business handlers own retry eligibility.
use std::{sync::Arc, time::Duration};
use tokio::{sync::watch, task::JoinHandle};
pub mod capacity;
mod registry;
pub use registry::{RunRegistry, join_until};
mod dispatch;
pub use dispatch::{BoundedDispatcher, Handler};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Waiting,
    Running,
    NeedsReview,
    Succeeded,
    Failed,
    Cancelled,
}
impl State {
    pub const ALL: [Self; 6] = [
        Self::Waiting,
        Self::Running,
        Self::NeedsReview,
        Self::Succeeded,
        Self::Failed,
        Self::Cancelled,
    ];

    pub fn terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("background dispatch unavailable")]
pub struct DispatchError;

#[async_trait::async_trait]
pub trait WorkSource: Send + Sync + 'static {
    /// Select and dispatch at most `limit` requests. Do not wait for their runs.
    async fn tick(&self, limit: usize) -> Result<(), DispatchError>;
}

pub struct Worker {
    stop: watch::Sender<bool>,
    handle: JoinHandle<()>,
}
impl Worker {
    pub fn spawn(source: Arc<dyn WorkSource>) -> Self {
        let (stop, mut stopped) = watch::channel(false);
        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    _ = stopped.changed() => break,
                    _ = interval.tick() => {}
                }
                tokio::select! {
                    biased;
                    _ = stopped.changed() => break,
                    result = source.tick(16) => if result.is_err() {
                        tracing::warn!("durable work dispatch deferred");
                    }
                }
            }
        });
        Self { stop, handle }
    }
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
    pub async fn join(mut self, deadline: tokio::time::Instant) {
        self.stop();
        if tokio::time::timeout_at(deadline, &mut self.handle)
            .await
            .is_err()
        {
            self.handle.abort();
            let _ = (&mut self.handle).await;
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
        self.handle.abort();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tokio::sync::Notify;

    struct WaitingSource(Arc<Notify>);
    #[async_trait::async_trait]
    impl WorkSource for WaitingSource {
        async fn tick(&self, _: usize) -> Result<(), DispatchError> {
            self.0.notify_one();
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn dropping_or_joining_worker_cancels_pending_poll_and_releases_source() {
        for join in [false, true] {
            let entered = Arc::new(Notify::new());
            let source = Arc::new(WaitingSource(entered.clone()));
            let retained = Arc::downgrade(&source);
            let worker = Worker::spawn(source);
            tokio::time::timeout(Duration::from_secs(2), entered.notified())
                .await
                .unwrap();
            if join {
                worker
                    .join(tokio::time::Instant::now() + Duration::from_secs(2))
                    .await;
            } else {
                drop(worker);
            }
            tokio::time::timeout(Duration::from_secs(2), async {
                while retained.upgrade().is_some() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    }
}
