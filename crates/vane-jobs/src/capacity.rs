//! Bounded FIFO admission. Waiters hold only a queue ticket, never business work.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;

pub struct Capacity {
    state: Mutex<State>,
    changed: Notify,
}
struct State {
    running: usize,
    limit: usize,
    waiting: usize,
    queue: VecDeque<u64>,
    next: u64,
    closed: bool,
}
pub struct Permit(Arc<Capacity>);
struct Ticket {
    capacity: Arc<Capacity>,
    id: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AdmissionError {
    #[error("capacity queue is full")]
    Full,
    #[error("capacity wait expired")]
    Timeout,
    #[error("admission is closed")]
    Closed,
}
#[derive(Debug, serde::Serialize)]
pub struct Snapshot {
    pub running: usize,
    pub waiting: usize,
    pub limit: usize,
    pub waiting_limit: usize,
    pub closed: bool,
}
impl Capacity {
    pub fn new(limit: usize, waiting: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                running: 0,
                limit,
                waiting,
                queue: VecDeque::new(),
                next: 0,
                closed: false,
            }),
            changed: Notify::new(),
        })
    }
    pub fn configure(&self, limit: usize, waiting: usize) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.limit = limit;
        state.waiting = waiting;
        drop(state);
        self.changed.notify_waiters();
    }
    pub fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.changed.notify_waiters();
    }
    pub fn snapshot(&self) -> Snapshot {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Snapshot {
            running: s.running,
            waiting: s.queue.len(),
            limit: s.limit,
            waiting_limit: s.waiting,
            closed: s.closed,
        }
    }
    pub fn try_acquire(self: &Arc<Self>) -> Result<Permit, AdmissionError> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.closed {
            return Err(AdmissionError::Closed);
        }
        if s.running >= s.limit || !s.queue.is_empty() {
            return Err(AdmissionError::Full);
        }
        s.running += 1;
        Ok(Permit(self.clone()))
    }
    pub async fn acquire(self: &Arc<Self>, timeout: Duration) -> Result<Permit, AdmissionError> {
        let ticket = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.closed {
                return Err(AdmissionError::Closed);
            }
            if s.running < s.limit && s.queue.is_empty() {
                s.running += 1;
                return Ok(Permit(self.clone()));
            }
            if s.queue.len() >= s.waiting {
                return Err(AdmissionError::Full);
            }
            let id = s.next;
            s.next = s.next.wrapping_add(1);
            s.queue.push_back(id);
            Ticket {
                capacity: self.clone(),
                id,
            }
        };
        tokio::time::timeout(timeout, async {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                {
                    let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if s.closed {
                        return Err(AdmissionError::Closed);
                    }
                    if s.queue.front() == Some(&ticket.id) && s.running < s.limit {
                        s.queue.pop_front();
                        s.running += 1;
                        return Ok(Permit(self.clone()));
                    }
                }
                changed.await;
            }
        })
        .await
        .map_err(|_| AdmissionError::Timeout)?
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running -= 1;
        self.0.changed.notify_waiters();
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.capacity
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queue
            .retain(|id| *id != self.id);
        self.capacity.changed.notify_waiters();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cancellation_resize_and_close_preserve_accounting() {
        let c = Capacity::new(2, 1);
        let a = c.try_acquire().unwrap();
        let b = c.try_acquire().unwrap();
        c.configure(1, 1);
        let waiter = {
            let c = c.clone();
            tokio::spawn(async move { c.acquire(Duration::from_secs(60)).await })
        };
        tokio::task::yield_now().await;
        assert_eq!(c.snapshot().waiting, 1);
        assert!(matches!(
            c.acquire(Duration::from_secs(1)).await,
            Err(AdmissionError::Full)
        ));
        drop(a);
        assert!(c.try_acquire().is_err());
        waiter.abort();
        let _ = waiter.await;
        assert_eq!(c.snapshot().waiting, 0);
        drop(b);
        let _permit = c.try_acquire().unwrap();
        c.close();
        assert!(matches!(c.try_acquire(), Err(AdmissionError::Closed)));
    }
    #[tokio::test]
    async fn timeout_removes_waiter_and_release_wakes_fifo() {
        let c = Capacity::new(1, 2);
        let a = c.try_acquire().unwrap();
        assert!(matches!(
            c.acquire(Duration::from_millis(1)).await,
            Err(AdmissionError::Timeout)
        ));
        assert_eq!(c.snapshot().waiting, 0);
        let waiter = {
            let c = c.clone();
            tokio::spawn(async move { c.acquire(Duration::from_secs(1)).await })
        };
        tokio::task::yield_now().await;
        drop(a);
        let p = waiter.await.unwrap().unwrap();
        assert_eq!(c.snapshot().running, 1);
        drop(p);
        assert_eq!(c.snapshot().running, 0);
    }
}
