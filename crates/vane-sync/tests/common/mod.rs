//! Shared fixtures for the `vane-sync` integration tests (test-only: helpers
//! may unwrap). `MockDriver` is an in-memory netdisk tree with scriptable
//! per-directory failures; `MockFetcher` serves metadata bytes by URL.
#![cfg(test)]
#![allow(dead_code)]

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sha1::{Digest, Sha1};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_cloud::{
    account::{Account, RateLimits},
    credentials::{CredentialStore, Credentials},
};
use vane_core::{
    crypto::MasterKey,
    enums::{AccountStatus, DriverKind, SyncRunMode},
    ids::{AccountId, Ext, FileId, PlayKey, Sha1Hex, TaskId},
    path::{PathPolicy, RemotePath},
    secret::SecretString,
    strm::{InternalBase, StrmUrl},
};
use vane_db::{
    PgCredentialStore,
    pool::{connect, migrate},
    repos::{accounts, media_files, sync_runs},
    rows::StagedItem,
};
use vane_drivers::{
    DownloadLink, DriverError, ErrorKind, FileEntry, ListPage, RefreshedTokens, SearchResult,
    StorageDriver, UserInfo,
};
use vane_library::{
    entity::{BudgetThresholds, DeleteBudget, MediaFile, SyncTask, SyncTaskParams},
    enums::{FileCategory, FileStatus},
};
use vane_sync::{
    CredentialSource, Fetcher, QuotaGovernor, StoreCredentialSource, SyncConfig, SyncEngine,
    SyncError, SystemClock,
};

pub const BASE: &str = "http://vane.lan:19798";

/// One remote entry.
#[derive(Debug, Clone)]
pub struct Entry {
    pub id: &'static str,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub pc: Option<&'static str>,
    pub sha1: Option<String>,
}

pub fn file(
    id: &'static str,
    name: &str,
    size: u64,
    pc: &'static str,
    sha1: Option<&str>,
) -> Entry {
    Entry {
        id,
        name: name.to_owned(),
        is_dir: false,
        size,
        pc: Some(pc),
        sha1: sha1.map(str::to_owned),
    }
}

pub fn subdir(id: &'static str, name: &str) -> Entry {
    Entry {
        id,
        name: name.to_owned(),
        is_dir: true,
        size: 0,
        pc: None,
        sha1: None,
    }
}

/// Scripted behaviour of one directory's listing.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Behavior {
    #[default]
    Ok,
    /// Every page answers HTTP 429.
    RateLimited,
    /// Pages at `offset >= N` answer HTTP 429.
    RateLimitedFrom(u64),
    /// Permanent error (e.g. directory vanished).
    Permanent,
    /// Fail `n` times with a transport error, then succeed.
    Flaky(u8),
    /// The refresh token is dead (`40140116`).
    Reauth,
    /// The listed access tokens are refused (`40140126`); any other passes.
    Kicked(&'static [&'static str]),
}

/// Wrap `store` with test instrumentation: every `refresh_rejected` rotates
/// the stored access token (`T{n}`) through a real CAS, and
/// `mark_reauth_required` writes `REAUTH_REQUIRED` to the account row —
/// the same effects the production `TokenOrchestrator` produces.
pub struct RotatingCredentialSource {
    pub store: PgCredentialStore,
    pub pool: PgPool,
    pub refreshes: std::sync::atomic::AtomicU32,
    pub marks: std::sync::atomic::AtomicU32,
}

#[async_trait]
impl CredentialSource for RotatingCredentialSource {
    async fn load(&self, account_id: AccountId) -> vane_sync::Result<Credentials> {
        self.store
            .load(account_id)
            .await
            .map(|s| s.into_credentials())
            .map_err(|e| SyncError::Credentials(e.to_string()))
    }
    async fn refresh_rejected(
        &self,
        account_id: AccountId,
        _rejected: &Credentials,
    ) -> vane_sync::Result<Credentials> {
        let n = self
            .refreshes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let current = self
            .store
            .load(account_id)
            .await
            .map_err(|e| SyncError::Credentials(e.to_string()))?;
        let fresh = Credentials::new(
            SecretString::new(format!("T{}", n + 1)),
            current.credentials().refresh_token().clone(),
            OffsetDateTime::now_utc() + time::Duration::hours(2),
            current.credentials().refresh_token_expires_at(),
        )
        .unwrap();
        self.store
            .store_refreshed(account_id, current.token_version(), &fresh)
            .await
            .map_err(|e| SyncError::Credentials(e.to_string()))?;
        Ok(fresh)
    }
    async fn mark_reauth_required(&self, account_id: AccountId) -> vane_sync::Result<()> {
        self.marks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        accounts::set_status(&self.pool, account_id, AccountStatus::ReauthRequired)
            .await
            .map(|_| ())
            .map_err(|e| SyncError::Credentials(e.to_string()))
    }
}

#[derive(Debug, Clone, Default)]
pub struct DirSpec {
    pub entries: Vec<Entry>,
    /// Items per page (default 1000).
    pub page_size: u64,
    pub behavior: Behavior,
}

impl DirSpec {
    pub fn new(entries: Vec<Entry>) -> Self {
        Self {
            entries,
            page_size: 1000,
            behavior: Behavior::Ok,
        }
    }
    pub fn paged(entries: Vec<Entry>, page_size: u64) -> Self {
        Self {
            page_size,
            ..Self::new(entries)
        }
    }
    pub fn with(mut self, behavior: Behavior) -> Self {
        self.behavior = behavior;
        self
    }
}

/// Scripted `search_by_sha1` answers.
#[derive(Debug, Clone, Default)]
pub enum Search {
    #[default]
    Missing,
    /// Hits for every query.
    Present(Vec<&'static str>),
    /// Partial matches: non-matches cannot establish absence.
    Incomplete(Vec<&'static str>),
    /// Hits per queried sha1; unknown hashes answer "missing".
    BySha1(Vec<(String, Vec<&'static str>)>),
    Protocol,
    RateLimited,
    AuthThenRateLimited,
}

/// One row of the flat reverse-chronological listing (files only).
#[derive(Debug, Clone)]
pub struct FlatEntry {
    pub id: &'static str,
    /// Parent directory id (the only path information the wire gives).
    pub pid: &'static str,
    pub name: String,
    pub size: u64,
    pub pc: Option<&'static str>,
    pub sha1: Option<String>,
    /// `user_utime`, unix seconds (the listing's sort key).
    pub upt: Option<i64>,
}

impl FlatEntry {
    pub fn video(
        id: &'static str,
        pid: &'static str,
        name: &str,
        size: u64,
        pc: &'static str,
        upt: i64,
    ) -> Self {
        Self {
            id,
            pid,
            name: name.to_owned(),
            size,
            pc: Some(pc),
            sha1: None,
            upt: Some(upt),
        }
    }
}

/// Scripted flat listing.
#[derive(Debug, Clone, Default)]
pub struct FlatSpec {
    /// Rows in wire order (newest first, as the netdisk sorts them).
    pub entries: Vec<FlatEntry>,
    /// Items per page (default 1000).
    pub page_size: u64,
    pub behavior: Behavior,
}

/// Scripted `path[]` answers per queried directory: the chain from the
/// account root down, as the wire reports it.
#[derive(Debug, Clone, Default)]
pub struct AncestorSpec {
    pub chains: Vec<(&'static str, Vec<(&'static str, &'static str)>)>,
}

#[derive(Default)]
pub struct MockDriver {
    pub dirs: Mutex<BTreeMap<&'static str, DirSpec>>,
    /// Optional per-directory response gates for deterministic concurrent scans.
    pub list_gates: Mutex<BTreeMap<&'static str, Arc<tokio::sync::Semaphore>>>,
    /// `(dir_id, offset)` of every `list_dir` call.
    pub calls: Mutex<Vec<(&'static str, u64)>>,
    pub search: Mutex<Search>,
    pub search_calls: std::sync::atomic::AtomicU32,
    pub search_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    pub download_calls: Mutex<Vec<String>>,
    /// Script the next metadata-link response for every play key.
    pub downurl_behavior: Mutex<Behavior>,
    /// Scripted flat listing (`None`: the driver reports no support).
    pub flat: Mutex<Option<FlatSpec>>,
    /// `(offset, limit)` of every `list_flat_recent` call.
    pub flat_calls: Mutex<Vec<(u64, u64)>>,
    /// Scripted ancestor chains (`None`: the driver reports no support).
    pub ancestors: Mutex<Option<AncestorSpec>>,
    /// Queried directory ids, in order.
    pub ancestor_calls: Mutex<Vec<String>>,
    /// Whether the mock advertises the Phase 2 capabilities (on by default;
    /// `set_flat` / `set_ancestors` script the answers themselves).
    pub flat_listing_enabled: std::sync::atomic::AtomicBool,
    pub ancestors_enabled: std::sync::atomic::AtomicBool,
}

impl FlatEntry {
    fn to_entry(&self, parent: &str) -> FileEntry {
        FileEntry {
            file_id: FileId::new(self.id).unwrap(),
            parent_id: FileId::new(if self.pid == "0" { parent } else { self.pid }).unwrap(),
            name: self.name.clone(),
            is_dir: false,
            size_bytes: self.size,
            sha1: self.sha1.as_deref().map(Sha1Hex::new).transpose().unwrap(),
            play_key: self.pc.map(PlayKey::new).transpose().unwrap(),
            mtime: self
                .upt
                .and_then(|s| OffsetDateTime::from_unix_timestamp(s).ok()),
            ext: vane_core::strm::ext_from_remote_name(&self.name),
        }
    }
}

impl MockDriver {
    /// Mock that advertises the Phase 2 capabilities (flat listing and
    /// ancestor chains); `supports_phase2(false)` turns them off.
    pub fn shared() -> Arc<Self> {
        let d = Arc::new(Self::default());
        d.supports_phase2(true);
        d
    }
    pub fn set(&self, dir_id: &'static str, spec: DirSpec) {
        self.dirs.lock().unwrap().insert(dir_id, spec);
    }
    pub fn root(&self, entries: Vec<Entry>) {
        self.set("0", DirSpec::new(entries));
    }
    pub fn behavior(&self, dir_id: &'static str, b: Behavior) {
        self.dirs
            .lock()
            .unwrap()
            .entry(dir_id)
            .or_default()
            .behavior = b;
    }
    pub fn downurl_behavior(&self, behavior: Behavior) {
        *self.downurl_behavior.lock().unwrap() = behavior;
    }
    pub fn calls(&self) -> Vec<(&'static str, u64)> {
        self.calls.lock().unwrap().clone()
    }
    pub fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }
    /// Script the flat listing; a default page size of 1000 applies.
    pub fn set_flat(&self, spec: FlatSpec) {
        *self.flat.lock().unwrap() = Some(spec);
    }
    pub fn flat_calls(&self) -> Vec<(u64, u64)> {
        self.flat_calls.lock().unwrap().clone()
    }
    /// Script the ancestor chains (`dir -> [(cid, name), …]`).
    pub fn set_ancestors(&self, chains: Vec<(&'static str, Vec<(&'static str, &'static str)>)>) {
        *self.ancestors.lock().unwrap() = Some(AncestorSpec { chains });
    }
    pub fn ancestor_calls(&self) -> Vec<String> {
        self.ancestor_calls.lock().unwrap().clone()
    }
    pub fn supports_phase2(&self, yes: bool) {
        self.flat_listing_enabled
            .store(yes, std::sync::atomic::Ordering::SeqCst);
        self.ancestors_enabled
            .store(yes, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl StorageDriver for MockDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Open115
    }
    fn capabilities(&self) -> vane_drivers::DriverCapabilities {
        vane_drivers::DriverCapabilities {
            paginated_listing: true,
            download_url_ua_bound: true,
            search_by_sha1: true,
            pick_code_is_play_key: true,
            flat_recent_listing: self
                .flat_listing_enabled
                .load(std::sync::atomic::Ordering::SeqCst),
            ancestor_chain: self
                .ancestors_enabled
                .load(std::sync::atomic::Ordering::SeqCst),
        }
    }
    async fn list_flat_recent(
        &self,
        _creds: &Credentials,
        _dir_id: &FileId,
        offset: u64,
        limit: u64,
    ) -> Result<ListPage, DriverError> {
        let limit = limit.min(1150);
        self.flat_calls.lock().unwrap().push((offset, limit));
        let spec = self
            .flat
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| DriverError::Protocol("flat listing not scripted".into()))?;
        let page_size = spec.page_size.max(1);
        let limit = limit.min(page_size);
        match spec.behavior {
            Behavior::RateLimited => {
                return Err(DriverError::Upstream {
                    code: 429,
                    message: "too many requests".into(),
                    kind: ErrorKind::RateLimited,
                });
            }
            Behavior::RateLimitedFrom(o) if offset >= o => {
                return Err(DriverError::Upstream {
                    code: 429,
                    message: "too many requests".into(),
                    kind: ErrorKind::RateLimited,
                });
            }
            Behavior::Reauth => {
                return Err(DriverError::Upstream {
                    code: 40140116,
                    message: "refresh_token 无效".into(),
                    kind: ErrorKind::ReauthRequired,
                });
            }
            _ => {}
        }
        let total = spec.entries.len() as u64;
        let start = usize::try_from(offset.min(total)).unwrap();
        let end = (start + usize::try_from(limit).unwrap_or(0)).min(spec.entries.len());
        let entries: Vec<FileEntry> = spec.entries[start..end]
            .iter()
            .map(|e| FlatEntry::to_entry(e, "0"))
            .collect();
        let next = (start + entries.len()) as u64;
        Ok(ListPage {
            entries,
            next_offset: (next < total).then_some(next),
            total_count: Some(total),
        })
    }
    async fn dir_ancestors(
        &self,
        _creds: &Credentials,
        dir_id: &FileId,
    ) -> Result<Vec<vane_drivers::PathNode>, DriverError> {
        self.ancestor_calls
            .lock()
            .unwrap()
            .push(dir_id.as_str().to_owned());
        let explicit = self.ancestors.lock().unwrap().clone();
        if explicit.is_none() {
            let dirs = self.dirs.lock().unwrap();
            let mut id = dir_id.as_str().to_owned();
            let mut chain = Vec::new();
            for _ in 0..64 {
                if id == "0" {
                    chain.push(vane_drivers::PathNode {
                        cid: "0".into(),
                        name: String::new(),
                    });
                    chain.reverse();
                    return Ok(chain);
                }
                let parent = dirs.iter().find_map(|(pid, spec)| {
                    spec.entries
                        .iter()
                        .find(|e| e.is_dir && e.id == id)
                        .map(|e| (*pid, e.name.clone()))
                });
                let Some((pid, name)) = parent else {
                    return Err(DriverError::Protocol("directory not found".into()));
                };
                chain.push(vane_drivers::PathNode { cid: id, name });
                id = pid.into();
            }
            return Err(DriverError::Protocol("directory cycle".into()));
        }
        let spec = explicit.unwrap();
        match spec.chains.iter().find(|(d, _)| *d == dir_id.as_str()) {
            Some((_, chain)) => Ok(chain
                .iter()
                .map(|(cid, name)| vane_drivers::PathNode {
                    cid: (*cid).to_owned(),
                    name: (*name).to_owned(),
                })
                .collect()),
            None => Err(DriverError::Upstream {
                code: 990009,
                message: "directory not found".into(),
                kind: ErrorKind::Permanent,
            }),
        }
    }
    async fn list_dir(
        &self,
        creds: &Credentials,
        dir_id: &FileId,
        offset: u64,
        limit: u64,
    ) -> Result<ListPage, DriverError> {
        let id: &'static str = LeakId::leak(dir_id.as_str());
        self.calls.lock().unwrap().push((id, offset));
        let gate = self.list_gates.lock().unwrap().get(id).cloned();
        if let Some(gate) = gate {
            gate.acquire().await.unwrap().forget();
        }
        let mut dirs = self.dirs.lock().unwrap();
        let Some(spec) = dirs.get_mut(id) else {
            return Err(DriverError::Upstream {
                code: 990009,
                message: "directory not found".into(),
                kind: ErrorKind::Permanent,
            });
        };
        let page_size = spec.page_size.max(1);
        let limit = limit.min(page_size);
        match &mut spec.behavior {
            Behavior::RateLimited => {
                return Err(DriverError::Upstream {
                    code: 429,
                    message: "too many requests".into(),
                    kind: ErrorKind::RateLimited,
                });
            }
            Behavior::RateLimitedFrom(o) if offset >= *o => {
                return Err(DriverError::Upstream {
                    code: 429,
                    message: "too many requests".into(),
                    kind: ErrorKind::RateLimited,
                });
            }
            Behavior::Permanent => {
                return Err(DriverError::Upstream {
                    code: 990002,
                    message: "参数错误".into(),
                    kind: ErrorKind::Permanent,
                });
            }
            Behavior::Reauth => {
                return Err(DriverError::Upstream {
                    code: 40140116,
                    message: "refresh_token 无效".into(),
                    kind: ErrorKind::ReauthRequired,
                });
            }
            Behavior::Kicked(tokens) if tokens.contains(&creds.access_token().expose()) => {
                return Err(DriverError::Upstream {
                    code: 40140126,
                    message: "access_token 与当前授权记录不匹配".into(),
                    kind: ErrorKind::AuthExpired,
                });
            }
            Behavior::Flaky(n) if *n > 0 => {
                *n -= 1;
                return Err(DriverError::Transport("connection reset".into()));
            }
            _ => {}
        }
        let total = spec.entries.len() as u64;
        let start = usize::try_from(offset.min(total)).unwrap();
        let end = start + usize::try_from(limit).unwrap_or(0);
        let slice = spec.entries[start..end.min(spec.entries.len())].to_vec();
        let entries: Vec<FileEntry> = slice
            .iter()
            .map(|e| FileEntry {
                file_id: FileId::new(e.id).unwrap(),
                parent_id: FileId::new(id).unwrap(),
                name: e.name.clone(),
                is_dir: e.is_dir,
                size_bytes: e.size,
                sha1: e.sha1.as_deref().map(Sha1Hex::new).transpose().unwrap(),
                play_key: e.pc.map(PlayKey::new).transpose().unwrap(),
                mtime: None,
                ext: if e.is_dir {
                    None
                } else {
                    vane_core::strm::ext_from_remote_name(&e.name)
                },
            })
            .collect();
        let next = ((start + slice.len()) as u64).min(total);
        Ok(ListPage {
            entries,
            next_offset: (next < total).then_some(next),
            total_count: Some(total),
        })
    }
    async fn download_url(
        &self,
        _creds: &Credentials,
        play_key: &PlayKey,
        _ua: &str,
    ) -> Result<DownloadLink, DriverError> {
        self.download_calls
            .lock()
            .unwrap()
            .push(play_key.as_str().to_owned());
        match self.downurl_behavior.lock().unwrap().clone() {
            Behavior::RateLimited => {
                return Err(DriverError::Upstream {
                    code: 429,
                    message: "too many requests".into(),
                    kind: ErrorKind::RateLimited,
                });
            }
            Behavior::Reauth => {
                return Err(DriverError::Upstream {
                    code: 40140116,
                    message: "refresh_token 无效".into(),
                    kind: ErrorKind::ReauthRequired,
                });
            }
            _ => {}
        }
        Ok(DownloadLink {
            url: format!("http://cdn.test/{play_key}"),
            expires_at: None,
            file_name: play_key.as_str().to_owned(),
            size_bytes: 0,
        })
    }
    async fn search_by_sha1(
        &self,
        _creds: &Credentials,
        _sha1: &Sha1Hex,
        _root: &FileId,
        _limit: u64,
    ) -> Result<SearchResult, DriverError> {
        self.search_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let gate = self.search_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.unwrap().forget();
        }
        let hits = self.search.lock().unwrap().clone();
        let complete = !matches!(&hits, Search::Incomplete(_));
        let entries = match hits {
            Search::Missing => Ok(vec![]),
            Search::BySha1(map) => Ok(match map.iter().find(|(h, _)| h == _sha1.as_str()) {
                Some((_, ids)) => ids.iter().map(hit).collect(),
                None => vec![],
            }),
            Search::Present(ids) | Search::Incomplete(ids) => Ok(ids
                .iter()
                .map(|id| FileEntry {
                    file_id: FileId::new(id).unwrap(),
                    parent_id: FileId::new("0").unwrap(),
                    name: format!("{id}.mkv"),
                    is_dir: false,
                    size_bytes: 1,
                    sha1: None,
                    play_key: None,
                    mtime: None,
                    ext: Some(Ext::new("mkv").unwrap()),
                })
                .collect()),
            Search::Protocol => Err(DriverError::Protocol(
                "search returned an empty body twice".into(),
            )),
            Search::AuthThenRateLimited if _creds.access_token().expose() == "ACCESS" => {
                Err(DriverError::Upstream {
                    code: 40140126,
                    message: "access token rejected".into(),
                    kind: ErrorKind::AuthExpired,
                })
            }
            Search::RateLimited | Search::AuthThenRateLimited => Err(DriverError::Upstream {
                code: 429,
                message: "too many requests".into(),
                kind: ErrorKind::RateLimited,
            }),
        }?;
        Ok(SearchResult { entries, complete })
    }
    async fn refresh(&self, _refresh_token: &SecretString) -> Result<RefreshedTokens, DriverError> {
        Err(DriverError::Upstream {
            code: 40140116,
            message: "not used in sync tests".into(),
            kind: ErrorKind::ReauthRequired,
        })
    }
    async fn probe(&self, _creds: &Credentials) -> Result<UserInfo, DriverError> {
        Err(DriverError::Protocol("not used".into()))
    }
}

fn hit(id: &&'static str) -> FileEntry {
    FileEntry {
        file_id: FileId::new(id).unwrap(),
        parent_id: FileId::new("0").unwrap(),
        name: format!("{id}.mkv"),
        is_dir: false,
        size_bytes: 1,
        sha1: None,
        play_key: None,
        mtime: None,
        ext: Some(Ext::new("mkv").unwrap()),
    }
}

/// Leak a validated `file_id` so mock bookkeeping can key on `&'static str`.
struct LeakId;
impl LeakId {
    fn leak(s: &str) -> &'static str {
        // ids in tests are small literals; the leak is bounded by the test run.
        Box::leak(s.to_owned().into_boxed_str())
    }
}

/// Serves metadata bytes by URL suffix.
#[derive(Default)]
pub struct MockFetcher {
    pub objects: Mutex<Vec<(String, Vec<u8>)>>,
}

impl MockFetcher {
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }
    pub fn put(&self, play_key: &str, bytes: Vec<u8>) {
        self.objects
            .lock()
            .unwrap()
            .push((format!("http://cdn.test/{play_key}"), bytes));
    }
}

#[async_trait]
impl Fetcher for MockFetcher {
    async fn fetch(&self, url: &str, _ua: &str, _max: u64) -> Result<Vec<u8>, SyncError> {
        self.objects
            .lock()
            .unwrap()
            .iter()
            .find(|(u, _)| u == url)
            .map(|(_, b)| b.clone())
            .ok_or_else(|| SyncError::Credentials(format!("no mock object for {url}")))
    }
}

pub fn sha1_hex(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub async fn pool() -> Option<PgPool> {
    let Ok(url) = std::env::var("VANE_TEST_DATABASE_URL") else {
        eprintln!("VANE_TEST_DATABASE_URL not set — skipping PostgreSQL integration test");
        return None;
    };
    let pool = connect(&url).await.unwrap();
    migrate(&pool).await.unwrap();
    Some(pool)
}

pub fn key() -> Arc<MasterKey> {
    Arc::new(MasterKey::from_high_entropy([7u8; 32]))
}

pub fn tag() -> String {
    Uuid::now_v7().simple().to_string()
}

pub async fn account(pool: &PgPool, key: &MasterKey) -> Account {
    let now = OffsetDateTime::now_utc();
    let a = Account::register(
        &format!("acct-{}", tag()),
        DriverKind::Open115,
        Credentials::new(
            SecretString::new("ACCESS"),
            SecretString::new("REFRESH"),
            now + time::Duration::hours(2),
            now + time::Duration::days(365),
        )
        .unwrap(),
    )
    .unwrap();
    accounts::insert(pool, &a, key).await.unwrap();
    // Fast buckets so pages do not wait in tests.
    accounts::set_limits(pool, a.id(), RateLimits::new(100.0, 100.0).unwrap())
        .await
        .unwrap();
    a
}

pub fn task(a: &Account, local_root: &str) -> SyncTask {
    SyncTask::create(
        &format!("task-{}", tag()),
        a.id(),
        FileId::new("0").unwrap(),
        "/",
        local_root,
        &[],
        240,
    )
    .unwrap()
}

/// Rebuild a task with a different delete budget.
pub fn with_budget(t: &SyncTask, video: BudgetThresholds, meta: BudgetThresholds) -> SyncTask {
    SyncTask::rehydrate(SyncTaskParams {
        id: t.id(),
        name: t.name().to_owned(),
        account_id: t.account_id(),
        remote_root_id: t.remote_root_id().clone(),
        remote_root_path: RemotePath::new(t.remote_root_path().as_str()).unwrap(),
        local_root: vane_core::path::normalize_local_root(t.local_root().as_str()).unwrap(),
        delete_budget: DeleteBudget { video, meta },
        soft_delete_scans: t.soft_delete_scans(),
        path_policy: PathPolicy::default(),
        fsync_files: t.fsync_files(),
        sync_options: t.sync_options().clone(),
        cron_expr: t.cron_expr().map(str::to_owned),
        incremental_cron_expr: t.incremental_cron_expr().map(str::to_owned),
        enabled: t.enabled(),
    })
    .unwrap()
}

pub fn engine(
    pool: PgPool,
    key: Arc<MasterKey>,
    driver: Arc<MockDriver>,
    fetcher: Arc<MockFetcher>,
) -> SyncEngine {
    let store = Arc::new(PgCredentialStore::new(pool.clone(), key));
    engine_with(
        pool,
        driver,
        fetcher,
        Arc::new(StoreCredentialSource::new(store)),
    )
}

/// [`engine`] with an explicit credential source.
pub fn engine_with(
    pool: PgPool,
    driver: Arc<MockDriver>,
    fetcher: Arc<MockFetcher>,
    creds: Arc<dyn CredentialSource>,
) -> SyncEngine {
    let mut reg = vane_drivers::DriverRegistry::empty();
    reg.register(driver as Arc<dyn StorageDriver>);
    SyncEngine {
        capacity: vane_jobs::capacity::Capacity::new(2, 0),
        locks: vane_db::PgLockManager::new(&pool),
        pool,
        drivers: reg,
        creds,
        governor: Arc::new(QuotaGovernor::new(SystemClock::shared())),
        blocking_fs: vane_sync::BlockingFs::default(),
        fetcher,
        policy: arc_swap::ArcSwap::from_pointee(vane_sync::SyncPolicy {
            config: SyncConfig {
                retry_backoff: std::time::Duration::from_millis(5),
                cooldown: std::time::Duration::from_secs(1800),
                ..SyncConfig::default()
            }
            .normalized(),
            internal_base: InternalBase::new(BASE).unwrap(),
            internal_base_aliases: vec![],
        }),
        notifier: None,
    }
}

pub fn strm_url(pc: &str, ext: &str) -> StrmUrl {
    vane_core::strm::build(
        &InternalBase::new(BASE).unwrap(),
        DriverKind::Open115,
        &PlayKey::new(pc).unwrap(),
        &Ext::new(ext).unwrap(),
    )
}

pub async fn rows(pool: &PgPool, task: TaskId) -> Vec<MediaFile> {
    media_files::list_live(pool, task).await.unwrap()
}

pub async fn row_by_file_id(pool: &PgPool, task: TaskId, file_id: &str) -> Option<MediaFile> {
    media_files::get_by_file_id(pool, task, file_id)
        .await
        .unwrap()
}

pub fn mtime(path: &std::path::Path) -> std::time::Duration {
    std::fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
}

pub async fn latest_run(pool: &PgPool, task: TaskId) -> vane_db::rows::SyncRunRow {
    sync_runs::list_for_task(pool, task, 1)
        .await
        .unwrap()
        .remove(0)
}

/// Insert a leftover row by hand (crash simulation): `WRITING` at `local`
/// first, then moved to `status` / `target` through the guarded transition.
#[allow(clippy::too_many_arguments)]
pub async fn insert_intent(
    pool: &PgPool,
    task: &SyncTask,
    file_id: &str,
    remote_rel: &str,
    category: FileCategory,
    pc: Option<&str>,
    status: FileStatus,
    local: Option<&str>,
    target: Option<&str>,
) -> MediaFile {
    let f = MediaFile::begin_write(
        task.id(),
        task.account_id(),
        DriverKind::Open115,
        FileId::new(file_id).unwrap(),
        pc.map(PlayKey::new).transpose().unwrap(),
        category,
        remote_rel,
        local.unwrap_or("placeholder"),
        if category == FileCategory::Video {
            100 * 1024 * 1024
        } else {
            10
        },
        None,
        None,
        OffsetDateTime::now_utc(),
    )
    .unwrap();
    let inserted = media_files::insert(pool, &f).await.unwrap();
    let current = MediaFile::try_from(inserted).unwrap();
    transition_row(pool, current, status, local, target).await
}

pub async fn transition_row(
    pool: &PgPool,
    f: MediaFile,
    status: vane_library::enums::FileStatus,
    local: Option<&str>,
    target: Option<&str>,
) -> MediaFile {
    let v = media_files::transition(
        pool,
        f.id(),
        f.row_version(),
        &media_files::Transition {
            status,
            local_rel_path: local.map(str::to_owned),
            pending_target_path: target.map(str::to_owned),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(v > 0);
    media_files::get(pool, f.id()).await.unwrap().unwrap()
}

pub fn staged(file_id: &str, rel: &str, category: FileCategory, size: u64) -> StagedItem {
    StagedItem {
        file_id: file_id.to_owned(),
        play_key: None,
        file_category: category,
        remote_rel_path: rel.to_owned(),
        size_bytes: size,
        sha1: None,
        remote_mtime: None,
    }
}

pub async fn new_running_run(pool: &PgPool, task: TaskId) -> vane_db::repos::sync_runs::NewRun {
    sync_runs::start(pool, task, SyncRunMode::Full, 0, 0)
        .await
        .unwrap()
}

#[path = "../support/fixed_requests.rs"]
mod fixed_requests;
#[allow(unused_imports)]
pub use fixed_requests::{FixedRequests, LegacyPathFixture};
