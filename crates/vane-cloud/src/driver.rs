//! Stateless netdisk ports and typed provider outcomes; no HTTP or database types.
use std::{collections::HashMap, sync::Arc};

use crate::credentials::Credentials;
use async_trait::async_trait;
use time::OffsetDateTime;
use vane_core::{
    enums::DriverKind,
    ids::{Ext, FileId, PlayKey, Sha1Hex},
    secret::SecretString,
};

/// An ancestor identity after decoding the provider's wire format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathNode {
    pub cid: String,
    pub name: String,
}

/// What a driver can do; the sync engine and proxy query this instead of
/// downcasting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverCapabilities {
    /// Directory listings are paginated (`offset`/`limit`).
    pub paginated_listing: bool,
    /// Download links are bound to the requesting `User-Agent`.
    pub download_url_ua_bound: bool,
    /// Supports content-hash search under a root (for delete re-validation).
    pub search_by_sha1: bool,
    /// Supports the flat reverse-chronological listing
    /// ([`StorageDriver::list_flat_recent`], P2-1.3 incremental sync).
    pub flat_recent_listing: bool,
    /// Supports the single-directory ancestor-chain query
    /// ([`StorageDriver::dir_ancestors`]).
    pub ancestor_chain: bool,
}

impl DriverCapabilities {
    /// The current incremental traversal needs both the recent stream and parent paths.
    pub fn supports_incremental(self) -> bool {
        self.flat_recent_listing && self.ancestor_chain
    }
}

/// One entry from a directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// Netdisk file id (string-carried end to end).
    pub file_id: FileId,
    /// Parent directory id.
    pub parent_id: FileId,
    /// Remote name.
    pub name: String,
    /// Directory flag.
    pub is_dir: bool,
    /// Size in bytes (0 for directories).
    pub size_bytes: u64,
    /// Remote content hash, when reported.
    pub sha1: Option<Sha1Hex>,
    /// Play key (115 `pick_code`), when present.
    pub play_key: Option<PlayKey>,
    /// Remote modification time, when reported.
    pub mtime: Option<OffsetDateTime>,
    /// Lower-case extension, when valid.
    pub ext: Option<Ext>,
}

/// One page of a directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPage {
    /// Entries in this page (already filtered to usable rows).
    pub entries: Vec<FileEntry>,
    /// `offset` for the next page, or `None` when the listing is exhausted.
    pub next_offset: Option<u64>,
    /// Server-reported total, when available (advisory only).
    pub total_count: Option<u64>,
}

/// Bounded content-hash search under one remote root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    /// Valid matches returned by the search. A match proves presence even
    /// when the result set is incomplete.
    pub entries: Vec<FileEntry>,
    /// True only when the search was exhausted and no rows were discarded.
    /// A negative hash result never proves that a particular object ID vanished.
    pub complete: bool,
}

/// Current identity lookup, independent of old content hashes and search indexes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectPresence {
    /// The queried identity currently exists (possibly with different content/location).
    Present(FileId),
    /// The adapter has authoritative, endpoint-specific evidence that the ID is absent.
    Missing,
    /// The response cannot establish either conclusion. No destructive authority.
    Unknown,
}

/// A resolved download link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadLink {
    /// Absolute CDN URL. Only ever handed to the player that asked with the same UA.
    pub url: String,
    /// Expiry parsed from the URL (`t` query parameter), when present.
    pub expires_at: Option<OffsetDateTime>,
    /// File name as reported by the netdisk.
    pub file_name: String,
    /// Size in bytes as reported by the netdisk.
    pub size_bytes: u64,
}

/// Fresh token pair returned by a stateless refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshedTokens {
    /// New access token.
    pub access_token: SecretString,
    /// New refresh token (the old one is dead).
    pub refresh_token: SecretString,
    /// Access-token lifetime in seconds (115: 7200).
    pub expires_in: u64,
}

/// Identity probe result (`/open/user/info`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInfo {
    /// Netdisk user id (string-carried).
    pub user_id: String,
    /// Account holds a paid membership, when reported.
    pub is_vip: Option<bool>,
    /// Display name supplied by 115, distinct from Vane's account alias.
    pub nickname: Option<String>,
    /// Upstream membership label, without inferring a tier from expiry.
    pub vip_label: Option<String>,
    /// Unix seconds; zero means no paid membership.
    pub vip_expires_at: Option<u64>,
    /// Real-time disk usage, in bytes when reported.
    pub total_bytes: Option<u64>,
    /// Used disk space.
    pub used_bytes: Option<u64>,
    /// Remaining disk space.
    pub remaining_bytes: Option<u64>,
}

/// Classification shared by every driver so `vane-cloud` can run one
/// deterministic state machine (architecture.md §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// Access token invalid/expired/revoked → refresh under lock and replay once.
    AuthExpired,
    /// Refresh token dead or authorization revoked → mark `REAUTH_REQUIRED`.
    ReauthRequired,
    /// Refresh throttled → re-read `token_version`, then cool down if unchanged.
    RefreshThrottled,
    /// Refresh failed transiently → bounded retry.
    RefreshFailed,
    /// The configured 115 app is invalid/expired/unapproved → operator action.
    AppMisconfigured,
    /// HTTP 429 / frequency control → pause and cool down.
    RateLimited,
    /// Transient server-side anomaly → bounded retry with backoff.
    Retryable,
    /// Request is wrong (parameters, unknown code) → do not retry.
    Permanent,
}

/// Driver failure with the upstream code attached for the state machine.
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("cloud request admission unavailable")]
    AdmissionDenied,
    /// Upstream returned a recognised or unrecognised error code.
    #[error("open115 error {code}: {message}")]
    Upstream {
        /// Wire code (`errno ?? code`).
        code: u64,
        /// Upstream message.
        message: String,
        /// Classification.
        kind: ErrorKind,
    },
    /// Response could not be understood.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// Transport failure.
    #[error("transport error: {0}")]
    Transport(String),
}

impl DriverError {
    /// Classification of this error for the state machine.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Upstream { kind, .. } => *kind,
            Self::AdmissionDenied | Self::Protocol(_) | Self::Transport(_) => ErrorKind::Retryable,
        }
    }
}

/// A netdisk adapter. Implementations are stateless beyond configuration; the
/// caller supplies a fresh `Credentials` per call and handles refresh itself.
#[async_trait]
pub trait StorageDriver: Send + Sync {
    /// Driver family.
    fn kind(&self) -> DriverKind;
    /// Static capabilities.
    fn capabilities(&self) -> DriverCapabilities;
    /// Read by the exact current object ID. Unsupported/ambiguous negatives are
    /// unknown; auth and cooldown failures use the normal typed error path.
    async fn object_presence(
        &self,
        creds: &Credentials,
        file_id: &FileId,
    ) -> Result<ObjectPresence, DriverError> {
        let _ = (creds, file_id);
        Ok(ObjectPresence::Unknown)
    }
    /// One page of `dir_id`, starting at `offset` with at most `limit` entries.
    async fn list_dir(
        &self,
        creds: &Credentials,
        dir_id: &FileId,
        offset: u64,
        limit: u64,
    ) -> Result<ListPage, DriverError>;
    /// A listing and its own ancestor chain from the same response, when supplied.
    /// Empty means the caller must resolve the directory separately.
    async fn list_dir_with_path(
        &self,
        creds: &Credentials,
        dir_id: &FileId,
        offset: u64,
        limit: u64,
    ) -> Result<(ListPage, Vec<PathNode>), DriverError> {
        Ok((
            self.list_dir(creds, dir_id, offset, limit).await?,
            Vec::new(),
        ))
    }
    /// Download link for `play_key`, bound to `user_agent` byte-for-byte.
    async fn download_url(
        &self,
        creds: &Credentials,
        play_key: &PlayKey,
        user_agent: &str,
    ) -> Result<DownloadLink, DriverError>;
    /// Files under `root` whose content hash equals `sha1`, with explicit
    /// coverage. Reaching `limit` or discarding a row must not prove absence.
    async fn search_by_sha1(
        &self,
        creds: &Credentials,
        sha1: &Sha1Hex,
        root: &FileId,
        limit: u64,
    ) -> Result<SearchResult, DriverError>;
    /// Stateless token refresh (`/open/refreshToken`).
    async fn refresh(&self, refresh_token: &SecretString) -> Result<RefreshedTokens, DriverError>;
    /// Identity probe.
    async fn probe(&self, creds: &Credentials) -> Result<UserInfo, DriverError>;

    /// One page of the **flat reverse-chronological** listing under `dir_id`
    /// (architecture.md §6.1, P2-0.2): every file of the whole subtree, newest
    /// `user_utime` first, no directories, parents identified by `parent_id`
    /// only. Supports the incremental sync; unsupported drivers answer
    /// `Protocol` and report `flat_recent_listing: false`.
    async fn list_flat_recent(
        &self,
        creds: &Credentials,
        dir_id: &FileId,
        offset: u64,
        limit: u64,
    ) -> Result<ListPage, DriverError> {
        let _ = (creds, dir_id, offset, limit);
        Err(DriverError::Protocol(
            "flat reverse-chronological listing is not supported by this driver".into(),
        ))
    }

    /// The ancestor chain of `dir_id` (root first), as the netdisk reports it
    /// for a listing of that directory — one call, independent of depth
    /// (O(1) parent lookup for the incremental sync). Unsupported drivers
    /// answer `Protocol` and report `ancestor_chain: false`.
    async fn dir_ancestors(
        &self,
        creds: &Credentials,
        dir_id: &FileId,
    ) -> Result<Vec<PathNode>, DriverError> {
        let _ = (creds, dir_id);
        Err(DriverError::Protocol(
            "ancestor-chain queries are not supported by this driver".into(),
        ))
    }
}

/// Registry of drivers by [`DriverKind`].
#[derive(Clone, Default)]
pub struct DriverRegistry {
    drivers: HashMap<DriverKind, Arc<dyn StorageDriver>>,
}

impl std::fmt::Debug for DriverRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.drivers.keys()).finish()
    }
}

impl DriverRegistry {
    /// Empty registry.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Register (or replace) a driver.
    pub fn register(&mut self, driver: Arc<dyn StorageDriver>) {
        self.drivers.insert(driver.kind(), driver);
    }

    /// Look a driver up by kind.
    #[must_use]
    pub fn get(&self, kind: DriverKind) -> Option<Arc<dyn StorageDriver>> {
        self.drivers.get(&kind).cloned()
    }

    /// Kinds currently registered.
    #[must_use]
    pub fn kinds(&self) -> Vec<DriverKind> {
        let mut v: Vec<DriverKind> = self.drivers.keys().copied().collect();
        v.sort_unstable();
        v
    }
}
