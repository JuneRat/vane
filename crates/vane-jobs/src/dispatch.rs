//! Bounded, key-only dispatch. Business handlers choose candidates and retry eligibility.
use crate::{DispatchError, WorkSource};
use async_trait::async_trait;
use std::{
    collections::{HashMap, VecDeque},
    hash::Hash,
    sync::{Arc, Mutex, Weak},
};
use tokio::task::JoinHandle;

#[async_trait]
pub trait Handler: Send + Sync + 'static {
    type Key: Clone + Eq + Hash + Send + Sync + 'static;
    /// Optional live ceiling; decreases do not cancel active work.
    fn running_limit(&self) -> Option<usize> {
        None
    }
    async fn select(
        &self,
        limit: usize,
        excluded: &[Self::Key],
    ) -> Result<Vec<Self::Key>, DispatchError>;
    async fn run(&self, key: Self::Key) -> Result<(), DispatchError>;
    async fn next_delay(&self) -> Result<std::time::Duration, DispatchError> {
        Ok(std::time::Duration::from_secs(60))
    }
}
struct State<K> {
    closed: bool,
    pending: VecDeque<K>,
    active: HashMap<K, JoinHandle<()>>,
}
struct Active<K: Eq + Hash> {
    state: Weak<Mutex<State<K>>>,
    key: K,
}
impl<K: Eq + Hash> Drop for Active<K> {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active
                .remove(&self.key);
        }
    }
}
pub struct BoundedDispatcher<H: Handler> {
    handler: Arc<H>,
    state: Arc<Mutex<State<H::Key>>>,
    running_limit: usize,
    pending_limit: usize,
}
impl<H: Handler> BoundedDispatcher<H> {
    pub fn new(
        handler: Arc<H>,
        running_limit: usize,
        pending_limit: usize,
    ) -> Result<Self, DispatchError> {
        if running_limit == 0 || pending_limit == 0 {
            return Err(DispatchError);
        }
        Ok(Self {
            handler,
            state: Arc::new(Mutex::new(State {
                closed: false,
                pending: VecDeque::new(),
                active: HashMap::new(),
            })),
            running_limit,
            pending_limit,
        })
    }
    pub fn counts(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.active.len(), state.pending.len())
    }
    pub async fn shutdown(&self) {
        let handles = self.close();
        for handle in &handles {
            handle.abort();
        }
        for handle in handles {
            let _ = handle.await;
        }
    }
    /// Close synchronously and cancel active jobs; shutdown joins their handles.
    pub fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.pending.clear();
        for handle in state.active.values() {
            handle.abort();
        }
    }
    fn close(&self) -> Vec<JoinHandle<()>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.pending.clear();
        state.active.drain().map(|(_, handle)| handle).collect()
    }
}
impl<H: Handler> Drop for BoundedDispatcher<H> {
    fn drop(&mut self) {
        for handle in self.close() {
            handle.abort();
        }
    }
}
#[async_trait]
impl<H: Handler> WorkSource for BoundedDispatcher<H> {
    async fn next_delay(&self) -> Result<std::time::Duration, DispatchError> {
        if self.counts() != (0, 0) {
            return Ok(std::time::Duration::from_secs(2));
        }
        self.handler.next_delay().await
    }
    async fn tick(&self, limit: usize) -> Result<(), DispatchError> {
        if limit == 0 {
            return Ok(());
        }
        let running_limit = self
            .handler
            .running_limit()
            .unwrap_or(self.running_limit)
            .min(self.running_limit);
        let selection = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed || state.active.len() >= running_limit {
                return Ok(());
            }
            state
                .pending
                .is_empty()
                .then(|| state.active.keys().cloned().collect::<Vec<_>>())
        };
        let candidates = match selection {
            Some(excluded) => {
                self.handler
                    .select(limit.min(self.pending_limit), &excluded)
                    .await?
            }
            None => Vec::new(),
        };
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Ok(());
        }
        for key in candidates.into_iter().take(limit.min(self.pending_limit)) {
            if state.pending.len() >= self.pending_limit {
                break;
            }
            if !state.active.contains_key(&key) && !state.pending.contains(&key) {
                state.pending.push_back(key);
            }
        }
        let count = limit.min(running_limit.saturating_sub(state.active.len()));
        for _ in 0..count {
            let Some(key) = state.pending.pop_front() else {
                break;
            };
            let handler = self.handler.clone();
            let guard = Active {
                state: Arc::downgrade(&self.state),
                key: key.clone(),
            };
            let run_key = key.clone();
            let handle = tokio::spawn(async move {
                let _guard = guard;
                if handler.run(run_key).await.is_err() {
                    tracing::warn!("business work attempt deferred");
                }
            });
            state.active.insert(key, handle);
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::{
        collections::HashSet,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::sync::Semaphore;
    struct Work {
        gate: Semaphore,
        started: AtomicUsize,
        selected: AtomicUsize,
        finished: Mutex<HashSet<usize>>,
    }
    #[async_trait]
    impl Handler for Work {
        type Key = usize;
        async fn select(
            &self,
            limit: usize,
            excluded: &[usize],
        ) -> Result<Vec<usize>, DispatchError> {
            self.selected.fetch_add(1, Ordering::SeqCst);
            let finished = self.finished.lock().unwrap();
            // Duplicate inputs must not cause duplicate active/pending entries.
            Ok((0..6)
                .chain(0..6)
                .filter(|key| !excluded.contains(key) && !finished.contains(key))
                .take(limit)
                .collect())
        }
        async fn run(&self, key: usize) -> Result<(), DispatchError> {
            self.started.fetch_add(1, Ordering::SeqCst);
            let permit = self.gate.acquire().await.unwrap();
            permit.forget();
            assert!(self.finished.lock().unwrap().insert(key));
            Ok(())
        }
    }
    async fn wait_for(predicate: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !predicate() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    fn work() -> Arc<Work> {
        Arc::new(Work {
            gate: Semaphore::new(0),
            started: AtomicUsize::new(0),
            selected: AtomicUsize::new(0),
            finished: Mutex::new(HashSet::new()),
        })
    }
    #[tokio::test]
    async fn ticks_do_not_wait_and_pending_keys_progress_without_duplicate_or_unbounded_dispatch() {
        let work = work();
        let source = BoundedDispatcher::new(work.clone(), 2, 6).unwrap();
        let (a, b) = tokio::join!(source.tick(16), source.tick(16));
        a.unwrap();
        b.unwrap();
        wait_for(|| work.started.load(Ordering::SeqCst) == 2).await;
        assert_eq!(source.counts(), (2, 4));
        let selected = work.selected.load(Ordering::SeqCst);
        for _ in 0..3 {
            source.tick(16).await.unwrap();
        }
        assert_eq!(work.selected.load(Ordering::SeqCst), selected);
        work.gate.add_permits(1);
        wait_for(|| source.counts().0 == 1).await;
        source.tick(1).await.unwrap();
        wait_for(|| work.started.load(Ordering::SeqCst) == 3).await;
        assert_eq!(source.counts(), (2, 3));
        work.gate.add_permits(8);
        for _ in 0..6 {
            source.tick(16).await.unwrap();
            tokio::task::yield_now().await;
        }
        wait_for(|| work.finished.lock().unwrap().len() == 6).await;
        source.shutdown().await;
        assert_eq!(source.counts(), (0, 0));
    }
    #[tokio::test]
    async fn shutdown_cancels_active_work_discards_only_pending_keys_and_closes_admission() {
        let work = work();
        let source = BoundedDispatcher::new(work.clone(), 2, 6).unwrap();
        source.tick(16).await.unwrap();
        wait_for(|| work.started.load(Ordering::SeqCst) == 2).await;
        source.shutdown().await;
        assert_eq!(source.counts(), (0, 0));
        source.tick(16).await.unwrap();
        assert_eq!(work.started.load(Ordering::SeqCst), 2);
        assert!(work.finished.lock().unwrap().is_empty());
    }
}
