//! Debounced media-server library refresh (architecture.md §6.6).
//!
//! After a run reaches a terminal state the task id is handed to
//! [`Debouncer`]; once the configured delay (30–60 s) has elapsed without
//! another run of the same task, every `task_media_servers`-bound instance is asked to refresh
//! using **its own admin API key** — the only place that key is ever used.
//! Emby (`/emby/...`) and Jellyfin (`/...`, no `/emby` prefix) dialects are
//! both served.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use tokio::{sync::Notify, task::JoinSet, time::Instant};
use vane_core::ids::TaskId;

/// Asks the media servers bound to a task to refresh their libraries.
#[async_trait]
pub trait RefreshNotifier: Send + Sync {
    fn concurrency(&self) -> usize {
        4
    }
    /// Refresh every bound server; a confirmed empty Jellyfin library needs discovery.
    async fn refresh(&self, task_id: TaskId);
}

/// One quiet period per task, capped at twice the quiet period from its first event.
pub struct Debouncer {
    queue: Arc<RefreshQueue>,
    delay: Duration,
    handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Default)]
struct RefreshQueue {
    closed: AtomicBool,
    pending: Mutex<HashMap<TaskId, RefreshDeadline>>,
    changed: Notify,
}

struct RefreshDeadline {
    due: Instant,
    latest: Instant,
}

impl Debouncer {
    /// Number of distinct task keys waiting for dispatch (not active HTTP calls).
    pub fn pending_count(&self) -> usize {
        self.queue
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn new(delay: Duration, notifier: Arc<dyn RefreshNotifier>) -> Arc<Self> {
        let queue = Arc::new(RefreshQueue::default());
        let handle = tokio::spawn(run_refreshes(queue.clone(), notifier));
        Arc::new(Self {
            queue,
            delay,
            handle: Mutex::new(Some(handle)),
        })
    }

    /// Coalesce before waking the worker: a burst costs one entry per task.
    pub fn schedule(&self, task_id: TaskId) {
        let due = Instant::now() + self.delay;
        let mut pending = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
        if self.queue.closed.load(Ordering::Acquire) {
            return;
        }
        let entry = pending.entry(task_id).or_insert(RefreshDeadline {
            due,
            latest: due + self.delay,
        });
        entry.due = due.min(entry.latest);
        drop(pending);
        self.queue.changed.notify_one();
    }

    pub fn shutdown(&self) {
        let mut pending = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
        self.queue.closed.store(true, Ordering::Release);
        pending.clear();
        self.queue.changed.notify_one();
    }

    /// Cancel and join the worker and its HTTP children before closing DB pools.
    pub async fn shutdown_until(&self, deadline: Instant) {
        self.shutdown();
        let handle = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut handle) = handle
            && tokio::time::timeout_at(deadline, &mut handle)
                .await
                .is_err()
        {
            // The worker owns its JoinSet and must finish cancelling AND
            // joining its children. Aborting it here would detach that join.
            tracing::warn!("library refresh cancellation exceeded the shutdown deadline");
            let _ = handle.await;
        }
    }
}

impl Drop for Debouncer {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(handle) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
            handle.abort();
        }
    }
}

async fn run_refreshes(queue: Arc<RefreshQueue>, notifier: Arc<dyn RefreshNotifier>) {
    const MAX_IN_FLIGHT: usize = 16;
    let mut jobs = JoinSet::new();
    let mut job_tasks = HashMap::new();
    loop {
        if queue.closed.load(Ordering::Acquire) {
            jobs.shutdown().await;
            break;
        }
        let next = {
            let mut pending = queue.pending.lock().unwrap_or_else(|e| e.into_inner());
            let next = pending
                .iter()
                .filter(|(id, _)| !job_tasks.values().any(|active| active == *id))
                .map(|(&id, window)| (window.due, id))
                .min();
            if let Some((due, id)) = next
                && jobs.len() < notifier.concurrency().clamp(1, MAX_IN_FLIGHT)
                && due <= Instant::now()
            {
                pending.remove(&id);
                let notifier = notifier.clone();
                let job = jobs.spawn(async move { notifier.refresh(id).await });
                job_tasks.insert(job.id(), id);
                continue;
            }
            next.map(|(due, _)| due)
        };
        tokio::select! {
            _ = queue.changed.notified() => {},
            Some(result) = jobs.join_next_with_id(), if !jobs.is_empty() => {
                let job = match result {
                    Ok((job, ())) => job,
                    Err(e) => { tracing::warn!("library refresh worker stopped early"); e.id() }
                };
                job_tasks.remove(&job);
            },
            _ = async { if let Some(due) = next { tokio::time::sleep_until(due).await } },
                if next.is_some() && jobs.len() < notifier.concurrency().clamp(1, MAX_IN_FLIGHT) => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn shutdown_joins_active_refreshes_and_rejects_late_schedules() {
        struct Held(Arc<AtomicBool>);
        impl Drop for Held {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        struct Blocked {
            active: Arc<AtomicBool>,
            started: Notify,
        }
        #[async_trait]
        impl RefreshNotifier for Blocked {
            async fn refresh(&self, _: TaskId) {
                self.active.store(true, Ordering::SeqCst);
                let _guard = Held(self.active.clone());
                self.started.notify_one();
                std::future::pending::<()>().await;
            }
        }
        let notifier = Arc::new(Blocked {
            active: Arc::new(AtomicBool::new(false)),
            started: Notify::new(),
        });
        let d = Debouncer::new(Duration::from_secs(1), notifier.clone());
        let task = TaskId::generate();
        d.schedule(task);
        d.schedule(task);
        assert_eq!(d.pending_count(), 1);
        notifier.started.notified().await;
        assert_eq!(d.pending_count(), 0);
        assert!(notifier.active.load(Ordering::SeqCst));
        d.shutdown_until(Instant::now() + Duration::from_secs(1))
            .await;
        assert!(!notifier.active.load(Ordering::SeqCst));
        d.schedule(TaskId::generate());
        assert!(d.queue.pending.lock().unwrap().is_empty());
    }

    struct Recorder {
        started: tokio::sync::mpsc::UnboundedSender<TaskId>,
        slow: TaskId,
        release: Notify,
    }

    #[async_trait]
    impl RefreshNotifier for Recorder {
        async fn refresh(&self, task: TaskId) {
            self.started.send(task).unwrap();
            if task == self.slow {
                self.release.notified().await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn busy_task_cannot_postpone_other_tasks_or_its_own_deadline() {
        let (started, mut calls) = tokio::sync::mpsc::unbounded_channel();
        let a = TaskId::generate();
        let b = TaskId::generate();
        let recorder = Arc::new(Recorder {
            started,
            slow: b,
            release: Notify::new(),
        });
        let d = Debouncer::new(Duration::from_secs(45), recorder.clone());
        d.schedule(a);
        d.schedule(b);
        let start = Instant::now();
        tokio::time::advance(Duration::from_secs(30)).await;
        d.schedule(a);
        assert_eq!(calls.recv().await, Some(b));
        assert_eq!(start.elapsed(), Duration::from_secs(45));
        // B remains in flight. A's next deadline still cannot exceed t=90.
        d.schedule(b);
        tokio::time::advance(Duration::from_secs(15)).await;
        d.schedule(a);
        assert_eq!(calls.recv().await, Some(a));
        assert_eq!(start.elapsed(), Duration::from_secs(90));
        assert!(calls.is_empty());
        recorder.release.notify_one();
        assert_eq!(
            calls.recv().await,
            Some(b),
            "a new request during delivery is retained"
        );
        d.shutdown();
    }
}
