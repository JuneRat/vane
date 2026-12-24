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
    /// A hint only. The durable eligibility check always runs again on wake.
    async fn next_delay(&self) -> Result<Duration, DispatchError> {
        Ok(Duration::from_secs(60))
    }
}

pub struct Worker {
    wake: Arc<tokio::sync::Notify>,
    stop: watch::Sender<bool>,
    handle: JoinHandle<()>,
}
impl Worker {
    pub fn spawn(source: Arc<dyn WorkSource>) -> Self {
        Self::spawn_with_signal(source, Arc::default())
    }
    pub fn spawn_with_signal(source: Arc<dyn WorkSource>, wake: Arc<tokio::sync::Notify>) -> Self {
        let (stop, mut stopped) = watch::channel(false);
        let signal = wake.clone();
        let handle = tokio::spawn(async move {
            let mut delay = Duration::ZERO;
            loop {
                tokio::select! {
                    biased;
                    _ = stopped.changed() => break,
                    _ = tokio::time::sleep(delay) => {}
                    _ = signal.notified() => {}
                }
                tokio::select! {
                    biased;
                    _ = stopped.changed() => break,
                    result = async {
                        source.tick(16).await?;
                        source.next_delay().await
                    } => {
                        delay = result.unwrap_or_else(|_| {
                            tracing::warn!("durable work dispatch deferred");
                            Duration::from_secs(2)
                        }).clamp(Duration::from_secs(2), Duration::from_secs(60));
                    }
                }
            }
        });
        Self { wake, stop, handle }
    }
    /// Coalesce immediate passes without interrupting a running tick.
    pub fn wake(&self) {
        self.wake.notify_one();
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

    #[tokio::test(start_paused = true)]
    async fn worker_sleeps_until_due_and_bounds_the_idle_fallback() {
        struct Idle(
            tokio::sync::mpsc::UnboundedSender<tokio::time::Instant>,
            std::sync::atomic::AtomicBool,
        );
        #[async_trait::async_trait]
        impl WorkSource for Idle {
            async fn tick(&self, _: usize) -> Result<(), DispatchError> {
                self.0
                    .send(tokio::time::Instant::now())
                    .map_err(|_| DispatchError)
            }
            async fn next_delay(&self) -> Result<Duration, DispatchError> {
                Ok(Duration::from_secs(
                    if self.1.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        3600
                    } else {
                        5
                    },
                ))
            }
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let worker = Worker::spawn(Arc::new(Idle(tx, false.into())));
        let first = rx.recv().await.unwrap();
        let due = rx.recv().await.unwrap();
        assert_eq!(due - first, Duration::from_secs(5));
        let fallback = rx.recv().await.unwrap();
        assert_eq!(fallback - due, Duration::from_secs(60));
        worker
            .join(tokio::time::Instant::now() + Duration::from_secs(1))
            .await;
    }

    #[tokio::test]
    async fn wake_during_a_tick_is_not_lost() {
        struct Paused(Notify, Notify);
        #[async_trait::async_trait]
        impl WorkSource for Paused {
            async fn tick(&self, _: usize) -> Result<(), DispatchError> {
                self.0.notify_one();
                self.1.notified().await;
                Ok(())
            }
        }
        let source = Arc::new(Paused(Notify::new(), Notify::new()));
        let worker = Worker::spawn(source.clone());
        source.0.notified().await;
        worker.wake();
        source.1.notify_one();
        tokio::time::timeout(Duration::from_secs(1), source.0.notified())
            .await
            .unwrap();
        worker
            .join(tokio::time::Instant::now() + Duration::from_secs(1))
            .await;
    }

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
