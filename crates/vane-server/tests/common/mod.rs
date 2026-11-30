//! Shared mocks for the `vane-server` state-machine tests (test-only).
#![cfg(test)]
#![allow(dead_code)]

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering::SeqCst},
    },
    time::Duration,
};

use async_trait::async_trait;
use time::OffsetDateTime;
use vane_core::{
    credentials::{CredentialStore, CredentialStoreError, Credentials, StoredCredentials},
    entity::RateLimits,
    enums::{AccountStatus, DriverKind, IpScope},
    ids::{AccountId, PlayKey, TaskId},
    secret::SecretString,
};
use vane_db::rows::ResolveHit;
use vane_drivers::{
    DownloadLink, DriverCapabilities, DriverError, ErrorKind, FileEntry, ListPage, RefreshedTokens,
    StorageDriver, UserInfo,
};
use vane_server::{AccountDirectory, AccountInfo, ManagedLookup, Result, ServerError};

pub fn ts(secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(secs).unwrap()
}

pub fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

pub fn creds(access: &str, refresh: &str, expires_in_secs: i64) -> Credentials {
    Credentials::new(
        SecretString::new(access),
        SecretString::new(refresh),
        now() + time::Duration::seconds(expires_in_secs),
        ts(1_900_000_000),
    )
    .unwrap()
}

/// In-memory CAS credential store with failure injection.
pub struct MemoryStore {
    pub inner: Mutex<Option<StoredCredentials>>,
    pub loads: AtomicU32,
    pub stores: AtomicU32,
    /// Fail the next `n` persist calls with a backend error.
    pub fail_next_stores: AtomicU32,
    /// While `true`, `store_refreshed` always fails (exhausts retries).
    pub always_fail: Mutex<bool>,
}

impl MemoryStore {
    pub fn arc(c: Credentials) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Some(StoredCredentials::new(c, 1).unwrap())),
            loads: AtomicU32::new(0),
            stores: AtomicU32::new(0),
            fail_next_stores: AtomicU32::new(0),
            always_fail: Mutex::new(false),
        })
    }
    pub fn current(&self) -> StoredCredentials {
        self.inner.lock().unwrap().clone().unwrap()
    }
    /// Simulate another process refreshing first.
    pub fn external_refresh(&self, c: Credentials) {
        let mut g = self.inner.lock().unwrap();
        let cur = g.as_mut().unwrap();
        cur.token_version += 1;
        cur.credentials = c;
    }
}

#[async_trait]
impl CredentialStore for MemoryStore {
    async fn load(
        &self,
        _id: AccountId,
    ) -> std::result::Result<StoredCredentials, CredentialStoreError> {
        self.loads.fetch_add(1, SeqCst);
        self.inner
            .lock()
            .unwrap()
            .clone()
            .ok_or(CredentialStoreError::NotFound(AccountId::generate()))
    }
    async fn store_refreshed(
        &self,
        id: AccountId,
        expected_version: u64,
        c: &Credentials,
    ) -> std::result::Result<(), CredentialStoreError> {
        self.stores.fetch_add(1, SeqCst);
        let blip = *self.always_fail.lock().unwrap()
            || self
                .fail_next_stores
                .fetch_update(SeqCst, SeqCst, |n| if n > 0 { Some(n - 1) } else { None })
                .is_ok();
        if blip {
            return Err(CredentialStoreError::Backend(Box::new(
                std::io::Error::other("db blip"),
            )));
        }
        let mut g = self.inner.lock().unwrap();
        let cur = g.as_mut().ok_or(CredentialStoreError::NotFound(id))?;
        if cur.token_version != expected_version {
            return Err(CredentialStoreError::VersionConflict {
                account_id: id,
                expected_version,
            });
        }
        cur.token_version += 1;
        cur.credentials = c.clone();
        Ok(())
    }
}

/// Recording account directory.
#[derive(Default)]
pub struct MockDirectory {
    pub accounts: Mutex<Vec<AccountInfo>>,
    pub refresh_cooldown: Mutex<Option<OffsetDateTime>>,
    pub sync_cooldown: Mutex<Option<OffsetDateTime>>,
    pub statuses: Mutex<Vec<AccountStatus>>,
}

impl MockDirectory {
    pub fn arc(accounts: Vec<AccountInfo>) -> Arc<Self> {
        Arc::new(Self {
            accounts: Mutex::new(accounts),
            ..Self::default()
        })
    }
    pub fn active(id: AccountId) -> AccountInfo {
        AccountInfo {
            id,
            driver_kind: DriverKind::Open115,
            status: AccountStatus::Active,
            limits: RateLimits::new(100.0, 100.0).unwrap(),
            ip_scope: IpScope::Global,
        }
    }
    pub fn status_recorded(&self, s: AccountStatus) -> bool {
        self.statuses.lock().unwrap().contains(&s)
    }
}

#[async_trait]
impl AccountDirectory for MockDirectory {
    async fn info(&self, id: AccountId) -> Result<AccountInfo> {
        self.accounts
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .ok_or_else(|| ServerError::Inconsistent(format!("account {id} missing")))
    }
    async fn set_status(&self, id: AccountId, status: AccountStatus) -> Result<()> {
        self.statuses.lock().unwrap().push(status);
        if let Some(a) = self
            .accounts
            .lock()
            .unwrap()
            .iter_mut()
            .find(|a| a.id == id)
        {
            a.status = status;
        }
        Ok(())
    }
    async fn refresh_cooldown_until(&self, _id: AccountId) -> Result<Option<OffsetDateTime>> {
        Ok(*self.refresh_cooldown.lock().unwrap())
    }
    async fn set_refresh_cooldown(
        &self,
        _id: AccountId,
        until: Option<OffsetDateTime>,
    ) -> Result<()> {
        *self.refresh_cooldown.lock().unwrap() = until;
        Ok(())
    }
    async fn set_sync_cooldown(&self, _id: AccountId, until: Option<OffsetDateTime>) -> Result<()> {
        *self.sync_cooldown.lock().unwrap() = until;
        Ok(())
    }
}

/// Scripted `download_url` answer.
#[derive(Clone)]
pub enum Download {
    /// A CDN URL; `expires_in_secs` is relative to now (`None` = no expiry).
    Ok {
        url: &'static str,
        expires_in_secs: Option<i64>,
    },
    /// A classified upstream error.
    Err(DriverErrorKind),
    /// Sleep, then answer with the inner step.
    Delay(Duration, Box<Download>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriverErrorKind {
    AuthExpired,
    RefreshThrottled,
    ReauthRequired,
    AppMisconfigured,
    RateLimited,
    Retryable,
    RefreshFailed,
    Permanent,
}

impl From<DriverErrorKind> for DriverError {
    fn from(k: DriverErrorKind) -> Self {
        use DriverErrorKind as K;
        let (code, kind, message) = match k {
            K::AuthExpired => (40140125, ErrorKind::AuthExpired, "access_token 无效"),
            K::RefreshThrottled => (40140117, ErrorKind::RefreshThrottled, "刷新过于频繁"),
            K::ReauthRequired => (40140116, ErrorKind::ReauthRequired, "refresh_token 无效"),
            K::AppMisconfigured => (40140118, ErrorKind::AppMisconfigured, "开发者证件已过期"),
            K::RateLimited => (429, ErrorKind::RateLimited, "请求过于频繁"),
            K::Retryable => (40110000, ErrorKind::Retryable, "请求异常需要重试"),
            K::RefreshFailed => (40140121, ErrorKind::RefreshFailed, "刷新失败"),
            K::Permanent => (990002, ErrorKind::Permanent, "参数错误"),
        };
        DriverError::Upstream {
            code,
            message: message.into(),
            kind,
        }
    }
}

/// Scripted driver for `download_url` / `refresh`.
#[derive(Default)]
pub struct MockDriver {
    pub downloads: Mutex<VecDeque<Download>>,
    pub default_download: Mutex<Option<Download>>,
    pub refreshes: Mutex<VecDeque<std::result::Result<RefreshedTokens, DriverError>>>,
    pub download_calls: Mutex<Vec<String>>,
    pub refresh_calls: Mutex<Vec<String>>,
    /// Runs inside `refresh` before the scripted answer is produced.
    pub on_refresh: Mutex<Option<Box<dyn Fn() + Send>>>,
}

pub fn tokens(access: &str, refresh: &str) -> RefreshedTokens {
    RefreshedTokens {
        access_token: SecretString::new(access),
        refresh_token: SecretString::new(refresh),
        expires_in: 7200,
    }
}

impl MockDriver {
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }
    pub fn queue_download(&self, d: Download) {
        self.downloads.lock().unwrap().push_back(d);
    }
    pub fn default_download(&self, url: &'static str, expires_in_secs: Option<i64>) {
        *self.default_download.lock().unwrap() = Some(Download::Ok {
            url,
            expires_in_secs,
        });
    }
    pub fn queue_refresh(&self, r: std::result::Result<RefreshedTokens, DriverError>) {
        self.refreshes.lock().unwrap().push_back(r);
    }
    pub fn download_calls(&self) -> Vec<String> {
        self.download_calls.lock().unwrap().clone()
    }
    pub fn refresh_calls(&self) -> usize {
        self.refresh_calls.lock().unwrap().len()
    }
    pub fn on_refresh(&self, f: impl Fn() + Send + 'static) {
        *self.on_refresh.lock().unwrap() = Some(Box::new(f));
    }
    pub fn clear_on_refresh(&self) {
        *self.on_refresh.lock().unwrap() = None;
    }
}

#[async_trait]
impl StorageDriver for MockDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Open115
    }
    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            paginated_listing: true,
            download_url_ua_bound: true,
            search_by_sha1: true,
            pick_code_is_play_key: true,
        }
    }
    async fn list_dir(
        &self,
        _c: &Credentials,
        _d: &vane_core::ids::FileId,
        _o: u64,
        _l: u64,
    ) -> std::result::Result<ListPage, DriverError> {
        Ok(ListPage {
            entries: vec![],
            next_offset: None,
            total_count: Some(0),
        })
    }
    async fn download_url(
        &self,
        _c: &Credentials,
        play_key: &PlayKey,
        ua: &str,
    ) -> std::result::Result<DownloadLink, DriverError> {
        self.download_calls
            .lock()
            .unwrap()
            .push(format!("{}|{}", play_key.as_str(), ua));
        let next = self
            .downloads
            .lock()
            .unwrap()
            .pop_front()
            .or_else(|| self.default_download.lock().unwrap().clone())
            .unwrap_or(Download::Ok {
                url: "http://cdn.test/default",
                expires_in_secs: Some(7200),
            });
        resolve_download(next).await
    }
    async fn search_by_sha1(
        &self,
        _c: &Credentials,
        _s: &vane_core::ids::Sha1Hex,
        _r: &vane_core::ids::FileId,
        _l: u64,
    ) -> std::result::Result<Vec<FileEntry>, DriverError> {
        Ok(vec![])
    }
    async fn refresh(
        &self,
        refresh_token: &SecretString,
    ) -> std::result::Result<RefreshedTokens, DriverError> {
        self.refresh_calls
            .lock()
            .unwrap()
            .push(refresh_token.expose().to_owned());
        if let Some(hook) = self.on_refresh.lock().unwrap().as_ref() {
            hook();
        }
        self.refreshes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                Err(DriverError::Upstream {
                    code: 990009,
                    message: format!("no scripted refresh for {}", refresh_token.expose()),
                    kind: ErrorKind::Permanent,
                })
            })
    }
    async fn probe(&self, _c: &Credentials) -> std::result::Result<UserInfo, DriverError> {
        Err(DriverError::Protocol("not used".into()))
    }
}

async fn resolve_download(mut d: Download) -> std::result::Result<DownloadLink, DriverError> {
    loop {
        d = match d {
            Download::Ok {
                url,
                expires_in_secs,
            } => {
                return Ok(DownloadLink {
                    url: url.to_owned(),
                    expires_at: expires_in_secs.map(|s| now() + time::Duration::seconds(s)),
                    file_name: "x.mkv".into(),
                    size_bytes: 1,
                });
            }
            Download::Err(k) => return Err(k.into()),
            Download::Delay(delay, inner) => {
                tokio::time::sleep(delay).await;
                *inner
            }
        };
    }
}

/// Boxed future of a guarded call used by the tests.
pub type Fut = std::pin::Pin<
    Box<
        dyn std::future::Future<Output = std::result::Result<String, vane_drivers::DriverError>>
            + Send,
    >,
>;

/// `op` answers the current access token, or fails with `kind` while it still
/// equals `stale`.
pub fn fail_while(stale: &'static str, kind: DriverErrorKind) -> impl Fn(Credentials) -> Fut {
    move |c: Credentials| {
        let fail = c.access_token().expose() == stale;
        Box::pin(async move {
            if fail {
                Err(kind.into())
            } else {
                Ok(c.access_token().expose().to_owned())
            }
        })
    }
}

pub fn ok_op() -> impl Fn(Credentials) -> Fut {
    move |c: Credentials| Box::pin(async move { Ok(c.access_token().expose().to_owned()) })
}

/// Lookup answering from a per-play-key table.
#[derive(Default)]
pub struct MockLookup {
    pub hits: Mutex<Vec<(String, ResolveHit)>>,
    pub calls: AtomicU32,
}

impl MockLookup {
    pub fn arc() -> Arc<Self> {
        Arc::new(Self::default())
    }
    pub fn add(&self, play_key: &str, account: AccountId, task: TaskId) {
        self.hits.lock().unwrap().push((
            play_key.to_owned(),
            ResolveHit {
                id: uuid::Uuid::now_v7(),
                account_id: account.as_uuid(),
                task_id: task.as_uuid(),
                file_category: "VIDEO".into(),
                size_bytes: 1,
            },
        ));
    }
}

#[async_trait]
impl ManagedLookup for MockLookup {
    async fn resolve(
        &self,
        _driver: DriverKind,
        play_key: &PlayKey,
        allowed: Option<&[TaskId]>,
    ) -> Result<Vec<ResolveHit>> {
        self.calls.fetch_add(1, SeqCst);
        Ok(self
            .hits
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| k == play_key.as_str())
            .map(|(_, h)| h.clone())
            .filter(|h| allowed.is_none_or(|a| a.iter().any(|t| t.as_uuid() == h.task_id)))
            .collect())
    }
}
