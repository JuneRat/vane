#![cfg(test)]
#![allow(dead_code)]
//! Shared mocks for the `vane-server` state-machine tests (test-only).
use vane_cloud::enums::{AccountStatus, IpScope};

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
use vane_cloud::{
    account::RateLimits,
    credentials::{CredentialStore, CredentialStoreError, Credentials, StoredCredentials},
};
use vane_core::{
    enums::DriverKind,
    ids::{AccountId, PlayKey, TaskId},
    secret::SecretString,
};
use vane_db::rows::ResolveHit;
use vane_drivers::{
    DownloadLink, DriverCapabilities, DriverError, ErrorKind, FileEntry, ListPage, RefreshedTokens,
    SearchResult, StorageDriver, UserInfo,
};
use vane_server::{AccountDirectory, AccountFacts, AccountInfo, ManagedLookup, Result};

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
    /// Fail the next `n` load calls with a backend error.
    pub fail_next_loads: AtomicU32,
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
            fail_next_loads: AtomicU32::new(0),
            always_fail: Mutex::new(false),
        })
    }
    pub fn set_version(&self, version: u64) {
        let mut slot = self.inner.lock().unwrap();
        let current = slot.as_mut().unwrap();
        *current = StoredCredentials::new(current.credentials().clone(), version).unwrap();
    }
    pub fn current(&self) -> StoredCredentials {
        self.inner.lock().unwrap().clone().unwrap()
    }
    /// Simulate another process refreshing first.
    pub fn external_refresh(&self, c: Credentials) {
        let mut g = self.inner.lock().unwrap();
        let cur = g.as_mut().unwrap();
        *cur = StoredCredentials::new(c, cur.token_version() + 1).unwrap();
    }
}

#[async_trait]
impl CredentialStore for MemoryStore {
    async fn load(
        &self,
        _id: AccountId,
    ) -> std::result::Result<StoredCredentials, CredentialStoreError> {
        self.loads.fetch_add(1, SeqCst);
        if self
            .fail_next_loads
            .fetch_update(SeqCst, SeqCst, |n| if n > 0 { Some(n - 1) } else { None })
            .is_ok()
        {
            return Err(CredentialStoreError::Backend(Box::new(
                std::io::Error::other("db blip on read"),
            )));
        }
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
        if cur.token_version() != expected_version {
            return Err(CredentialStoreError::VersionConflict {
                account_id: id,
                expected_version,
            });
        }
        *cur = StoredCredentials::new(c.clone(), cur.token_version() + 1)?;
        Ok(())
    }
}

/// Recording account directory.
#[derive(Default)]
pub struct MockDirectory {
    pub accounts: Mutex<Vec<AccountInfo>>,
    pub refresh_cooldown: Mutex<Option<OffsetDateTime>>,
    pub sync_cooldown: Mutex<Option<OffsetDateTime>>,
    pub playback_cooldown: Mutex<Option<OffsetDateTime>>,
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
        AccountInfo::from_facts(AccountFacts {
            id,
            driver_kind: DriverKind::Open115,
            status: AccountStatus::Active,
            limits: RateLimits::new(100.0, 100.0).unwrap(),
            quota_revision: vane_cloud::quota::PolicyRevision::INITIAL,
            ip_scope: IpScope::Global,
            sync_cooldown_until: None,
            playback_cooldown_until: None,
        })
    }
    pub fn status_recorded(&self, s: AccountStatus) -> bool {
        self.statuses.lock().unwrap().contains(&s)
    }
}

#[async_trait]
impl AccountDirectory for MockDirectory {
    async fn info(&self, id: AccountId) -> vane_cloud::account::AccountResult<AccountInfo> {
        self.accounts
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.id() == id)
            .cloned()
            .ok_or(vane_cloud::account::AccountError::Missing)
    }
    async fn set_status(
        &self,
        id: AccountId,
        status: AccountStatus,
    ) -> vane_cloud::account::AccountResult<()> {
        self.statuses.lock().unwrap().push(status);
        if let Some(a) = self
            .accounts
            .lock()
            .unwrap()
            .iter_mut()
            .find(|a| a.id() == id)
        {
            *a = a.clone().with_status(status);
        }
        Ok(())
    }
    async fn refresh_cooldown_until(
        &self,
        _id: AccountId,
    ) -> vane_cloud::account::AccountResult<Option<OffsetDateTime>> {
        Ok(*self.refresh_cooldown.lock().unwrap())
    }
    async fn extend_refresh_refusal(
        &self,
        _id: AccountId,
        refresh_until: OffsetDateTime,
        sync_until: OffsetDateTime,
    ) -> vane_cloud::account::AccountResult<()> {
        let mut refresh = self.refresh_cooldown.lock().unwrap();
        let mut sync = self.sync_cooldown.lock().unwrap();
        *refresh = Some(refresh.map_or(refresh_until, |u| u.max(refresh_until)));
        *sync = Some(sync.map_or(sync_until, |u| u.max(sync_until)));
        Ok(())
    }
    async fn extend_sync_cooldown(
        &self,
        _id: AccountId,
        until: OffsetDateTime,
    ) -> vane_cloud::account::AccountResult<()> {
        let mut current = self.sync_cooldown.lock().unwrap();
        *current = Some(current.map_or(until, |u| u.max(until)));
        Ok(())
    }
    async fn extend_playback_cooldown(
        &self,
        _id: AccountId,
        until: OffsetDateTime,
    ) -> vane_cloud::account::AccountResult<()> {
        let mut current = self.playback_cooldown.lock().unwrap();
        *current = Some(current.map_or(until, |u| u.max(until)));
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
    /// Wait for an explicit release, for deterministic revocation interleavings.
    Gate(Arc<tokio::sync::Semaphore>, Box<Download>),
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

/// A scripted `path[]` chain: `(cid, name)` from the account root down.
pub type Chain = Vec<(String, String)>;

/// Scripted driver for `download_url` / `refresh`.
#[derive(Default)]
pub struct MockDriver {
    pub downloads: Mutex<VecDeque<Download>>,
    pub default_download: Mutex<Option<Download>>,
    pub refreshes: Mutex<VecDeque<std::result::Result<RefreshedTokens, DriverError>>>,
    pub download_calls: Mutex<Vec<String>>,
    pub refresh_calls: Mutex<Vec<String>>,
    pub refresh_delay: Mutex<Duration>,
    pub refresh_release: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    /// Runs inside `refresh` before the scripted answer is produced.
    pub on_refresh: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// Optional listing behaviour (root-only tree); `None` lists empty.
    pub listing: Mutex<Option<Listing>>,
    pub listing_errors: Mutex<VecDeque<DriverError>>,
    pub listing_calls: Mutex<Vec<(String, u64, u64)>>,
    pub listing_tokens: Mutex<Vec<String>>,
    pub download_tokens: Mutex<Vec<String>>,
    pub recheck_tokens: Mutex<Vec<String>>,
    pub probe_full_page: Mutex<bool>,
    pub probe_identity: Mutex<Option<String>>,
    pub identity_calls: AtomicU32,
    /// Scripted flat reverse-chronological listing (files under the root).
    pub flat: Mutex<Vec<FlatEntry>>,
    /// Calls to `list_flat_recent`: `(offset, limit)`.
    pub flat_calls: Mutex<Vec<(u64, u64)>>,
    /// Scripted `path[]` chains per queried directory (`None`: unsupported).
    pub ancestors: Mutex<Option<Vec<(String, Chain)>>>,
    pub listing_paths: std::sync::atomic::AtomicBool,
    pub ancestor_calls: Mutex<Vec<String>>,
    /// Listings of directories other than the root, by id (the root comes
    /// from [`Listing`]); a directory without an entry lists empty.
    pub dirs: Mutex<std::collections::HashMap<String, Vec<SimpleEntry>>>,
    /// Return an older directory listing once to model asynchronous propagation.
    pub stale_once: Mutex<std::collections::HashMap<String, Vec<SimpleEntry>>>,
    pub search_results: Mutex<VecDeque<SearchResult>>,
    pub search_calls: Mutex<usize>,
    pub presence_results: Mutex<VecDeque<vane_drivers::ObjectPresence>>,
    pub presence_calls: Mutex<Vec<String>>,
    pub presence_delay: Mutex<Duration>,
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
            flat_recent_listing: true,
            ancestor_chain: true,
        }
    }
    /// Flat listing: every scripted entry, paginated by `limit` (`upt` is
    /// relative to now so tests can sit above or below a watermark).
    async fn list_flat_recent(
        &self,
        _c: &Credentials,
        _d: &vane_core::ids::FileId,
        offset: u64,
        limit: u64,
    ) -> std::result::Result<ListPage, DriverError> {
        self.flat_calls.lock().unwrap().push((offset, limit));
        let all = self.flat.lock().unwrap().clone();
        let start = usize::try_from(offset).unwrap_or(0);
        let end = (start + usize::try_from(limit).unwrap_or(0)).min(all.len());
        let entries: Vec<FileEntry> = all[start..end].iter().map(|e| flat_entry(e, "0")).collect();
        let next = (start + entries.len()) as u64;
        Ok(ListPage {
            entries,
            next_offset: (next < all.len() as u64).then_some(next),
            total_count: Some(all.len() as u64),
        })
    }
    async fn dir_ancestors(
        &self,
        _c: &Credentials,
        d: &vane_core::ids::FileId,
    ) -> std::result::Result<Vec<vane_drivers::PathNode>, DriverError> {
        self.ancestor_calls
            .lock()
            .unwrap()
            .push(d.as_str().to_owned());
        let scripted = self.ancestors.lock().unwrap().clone();
        match scripted
            .as_ref()
            .and_then(|v| v.iter().find(|(id, _)| id == d.as_str()))
        {
            Some((_, chain)) => Ok(chain
                .iter()
                .map(|(cid, name)| vane_drivers::PathNode {
                    cid: cid.clone(),
                    name: name.clone(),
                })
                .collect()),
            None => Err(DriverError::Protocol(format!(
                "no ancestor chain scripted for {}",
                d.as_str()
            ))),
        }
    }
    async fn list_dir_with_path(
        &self,
        c: &Credentials,
        d: &vane_core::ids::FileId,
        offset: u64,
        limit: u64,
    ) -> std::result::Result<(ListPage, Vec<vane_drivers::PathNode>), DriverError> {
        let page = self.list_dir(c, d, offset, limit).await?;
        let mut path = Vec::new();
        if self
            .listing_paths
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            let chains = self.ancestors.lock().unwrap();
            let archive = self.dirs.lock().unwrap();
            let child = archive
                .get("20")
                .and_then(|v| v.iter().find(|e| e.id == d.as_str() && e.is_dir));
            let root = if child.is_some() { "20" } else { d.as_str() };
            if let Some((_, nodes)) = chains.iter().flatten().find(|(id, _)| id == root) {
                path.extend(nodes.iter().map(|(cid, name)| vane_drivers::PathNode {
                    cid: cid.clone(),
                    name: name.clone(),
                }));
                if let Some(row) = child {
                    path.push(vane_drivers::PathNode {
                        cid: row.id.into(),
                        name: row.name.clone(),
                    });
                }
            }
        }
        Ok((page, path))
    }
    async fn list_dir(
        &self,
        c: &Credentials,
        d: &vane_core::ids::FileId,
        offset: u64,
        limit: u64,
    ) -> std::result::Result<ListPage, DriverError> {
        self.listing_tokens
            .lock()
            .unwrap()
            .push(c.access_token().expose().into());
        self.listing_calls
            .lock()
            .unwrap()
            .push((d.as_str().into(), offset, limit));
        if let Some(error) = self.listing_errors.lock().unwrap().pop_front() {
            return Err(error);
        }
        // Snapshot under the lock, then release before any await.
        let (delay, entries): (Duration, Vec<FileEntry>) = {
            let guard = self.listing.lock().unwrap();
            match guard.as_ref() {
                Some(l) => {
                    let delay = *l.delay.lock().unwrap();
                    let entries = if d.as_str() == "0" {
                        l.root
                            .lock()
                            .unwrap()
                            .iter()
                            .map(|e| FileEntry {
                                file_id: vane_core::ids::FileId::new(e.id).unwrap(),
                                parent_id: vane_core::ids::FileId::new("0").unwrap(),
                                name: e.name.clone(),
                                is_dir: e.is_dir,
                                size_bytes: e.size,
                                sha1: e
                                    .sha1
                                    .as_deref()
                                    .map(vane_core::ids::Sha1Hex::new)
                                    .transpose()
                                    .unwrap(),
                                play_key: e
                                    .pc
                                    .map(vane_core::ids::PlayKey::new)
                                    .transpose()
                                    .unwrap(),
                                mtime: None,
                                ext: if e.is_dir {
                                    None
                                } else {
                                    vane_core::strm::ext_from_remote_name(&e.name)
                                },
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    (delay, entries)
                }
                None => (Duration::ZERO, Vec::new()),
            }
        };
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let release = self.refresh_release.lock().unwrap().clone();
        if let Some(release) = release {
            release.acquire().await.unwrap().forget();
        }
        let entries = if d.as_str() == "0" {
            entries
        } else {
            let stale = self.stale_once.lock().unwrap().remove(d.as_str());
            stale
                .or_else(|| self.dirs.lock().unwrap().get(d.as_str()).cloned())
                .unwrap_or_default()
                .into_iter()
                .map(|e| simple_entry(&e, d.as_str()))
                .collect()
        };
        let total = entries.len() as u64;
        let entries = entries
            .into_iter()
            .skip(usize::try_from(offset).unwrap_or(usize::MAX))
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect::<Vec<_>>();
        let probe = *self.probe_full_page.lock().unwrap() && entries.len() as u64 == limit;
        let next = offset.saturating_add(entries.len() as u64);
        Ok(ListPage {
            entries,
            next_offset: (next < total || probe).then_some(next),
            total_count: Some(total),
        })
    }

    async fn download_url(
        &self,
        c: &Credentials,
        play_key: &PlayKey,
        ua: &str,
    ) -> std::result::Result<DownloadLink, DriverError> {
        self.download_tokens
            .lock()
            .unwrap()
            .push(c.access_token().expose().into());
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
    async fn object_presence(
        &self,
        c: &Credentials,
        id: &vane_core::ids::FileId,
    ) -> std::result::Result<vane_drivers::ObjectPresence, DriverError> {
        self.recheck_tokens
            .lock()
            .unwrap()
            .push(c.access_token().expose().into());
        self.presence_calls.lock().unwrap().push(id.to_string());
        let delay = *self.presence_delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        Ok(self
            .presence_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(vane_drivers::ObjectPresence::Unknown))
    }
    async fn search_by_sha1(
        &self,
        c: &Credentials,
        _s: &vane_core::ids::Sha1Hex,
        _r: &vane_core::ids::FileId,
        _l: u64,
    ) -> std::result::Result<SearchResult, DriverError> {
        self.recheck_tokens
            .lock()
            .unwrap()
            .push(c.access_token().expose().into());
        *self.search_calls.lock().unwrap() += 1;
        Ok(self
            .search_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(SearchResult {
                entries: vec![],
                complete: true,
            }))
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
        let delay = *self.refresh_delay.lock().unwrap();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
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
        self.identity_calls.fetch_add(1, SeqCst);
        match self.probe_identity.lock().unwrap().clone() {
            Some(user_id) => Ok(UserInfo {
                user_id,
                is_vip: None,
                nickname: None,
                vip_label: None,
                vip_expires_at: None,
                total_bytes: None,
                used_bytes: None,
                remaining_bytes: None,
            }),
            None => Err(DriverError::Protocol("not used".into())),
        }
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
            Download::Gate(gate, inner) => {
                gate.acquire().await.unwrap().forget();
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
        _user_id: &vane_core::ids::UserIdentity,
        play_key: &PlayKey,
        _media_server_id: Option<vane_core::ids::MediaServerId>,
    ) -> Result<Vec<uuid::Uuid>> {
        self.calls.fetch_add(1, SeqCst);
        Ok(self
            .hits
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| k == play_key.as_str())
            .map(|(_, h)| h.account_id)
            .collect())
    }
}

// ---------------------------------------------------------------------------
// T3.2 support: configurable listing tree, mutable env source, bootstrap.

/// Minimal remote entry for listing scenarios.
#[derive(Debug, Clone)]
pub struct SimpleEntry {
    pub id: &'static str,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub pc: Option<&'static str>,
    pub sha1: Option<String>,
}

pub fn sfile(id: &'static str, name: &str, size: u64, pc: &'static str) -> SimpleEntry {
    SimpleEntry {
        id,
        name: name.to_owned(),
        is_dir: false,
        size,
        pc: Some(pc),
        sha1: None,
    }
}

/// One flat-listing row (`upt` relative to now, seconds).
#[derive(Debug, Clone)]
pub struct FlatEntry {
    pub id: &'static str,
    pub pid: &'static str,
    pub name: String,
    pub size: u64,
    pub pc: &'static str,
    pub upt: Option<i64>,
}

pub fn fvideo(
    id: &'static str,
    pid: &'static str,
    name: &str,
    pc: &'static str,
    upt: i64,
) -> FlatEntry {
    FlatEntry {
        id,
        pid,
        name: name.to_owned(),
        size: 700 * 1024 * 1024,
        pc,
        upt: Some(upt),
    }
}

fn flat_entry(e: &FlatEntry, root: &str) -> FileEntry {
    FileEntry {
        file_id: vane_core::ids::FileId::new(e.id).unwrap(),
        parent_id: vane_core::ids::FileId::new(if e.pid == "0" { root } else { e.pid }).unwrap(),
        name: e.name.clone(),
        is_dir: false,
        size_bytes: e.size,
        sha1: None,
        play_key: Some(vane_core::ids::PlayKey::new(e.pc).unwrap()),
        mtime: e
            .upt
            .and_then(|s| OffsetDateTime::from_unix_timestamp(now().unix_timestamp() + s).ok()),
        ext: vane_core::strm::ext_from_remote_name(&e.name),
    }
}

/// Script the listing of a non-root directory.
pub fn set_dir(driver: &MockDriver, id: &str, entries: Vec<SimpleEntry>) {
    driver.dirs.lock().unwrap().insert(id.to_owned(), entries);
}

/// `SimpleEntry` → `FileEntry` under parent `parent`.
fn simple_entry(e: &SimpleEntry, parent: &str) -> FileEntry {
    FileEntry {
        file_id: vane_core::ids::FileId::new(e.id).unwrap(),
        parent_id: vane_core::ids::FileId::new(parent).unwrap(),
        name: e.name.clone(),
        is_dir: e.is_dir,
        size_bytes: e.size,
        sha1: e
            .sha1
            .as_deref()
            .map(vane_core::ids::Sha1Hex::new)
            .transpose()
            .unwrap(),
        play_key: e.pc.map(vane_core::ids::PlayKey::new).transpose().unwrap(),
        mtime: None,
        ext: if e.is_dir {
            None
        } else {
            vane_core::strm::ext_from_remote_name(&e.name)
        },
    }
}

/// Listing behaviour of the mock driver (root directory only).
pub struct Listing {
    pub root: Mutex<Vec<SimpleEntry>>,
    pub delay: Mutex<Duration>,
}

/// Replace the mock's listing behaviour (root-only tree, optional delay).
pub fn set_listing(driver: &MockDriver, root: Vec<SimpleEntry>) {
    let mut l = driver.listing.lock().unwrap();
    *l = Some(Listing {
        root: Mutex::new(root),
        delay: Mutex::new(Duration::ZERO),
    });
}

pub fn set_listing_delay(driver: &MockDriver, d: Duration) {
    if let Some(l) = driver.listing.lock().unwrap().as_mut() {
        *l.delay.lock().unwrap() = d;
    }
}

/// Mutable environment for `SIGHUP` reload tests.
#[derive(Clone, Default)]
pub struct MapEnv(pub Arc<Mutex<std::collections::HashMap<String, String>>>);

impl MapEnv {
    pub fn set(&self, key: &str, value: &str) {
        self.0
            .lock()
            .unwrap()
            .insert(key.to_owned(), value.to_owned());
    }
}

impl vane_core::config::EnvSource for MapEnv {
    fn get(&self, key: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .filter(|v| !v.is_empty())
    }
}

pub fn test_env(data_dir: &std::path::Path, database_url: &str) -> MapEnv {
    let env = MapEnv::default();
    env.set("VANE_DATABASE_URL", database_url);
    env.set("VANE_DATA_DIR", data_dir.to_str().unwrap());
    env.set("VANE_ADMIN_TOKEN", "test-token");
    env.set("VANE_INTERNAL_BASE", "http://vane.lan:19798");
    env.set("VANE_RESOLVER_LISTEN", "127.0.0.1:0");
    env.set("VANE_ADMIN_LISTEN", "127.0.0.1:0");
    env
}

/// Bootstrap the real composition root against PostgreSQL with injectable
/// drivers (open115 at wiremock, a mock `StorageDriver` for listings/links).
pub async fn bootstrap_app(
    env: MapEnv,
    open115: Arc<vane_drivers::Open115Driver>,
    storage: Arc<MockDriver>,
) -> Arc<vane_server::App> {
    bootstrap_app_with_services(env, open115, storage, None, None).await
}

pub async fn bootstrap_app_with_services(
    env: MapEnv,
    open115: Arc<vane_drivers::Open115Driver>,
    storage: Arc<MockDriver>,
    events: Option<Arc<vane_server::events::EventService>>,
    combined_auth: Option<vane_server::combined_auth::Sessions>,
) -> Arc<vane_server::App> {
    bootstrap_with_quota_clock(env, open115, storage, events, combined_auth, None).await
}

pub async fn bootstrap_with_quota_clock(
    env: MapEnv,
    open115: Arc<vane_drivers::Open115Driver>,
    storage: Arc<MockDriver>,
    events: Option<Arc<vane_server::events::EventService>>,
    combined_auth: Option<vane_server::combined_auth::Sessions>,
    clock: Option<Arc<dyn vane_cloud::quota::Clock>>,
) -> Arc<vane_server::App> {
    let data_dir = env.0.lock().unwrap().get("VANE_DATA_DIR").unwrap().clone();
    std::fs::create_dir_all(&data_dir).unwrap();
    let cfg = vane_core::config::StaticConfig::load_with(&Default::default(), &env, &[]).unwrap();
    let source = vane_server::ReloadSource {
        cli: Default::default(),
        env: Box::new(env),
        default_paths: vec![],
    };
    let deps = vane_server::BootstrapDeps {
        open115,
        storage_overrides: vec![storage as Arc<dyn StorageDriver>],
        events,
        combined_auth,
        browser_sessions: None,
    };
    match clock {
        Some(clock) => vane_server::App::bootstrap_with_clock(cfg, source, deps, clock).await,
        None => vane_server::App::bootstrap_with(cfg, source, deps).await,
    }
    .unwrap()
}

/// Call the Admin API in-process.
pub async fn admin_call(
    app: Arc<vane_server::App>,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    use tower::ServiceExt;
    let mut req = http::Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let req = match body {
        Some(v) => req
            .header("content-type", "application/json")
            .body(axum::body::Body::from(v.to_string()))
            .unwrap(),
        None => req.body(axum::body::Body::empty()).unwrap(),
    };
    let res = vane_server::admin::router(app).oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let bytes = http_body_util::BodyExt::collect(res.into_body())
        .await
        .unwrap()
        .to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// Install a test tracing subscriber once per binary (engine diagnostics).
pub fn init_tracing() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = tracing_subscriber::fmt()
            .with_test_writer()
            .with_max_level(tracing::Level::DEBUG)
            .with_target(false)
            .try_init();
    });
}

#[path = "../../../vane-library-adapter/tests/support/fixed_requests.rs"]
mod fixed_requests;
#[allow(unused_imports)]
pub use fixed_requests::{FixedPathFixture, FixedRequests};

/// Workers visit every enabled source, so separate fixture keys and HTTP mocks
/// must use separate databases. Tear down even when the test body panics.
pub async fn with_database<F, Fut>(body: F)
where
    F: FnOnce(sqlx::PgPool) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let Ok(url) = std::env::var("VANE_TEST_DATABASE_URL") else {
        return;
    };
    use sqlx::ConnectOptions;
    use vane_db::pool::{connect, migrate};
    let admin = connect(&url).await.unwrap();
    let name = format!("vane_test_{}", uuid::Uuid::now_v7().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let mut url = admin.connect_options().to_url_lossy();
    url.set_path(&format!("/{name}"));
    let outcome = tokio::spawn(async move {
        let pool = connect(url.as_str()).await.unwrap();
        migrate(&pool).await.unwrap();
        body(pool).await;
    })
    .await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    if let Err(error) = outcome {
        std::panic::resume_unwind(error.into_panic());
    }
}

#[path = "../../../vane-library-adapter/tests/support/registered_root.rs"]
mod registered_root;
#[allow(unused_imports)]
pub use registered_root::insert_registered;

struct EmbySessionResponder(String);

impl wiremock::Respond for EmbySessionResponder {
    fn respond(&self, req: &wiremock::Request) -> wiremock::ResponseTemplate {
        let device_id = req
            .url
            .query_pairs()
            .find_map(|(k, v)| (k == "DeviceId").then(|| v.into_owned()));
        wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([{
            "DeviceId": device_id,
            "UserId": self.0,
        }]))
    }
}

pub async fn allow_playback(server: &wiremock::MockServer) {
    use wiremock::{
        Mock, ResponseTemplate,
        matchers::{method, path},
    };
    Mock::given(method("GET"))
        .and(path("/emby/Sessions"))
        .respond_with(EmbySessionResponder("client".into()))
        .mount(server)
        .await;
    for endpoint in ["/emby/Users/client", "/Users/Me"] {
        let user = serde_json::json!({"Id":"client","Policy":{"IsDisabled":false,"EnableMediaPlayback":true}});
        Mock::given(method("GET"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(user))
            .mount(server)
            .await;
    }
}
