//! Active-playback window (architecture.md §5.3, P0 promotion for `:19798`).
//!
//! Every `:8097` request that names a Vane-managed item — a Direct Play 302, a
//! `PlaybackInfo` answer listing a `/p/` source, an HLS manifest or segment, a
//! progressive transcode — marks that item's `play_key` active for a while
//! (10 minutes by default). When the media server's `ffmpeg` then asks
//! `:19798/p/…` for the link, the proxy consults the window: an active key is
//! a transcoding session somebody is watching → `P0`; anything else is a
//! background probe → `P2`. Background prewarming also yields to in-flight
//! negotiations. A negotiation alone never grants access or promotes priority.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use vane_core::ids::{MediaServerId, PlayKey, UserIdentity};
/// A provider key is unique only within the verified 115 account.
pub type PlaybackKey = (UserIdentity, PlayKey);

#[derive(Clone, Hash, PartialEq, Eq)]
struct Pending {
    server: MediaServerId,
    item: String,
    source: Option<PlaybackKey>,
}

/// `play_key → last seen` with a TTL; pruned on every write and lookup.
pub struct ActivePlaybackWindow {
    ttl: Duration,
    negotiating: Mutex<HashMap<Pending, usize>>,
    entries: Mutex<HashMap<PlaybackKey, Instant>>,
}

impl std::fmt::Debug for ActivePlaybackWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActivePlaybackWindow")
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

impl ActivePlaybackWindow {
    /// Window that keeps a key active for `ttl` after its last sighting.
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            negotiating: Mutex::default(),
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Protect a cold item while the server is still discovering its sources.
    pub(crate) fn negotiate(
        &self,
        server: MediaServerId,
        item: &str,
        source: Option<PlaybackKey>,
    ) -> Negotiation<'_> {
        let key = Pending {
            server,
            item: item.to_owned(),
            source,
        };
        *self
            .negotiating
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key.clone())
            .or_default() += 1;
        Negotiation { window: self, key }
    }

    pub fn busy(&self, server: MediaServerId, item: &str, source: &PlaybackKey) -> bool {
        self.negotiating
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|p| (p.server == server && p.item == item) || p.source.as_ref() == Some(source))
            || self.is_active(source)
    }

    /// How long a sighting keeps a key active.
    #[must_use]
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Mark `key` as being played right now.
    pub fn record(&self, key: &PlaybackKey) {
        self.record_at(key, Instant::now());
    }

    /// [`Self::record`] at an explicit instant (deterministic tests).
    pub fn record_at(&self, key: &PlaybackKey, now: Instant) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        prune(&mut entries, now, self.ttl);
        entries
            .entry(key.clone())
            .and_modify(|seen| *seen = (*seen).max(now))
            .or_insert(now);
    }

    /// Whether `key` was seen within the TTL.
    #[must_use]
    pub fn is_active(&self, key: &PlaybackKey) -> bool {
        self.is_active_at(key, Instant::now())
    }

    /// [`Self::is_active`] at an explicit instant (deterministic tests).
    #[must_use]
    pub fn is_active_at(&self, key: &PlaybackKey, now: Instant) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        prune(&mut entries, now, self.ttl);
        entries.contains_key(key)
    }

    /// Keys currently active (after pruning); diagnostics and tests.
    #[must_use]
    pub fn len(&self) -> usize {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        prune(&mut entries, Instant::now(), self.ttl);
        entries.len()
    }

    /// Whether nothing is active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub(crate) struct Negotiation<'a> {
    window: &'a ActivePlaybackWindow,
    key: Pending,
}

impl Drop for Negotiation<'_> {
    fn drop(&mut self) {
        let mut active = self
            .window
            .negotiating
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(count) = active.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                active.remove(&self.key);
            }
        }
    }
}

fn prune(entries: &mut HashMap<PlaybackKey, Instant>, now: Instant, ttl: Duration) {
    entries.retain(|_, seen| now.saturating_duration_since(*seen) < ttl);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(s: &str) -> PlaybackKey {
        (UserIdentity::parse("42").unwrap(), PlayKey::new(s).unwrap())
    }

    #[test]
    fn negotiations_yield_only_matching_items_or_sources_until_last_drop() {
        let w = ActivePlaybackWindow::new(Duration::from_secs(60));
        let a = MediaServerId::generate();
        let b = MediaServerId::generate();
        let known = key("known");
        let other = key("other");
        let first = w.negotiate(a, "1", None);
        let second = w.negotiate(a, "1", None);
        drop(first);
        assert!(w.busy(a, "1", &other));
        assert!(!w.busy(b, "1", &other));
        let mapped = w.negotiate(a, "2", Some(known.clone()));
        assert!(w.busy(b, "7", &known));
        assert!(!w.is_active(&known));
        drop(second);
        drop(mapped);
        assert!(!w.busy(a, "1", &other));
        assert!(!w.busy(b, "7", &known));
    }

    #[test]
    fn a_sighting_keeps_the_key_active_for_the_ttl() {
        let w = ActivePlaybackWindow::new(Duration::from_secs(600));
        let k = key("abc");
        assert!(!w.is_active(&k), "unknown keys are not active");
        let t0 = Instant::now();
        w.record_at(&k, t0);
        assert!(w.is_active_at(&k, t0 + Duration::from_secs(599)));
        assert!(
            !w.is_active_at(&k, t0 + Duration::from_secs(600)),
            "expires exactly at the ttl"
        );
        assert!(w.is_empty(), "expired entries are pruned");
    }

    #[test]
    fn repeated_sightings_extend_the_window_and_keys_are_independent() {
        let w = ActivePlaybackWindow::new(Duration::from_secs(60));
        let a = key("aaa");
        let b = key("bbb");
        let t0 = Instant::now();
        w.record_at(&a, t0);
        w.record_at(&b, t0 + Duration::from_secs(30));
        w.record_at(&a, t0 + Duration::from_secs(50));
        assert_eq!(w.len(), 2);
        assert!(w.is_active_at(&a, t0 + Duration::from_secs(100)));
        assert!(
            !w.is_active_at(&b, t0 + Duration::from_secs(100)),
            "b expired, a was refreshed"
        );
        assert_eq!(w.len(), 1);
        // Unknown keys never become active by lookup.
        assert!(!w.is_active_at(&key("zzz"), t0));
    }
}
