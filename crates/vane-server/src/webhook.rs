//! Entry rate limit of the sync-trigger webhook (architecture.md §7.3).
//!
//! A fixed-window counter in front of `POST /api/v1/sync/trigger-path`: at
//! most `limit` requests per `window` are admitted process-wide, whatever
//! their credentials — a flooded endpoint must neither brute-force the
//! secret comparison nor pile up targeted runs. Refusals answer `429` with
//! the time left in the window. Nothing is persisted; the window lives with
//! the process.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

struct Window {
    opened: Option<Instant>,
    count: u32,
}

/// Fixed-window limiter.
pub struct WebhookLimiter {
    limit: AtomicU32,
    window: Mutex<(Duration, Window)>,
}

impl Default for WebhookLimiter {
    fn default() -> Self {
        Self::new(
            crate::admin::WEBHOOK_RATE_LIMIT,
            crate::admin::WEBHOOK_RATE_WINDOW,
        )
    }
}

impl std::fmt::Debug for WebhookLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookLimiter")
            .field("limit", &self.limit())
            .finish_non_exhaustive()
    }
}

impl WebhookLimiter {
    /// Smallest window worth having (`100 ms`): a zero window would admit
    /// everything, i.e. no limit at all.
    pub const MIN_WINDOW: Duration = Duration::from_millis(100);

    /// Admit `limit` requests per `window` (`limit >= 1`, `window >= 100 ms`).
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            limit: AtomicU32::new(limit.max(1)),
            window: Mutex::new((
                window.max(Self::MIN_WINDOW),
                Window {
                    opened: None,
                    count: 0,
                },
            )),
        }
    }

    /// Current limit.
    #[must_use]
    pub fn limit(&self) -> u32 {
        self.limit.load(Ordering::SeqCst)
    }

    /// Replace the limit and the window; the current window is reset so the
    /// new budget applies at once (tests, operator tuning).
    pub fn configure(&self, limit: u32, window: Duration) {
        self.limit.store(limit.max(1), Ordering::SeqCst);
        *self.window.lock().unwrap_or_else(|e| e.into_inner()) = (
            window.max(Self::MIN_WINDOW),
            Window {
                opened: None,
                count: 0,
            },
        );
    }

    /// Admit one request, or say how long to wait.
    pub fn admit(&self) -> Result<(), Duration> {
        let mut guard = self.window.lock().unwrap_or_else(|e| e.into_inner());
        let (window, w) = &mut *guard;
        let now = Instant::now();
        if w.opened
            .is_none_or(|opened| now.duration_since(opened) >= *window)
        {
            w.opened = Some(now);
            w.count = 0;
        }
        if w.count >= self.limit() {
            let elapsed = w
                .opened
                .map_or(Duration::ZERO, |opened| now.duration_since(opened));
            return Err(window.saturating_sub(elapsed));
        }
        w.count += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_admits_the_budget_then_refuses_until_it_elapses() {
        let l = WebhookLimiter::new(3, Duration::from_millis(150));
        assert_eq!(l.limit(), 3);
        for _ in 0..3 {
            assert_eq!(l.admit(), Ok(()));
        }
        let wait = l.admit().unwrap_err();
        assert!(
            wait <= Duration::from_millis(150) && !wait.is_zero(),
            "{wait:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(l.admit(), Ok(()), "a new window opens");
        // Degenerate settings are clamped, never zero.
        let l = WebhookLimiter::new(0, Duration::ZERO);
        assert_eq!(l.limit(), 1);
        assert_eq!(l.admit(), Ok(()));
        assert!(l.admit().is_err());
        l.configure(5, Duration::ZERO);
        assert_eq!(l.limit(), 5, "configure resets the budget at once");
        for _ in 0..5 {
            assert_eq!(l.admit(), Ok(()));
        }
        assert!(l.admit().is_err());
    }
}
