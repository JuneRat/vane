//! `LinkResolver` port (architecture.md §3.3). `vane-proxy` depends only on
//! this trait; `vane-server` implements it with `vane-db` validation, the
//! `moka` CDN cache, cancel-safe singleflight and the `open115` driver.

use std::net::IpAddr;

use async_trait::async_trait;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::{
    enums::{DriverKind, QuotaClass},
    ids::{MediaServerId, PlayKey},
};

/// Everything the resolver needs for one lookup.
#[derive(Debug, Clone)]
pub struct ResolveRequest<'a> {
    /// Driver family from the `/p/` path.
    pub driver: DriverKind,
    pub user_id: vane_core::ids::UserIdentity,
    /// Opaque play key.
    pub play_key: &'a PlayKey,
    /// Enabled media server for a client request, absent on the internal listener.
    pub media_server_id: Option<MediaServerId>,
    /// Player `User-Agent`, passed byte-for-byte to the netdisk (CDN links are UA-bound).
    pub user_agent: &'a str,
    /// Client IP for `ip_scope` cache isolation, when known.
    pub client_ip: Option<IpAddr>,
    /// Quota class hint for the three-channel governor: `:8097` playbacks are
    /// always `Playback` (P0); `:19798` lookups are `Playback` only while the
    /// key sits in the active-playback window, otherwise `Background` (P2).
    pub class: QuotaClass,
}

/// A resolved CDN link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLink {
    /// Absolute `http(s)` URL to hand to the player.
    pub location: String,
    /// Expiry reported by the driver, when known.
    pub expires_at: Option<OffsetDateTime>,
}

/// Why a link could not be produced.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    /// No active row (or the scope excluded it).
    #[error("no active file for this play key")]
    NotFound,
    /// The play key resolves to several accounts — never guess.
    #[error("play key is ambiguous across accounts {accounts:?}")]
    Ambiguous {
        /// Distinct owning accounts.
        accounts: Vec<Uuid>,
    },
    /// Upstream rate-limited; retry later.
    #[error("netdisk rate limited")]
    RateLimited,
    /// Upstream/driver failure.
    #[error("resolver upstream failure: {0}")]
    Upstream(String),
}

#[async_trait]
pub trait LinkResolver: Send + Sync {
    /// Resolve `(driver, user_id, play_key)` for `user_agent`.
    async fn resolve(&self, req: ResolveRequest<'_>) -> Result<ResolvedLink, ResolveError>;
}
