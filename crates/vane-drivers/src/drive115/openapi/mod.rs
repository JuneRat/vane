//! `drive115::openapi` — 115 Open Platform adapter (architecture.md §5).
//!
//! Wire facts verified in Wave 0:
//! * auth → `passportapi.115.com`, QR status → `qrcodeapi.115.com`, files → `proapi.115.com`;
//! * device flow is three steps with a long-poll status endpoint; `qrcode` is content;
//! * error bodies use `errno` (auth) or `code` (files) and `state` is numeric or boolean;
//! * listings use abbreviated, string-typed fields; `downurl` is a POST keyed by `file_id`
//!   whose URL carries the expiry in `t` and is bound to the request `User-Agent`.

mod api;
mod auth;
pub mod error;
mod http;
pub mod model;
pub mod offline;
pub mod offline_tasks;
pub mod organizer_write;

use std::sync::Arc;

use async_trait::async_trait;
use vane_cloud::credentials::Credentials;
use vane_core::{
    enums::DriverKind,
    ids::{FileId, PlayKey, Sha1Hex},
    secret::SecretString,
};

use crate::{
    DownloadLink, DriverCapabilities, DriverError, ListPage, RefreshedTokens, SearchResult,
    StorageDriver, UserInfo,
};

pub use auth::{DeviceCode, Pkce, PollStatus, TokenSet};
pub use http::Open115Bases;
pub use vane_cloud::driver::PathNode;

/// Default page size for directory listings (Wave 0: official default 32; ~7000 is
/// the community-safe ceiling — 1000 keeps latency and payload modest).
pub const DEFAULT_PAGE_SIZE: u64 = 1000;

/// Largest page the flat listing honours: the server clamps `limit` to this
/// value (P2-0.2 asked for 5000 and received 1150).
pub const FLAT_LIST_MAX_LIMIT: u64 = 1150;

async fn measured<T>(
    op: &'static str,
    call: impl Future<Output = Result<T, DriverError>>,
) -> Result<T, DriverError> {
    let start = std::time::Instant::now();
    let result = call.await;
    let outcome = match &result {
        Ok(_) => "ok",
        Err(e) => {
            let kind = match e {
                DriverError::AdmissionDenied => "AdmissionDenied",
                DriverError::Protocol(_) => "Protocol",
                DriverError::Transport(_) => "Transport",
                DriverError::Upstream { kind, .. } => match kind {
                    crate::ErrorKind::AuthExpired => "AuthExpired",
                    crate::ErrorKind::ReauthRequired => "ReauthRequired",
                    crate::ErrorKind::RefreshThrottled => "RefreshThrottled",
                    crate::ErrorKind::RefreshFailed => "RefreshFailed",
                    crate::ErrorKind::AppMisconfigured => "AppMisconfigured",
                    crate::ErrorKind::RateLimited => "RateLimited",
                    crate::ErrorKind::Retryable => "Retryable",
                    crate::ErrorKind::Permanent => "Permanent",
                },
            };
            let code = match e {
                DriverError::Upstream { code, .. } => match code {
                    429 => "429",
                    40110000 => "40110000",
                    40140106 => "40140106",
                    40140107 => "40140107",
                    40140108 => "40140108",
                    40140109 => "40140109",
                    40140110 => "40140110",
                    40140116 => "40140116",
                    40140117 => "40140117",
                    40140118 => "40140118",
                    40140119 => "40140119",
                    40140120 => "40140120",
                    40140121 => "40140121",
                    40140122 => "40140122",
                    40140125 => "40140125",
                    40140126 => "40140126",
                    40140137 => "40140137",
                    _ => "other",
                },
                _ => "none",
            };
            vane_core::metrics::driver_error("115", op, kind, code);
            kind
        }
    };
    vane_core::metrics::driver_duration(start.elapsed().as_secs_f64(), "115", op, outcome);
    result
}

/// The 115 Open Platform driver.
pub struct Open115Driver {
    http: http::HttpClient,
    page_size: u64,
}

impl std::fmt::Debug for Open115Driver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Open115Driver")
            .field("page_size", &self.page_size)
            .finish_non_exhaustive()
    }
}

impl Open115Driver {
    pub fn set_traffic(&self, traffic: Arc<crate::traffic::Traffic>) {
        self.http.traffic.install(traffic);
    }

    /// Stateless typed transport; callers must use shared mutation admission and verify facts.
    pub async fn organizer_write(
        &self,
        creds: &Credentials,
        request: &organizer_write::OrganizerWrite,
    ) -> Result<organizer_write::WriteReceipt, DriverError> {
        measured(
            "organizer_write",
            organizer_write::send(&self.http, creds, request, || async { Ok(()) }),
        )
        .await
    }
    /// Revalidate business admission after all wire waits, before any bytes are sent.
    pub async fn organizer_write_checked<F, Fut>(
        &self,
        creds: &Credentials,
        request: &organizer_write::OrganizerWrite,
        check: F,
    ) -> Result<organizer_write::WriteReceipt, DriverError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(), DriverError>>,
    {
        measured(
            "organizer_write",
            organizer_write::send(&self.http, creds, request, check),
        )
        .await
    }
    /// Offline test harness eligibility. Numeric loopback hosts only; no DNS or redirects.
    #[cfg(feature = "test-hooks")]
    pub fn has_loopback_test_bases(&self) -> bool {
        [
            &self.http.bases.auth,
            &self.http.bases.poll,
            &self.http.bases.api,
        ]
        .iter()
        .all(|base| {
            url::Url::parse(base).is_ok_and(|u| {
                u.scheme() == "http"
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.query().is_none()
                    && u.fragment().is_none()
                    && matches!(u.path(), "" | "/")
                    && matches!(u.host(),Some(url::Host::Ipv4(ip)) if ip.is_loopback())
            })
        })
    }

    /// Production driver against the official hosts.
    pub fn new() -> Result<Self, DriverError> {
        let driver = Self::with_bases(Open115Bases::production(), DEFAULT_PAGE_SIZE)?;
        driver.set_traffic(crate::traffic::Traffic::new(Default::default()));
        Ok(driver)
    }

    /// Driver against explicit base URLs (tests point every base at wiremock).
    /// Fails only if the HTTP client cannot be built.
    pub fn with_bases(bases: Open115Bases, page_size: u64) -> Result<Self, DriverError> {
        Ok(Self {
            http: http::HttpClient::new(bases)?,
            page_size: page_size.max(1),
        })
    }

    /// Page size used by [`StorageDriver::list_dir`] when `limit` is larger.
    #[must_use]
    pub fn page_size(&self) -> u64 {
        self.page_size
    }

    /// Shared handle for the registry.
    #[must_use]
    pub fn shared(self) -> Arc<dyn StorageDriver> {
        Arc::new(self)
    }

    // ---- Device-code authorization (architecture.md §5.1) ---------------------

    /// Step 1: start the OAuth 2.0 + PKCE device flow for `app_id`. Returns the
    /// PKCE pair (keep for step 3) and the device code whose `qrcode` field is
    /// QR *content* the caller must render itself.
    pub async fn start_device_auth(&self, app_id: u64) -> Result<(Pkce, DeviceCode), DriverError> {
        measured(
            "start_device_auth",
            auth::start_device_auth(&self.http, app_id),
        )
        .await
    }

    /// Step 2: one long-poll of the QR status. Vane runs this from a background
    /// task and exposes its own session state to clients.
    pub async fn poll_device(&self, code: &DeviceCode) -> Result<PollStatus, DriverError> {
        measured("poll", auth::poll(&self.http, code)).await
    }

    /// Step 3: exchange a confirmed device code for tokens. The refresh token
    /// is valid for one year from this moment and refreshes never extend it.
    pub async fn exchange_device_token(
        &self,
        code: &DeviceCode,
        pkce: &Pkce,
    ) -> Result<TokenSet, DriverError> {
        measured("exchange", auth::exchange(&self.http, code, pkce)).await
    }
}

#[async_trait]
impl crate::downloads::CloudDownloads for Open115Driver {
    /// Read the authorized user's cloud download allowance using OpenAPI only.
    async fn offline_quota(
        &self,
        creds: &Credentials,
    ) -> Result<offline::OfflineQuota, DriverError> {
        measured("offline_quota", offline::quota(&self.http, creds)).await
    }

    /// Read one page of the authorized user's cloud downloads.
    async fn offline_tasks(
        &self,
        creds: &Credentials,
        page: u32,
    ) -> Result<offline_tasks::OfflineTaskPage, DriverError> {
        measured(
            "offline_tasks",
            offline_tasks::list(&self.http, creds, page),
        )
        .await
    }

    /// Add validated links. Partial failures are returned individually.
    async fn offline_add(
        &self,
        creds: &Credentials,
        links: &offline_tasks::OfflineLinks,
    ) -> Result<Vec<offline_tasks::OfflineAddResult>, DriverError> {
        measured("offline_add", offline_tasks::add(&self.http, creds, links)).await
    }

    /// Remove a task record, retaining its netdisk source files.
    async fn offline_delete(
        &self,
        creds: &Credentials,
        hash: &vane_core::ids::OfflineTaskHash,
    ) -> Result<(), DriverError> {
        measured(
            "offline_delete",
            offline_tasks::delete(&self.http, creds, hash),
        )
        .await
    }

    /// Clear completed or failed records, retaining their source files.
    async fn offline_clear(
        &self,
        creds: &Credentials,
        scope: vane_cloud::enums::OfflineClearScope,
    ) -> Result<(), DriverError> {
        measured(
            "offline_clear",
            offline_tasks::clear(&self.http, creds, scope),
        )
        .await
    }

    fn rejection(&self, code: u64) -> Option<&'static str> {
        match code {
            91006 => Some("115 存储空间不足"),
            1000011 => Some("一次最多添加 115 个链接"),
            1000012 => Some("115 云下载配额已用完"),
            990002 => Some("链接、目录或任务参数无效"),
            980004 => Some("115 操作失败，请稍后核对任务列表"),
            _ => None,
        }
    }
}

#[async_trait]
impl StorageDriver for Open115Driver {
    fn kind(&self) -> DriverKind {
        DriverKind::Open115
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            paginated_listing: true,
            download_url_ua_bound: true,
            search_by_sha1: true,
            flat_recent_listing: true,
            ancestor_chain: true,
        }
    }

    async fn list_dir(
        &self,
        creds: &Credentials,
        dir_id: &FileId,
        offset: u64,
        limit: u64,
    ) -> Result<ListPage, DriverError> {
        Ok(self
            .list_dir_with_path(creds, dir_id, offset, limit)
            .await?
            .0)
    }
    async fn list_dir_with_path(
        &self,
        creds: &Credentials,
        dir_id: &FileId,
        offset: u64,
        limit: u64,
    ) -> Result<(ListPage, Vec<crate::PathNode>), DriverError> {
        let limit = limit.clamp(1, self.page_size);
        measured(
            "list_dir",
            api::list_dir_with_path(&self.http, creds, dir_id, offset, limit),
        )
        .await
    }

    async fn object_presence(
        &self,
        creds: &Credentials,
        file_id: &FileId,
    ) -> Result<crate::ObjectPresence, DriverError> {
        measured(
            "object_presence",
            api::object_presence(&self.http, creds, file_id),
        )
        .await
    }

    async fn list_flat_recent(
        &self,
        creds: &Credentials,
        dir_id: &FileId,
        offset: u64,
        limit: u64,
    ) -> Result<ListPage, DriverError> {
        let limit = limit.clamp(1, FLAT_LIST_MAX_LIMIT);
        measured(
            "list_flat_recent",
            api::list_flat_recent(&self.http, creds, dir_id, offset, limit),
        )
        .await
    }

    async fn dir_ancestors(
        &self,
        creds: &Credentials,
        dir_id: &FileId,
    ) -> Result<Vec<PathNode>, DriverError> {
        measured(
            "dir_ancestors",
            api::dir_ancestors(&self.http, creds, dir_id),
        )
        .await
    }

    async fn download_url(
        &self,
        creds: &Credentials,
        play_key: &PlayKey,
        user_agent: &str,
    ) -> Result<DownloadLink, DriverError> {
        measured(
            "download_url",
            api::download_url(&self.http, creds, play_key, user_agent),
        )
        .await
    }

    async fn search_by_sha1(
        &self,
        creds: &Credentials,
        sha1: &Sha1Hex,
        root: &FileId,
        limit: u64,
    ) -> Result<SearchResult, DriverError> {
        measured(
            "search_by_sha1",
            api::search_by_sha1(&self.http, creds, sha1, root, limit.clamp(1, 1000)),
        )
        .await
    }

    async fn refresh(&self, refresh_token: &SecretString) -> Result<RefreshedTokens, DriverError> {
        measured("refresh", auth::refresh(&self.http, refresh_token)).await
    }

    async fn probe(&self, creds: &Credentials) -> Result<UserInfo, DriverError> {
        measured("probe", api::probe(&self.http, creds)).await
    }
}
