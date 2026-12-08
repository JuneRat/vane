//! Owned background tasks and bounded shutdown; no business recovery policy.
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
/// Background sync runs (scheduler or Admin API) so shutdown can wait for
/// them or abort them after the grace period.
#[derive(Default)]
pub struct RunRegistry {
    state: Mutex<RunRegistryState>,
    active: Arc<AtomicUsize>,
}

#[derive(Default)]
struct RunRegistryState {
    closed: bool,
    handles: Vec<tokio::task::JoinHandle<()>>,
}

/// Decrements the active counter however the task ends (completion, panic or
/// abort), so shutdown accounting never leaks an "in flight" run.
struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl RunRegistry {
    /// Spawn unless admission has closed. A rejected future is dropped without
    /// polling; resource guards must therefore be created before this call.
    pub fn spawn<F>(&self, fut: F) -> bool
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.spawn_with(fut, std::convert::identity).is_ok()
    }

    /// Return the owned work on rejection so durable reservations can be
    /// settled while their advisory locks are still held.
    pub fn spawn_with<T, F, Fut>(&self, work: T, make: F) -> Result<(), T>
    where
        T: Send + 'static,
        F: FnOnce(T) -> Fut,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(work);
        }
        let fut = make(work);
        self.active.fetch_add(1, Ordering::SeqCst);
        let guard = ActiveGuard(Arc::clone(&self.active));
        state.handles.retain(|h| !h.is_finished());
        state.handles.push(tokio::spawn(async move {
            let _guard = guard;
            fut.await;
        }));
        Ok(())
    }

    /// Closing and spawning share one mutex; no task can arrive after drain.
    pub fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed
    }

    /// Runs currently executing.
    #[must_use]
    pub fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    /// Wait up to `grace` for running tasks; abort the rest. Returns how many
    /// were aborted (their advisory locks are released by session teardown).
    pub async fn drain(&self, grace: Duration) -> usize {
        self.drain_until(tokio::time::Instant::now() + grace).await
    }

    pub async fn drain_until(&self, deadline: tokio::time::Instant) -> usize {
        let handles = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            std::mem::take(&mut state.handles)
        };
        let mut aborted = 0;
        for h in handles {
            aborted += usize::from(join_until(h, deadline).await);
        }
        aborted
    }
}

/// Join within the shared shutdown budget, then cancel and join the task.
pub async fn join_until<T>(
    mut handle: tokio::task::JoinHandle<T>,
    deadline: tokio::time::Instant,
) -> bool {
    if tokio::time::timeout_at(deadline, &mut handle).await.is_ok() {
        return false;
    }
    handle.abort();
    let _ = handle.await;
    true
}
