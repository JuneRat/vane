//! Cloud download management. No source URLs, file deletion or durable queue.
use super::*;
use std::collections::HashMap;
use tokio::time::Instant;
use vane_cloud::enums::{OfflineClearScope, OfflineTaskStatus};
use vane_core::{enums::QuotaClass, ids::OfflineTaskHash};
use vane_drivers::downloads::{CloudDownloads, OfflineLinks, OfflineTaskPage};
use vane_library_adapter::Channel;

pub(crate) struct Tasks {
    entries: moka::future::Cache<(AccountId, i64), Arc<tokio::sync::Mutex<Cached>>>,
    slots: tokio::sync::Semaphore,
}

const CACHE_LIFETIME: Duration = Duration::from_secs(600);

impl Tasks {
    pub(super) async fn recent(&self, pool: &sqlx::PgPool) -> ApiResult<Vec<serde_json::Value>> {
        // Iteration does not extend cache lifetime. Never queue behind a remote list call.
        let mut entries = self.entries.iter().peekable();
        if entries.peek().is_none() {
            return Ok(Vec::new());
        }
        let versions = vane_db::repos::console::active_download_versions(pool).await?;
        let mut rows = Vec::new();
        for (key, cell) in entries {
            let (account, version) = *key;
            if versions.get(&account.as_uuid()) != Some(&version) {
                continue;
            }
            let Ok(cache) = cell.try_lock() else { continue };
            let Some(page) = cache.pages.get(&1) else {
                continue;
            };
            if page.attempted.elapsed() >= CACHE_LIFETIME || page.snapshot.error.is_some() {
                continue;
            }
            for task in page.snapshot.tasks.iter().take(6) {
                rows.push(serde_json::json!({
                    "account_id":account.as_uuid(), "name":task.name, "status":task.status,
                    "percent_done":task.percent_done,"added_at":task.added_at,
                    "observed_at":page.snapshot.updated_at
                }));
            }
        }
        rows.sort_by(|a, b| b["added_at"].as_str().cmp(&a["added_at"].as_str()));
        rows.truncate(6);
        Ok(rows)
    }
}

impl Default for Tasks {
    fn default() -> Self {
        Self {
            entries: moka::future::Cache::builder()
                .max_capacity(256)
                .time_to_idle(CACHE_LIFETIME)
                .build(),
            slots: tokio::sync::Semaphore::new(4),
        }
    }
}

#[derive(Default)]
struct Cached {
    pages: HashMap<u32, CachedPage>,
    // Independent of pagination and mutation cache invalidation. A first
    // historical terminal row is not evidence of a new completion.
    active: std::collections::VecDeque<(String, OfflineTaskStatus)>,
}
impl Cached {
    fn observe(&mut self, hash: &str, status: OfflineTaskStatus) -> bool {
        use OfflineTaskStatus::*;
        if status == Unknown {
            return false;
        }
        let old = self
            .active
            .iter()
            .position(|(key, _)| key == hash)
            .and_then(|index| self.active.remove(index))
            .map(|(_, status)| status);
        if matches!(status, Pending | Downloading) {
            if self.active.len() >= 1024 {
                self.active.pop_front();
            }
            self.active.push_back((hash.to_owned(), status));
        }
        match status {
            Downloading => old != Some(Downloading),
            Completed | Failed => old.is_some(),
            _ => false,
        }
    }
    fn record(&mut self, app: &App, account: Uuid, page: &OfflineTaskPage) {
        for task in &page.tasks {
            if !self.observe(task.info_hash.as_str(), task.status) {
                continue;
            }
            let entity = app.logs.download_label(task.name.as_deref());
            match task.status {
                OfflineTaskStatus::Downloading => {
                    tracing::info!(%account,%entity,"cloud download started")
                }
                OfflineTaskStatus::Completed => {
                    tracing::info!(%account,%entity,"cloud download completed")
                }
                OfflineTaskStatus::Failed => {
                    tracing::warn!(%account,%entity,"cloud download failed")
                }
                _ => {}
            }
        }
    }
}
struct CachedPage {
    attempted: Instant,
    snapshot: Page,
}

#[derive(Clone, Serialize)]
pub(super) struct Page {
    page: u32,
    page_count: Option<String>,
    count: Option<String>,
    next_page: Option<String>,
    tasks: Vec<Task>,
    updated_at: Option<String>,
    error: Option<&'static str>,
}

#[derive(Clone, Serialize)]
struct Task {
    info_hash: String,
    name: Option<String>,
    status: &'static str,
    percent_done: Option<f64>,
    size_bytes: Option<String>,
    file_id: Option<String>,
    wp_path_id: Option<String>,
    added_at: Option<String>,
    updated_at: Option<String>,
}

impl From<OfflineTaskPage> for Page {
    fn from(page: OfflineTaskPage) -> Self {
        Self {
            page: page.page,
            page_count: Some(page.page_count.to_string()),
            count: Some(page.count.to_string()),
            next_page: (u64::from(page.page) < page.page_count && page.page < 1_000_000)
                .then(|| (page.page + 1).to_string()),
            tasks: page
                .tasks
                .into_iter()
                .map(|t| Task {
                    info_hash: t.info_hash.as_str().to_owned(),
                    name: t.name,
                    status: t.status.as_str(),
                    percent_done: t.percent_done,
                    size_bytes: t.size.map(|v| v.to_string()),
                    file_id: t.file_id.map(|v| v.as_str().to_owned()),
                    wp_path_id: t.wp_path_id.map(|v| v.as_str().to_owned()),
                    added_at: t.add_time.and_then(super::profiles::timestamp),
                    updated_at: t.last_update.and_then(super::profiles::timestamp),
                })
                .collect(),
            updated_at: OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .ok(),
            error: None,
        }
    }
}

async fn account(
    app: &App,
    id: AccountId,
) -> ApiResult<(
    crate::AccountInfo,
    &dyn CloudDownloads,
    Arc<tokio::sync::Mutex<Cached>>,
)> {
    let row = account_repo::get(&app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    let driver = app
        .provider(&row.driver_kind)
        .downloads
        .ok_or_else(|| ApiError::bad_request("该驱动不支持云下载"))?;
    let quota = account_repo::quota_state(&app.pool, id).await?;
    let info = crate::account_info_from_row(id, &row, quota)?;
    if info.status() != AccountStatus::Active {
        return Err(ApiError::conflict("账号不可用，请检查网盘授权或启用状态"));
    }
    let cell = app
        .offline_tasks
        .entries
        .get_with((id, row.token_version), async {
            Arc::new(tokio::sync::Mutex::new(Cached::default()))
        })
        .await;
    Ok((info, driver, cell))
}

async fn slot(app: &App) -> ApiResult<tokio::sync::SemaphorePermit<'_>> {
    tokio::time::timeout(Duration::from_secs(3), app.offline_tasks.slots.acquire())
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "offline_busy",
                "云下载服务繁忙，请稍后重试",
            )
        })?
        .map_err(|_| ApiError::internal("cloud download service unavailable"))
}

fn mutation_error(driver: &dyn CloudDownloads, error: OrchestrationError) -> ApiError {
    if let OrchestrationError::Driver(DriverError::Upstream { code, .. }) = &error
        && let Some(message) = driver.rejection(*code)
    {
        return ApiError::new(StatusCode::BAD_GATEWAY, "offline_rejected", message);
    }
    match &error {
        OrchestrationError::Driver(DriverError::Protocol(_) | DriverError::Transport(_)) => {}
        OrchestrationError::Driver(DriverError::Upstream {
            kind: vane_drivers::ErrorKind::Retryable | vane_drivers::ErrorKind::RefreshFailed,
            ..
        }) => {}
        _ => return super::upstream_call_error(error),
    }
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "offline_outcome_unknown",
        "网盘返回结果不确定，请刷新任务列表核对后再操作",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListQuery {
    #[serde(default = "first_page")]
    page: u32,
}
fn first_page() -> u32 {
    1
}

fn is_fresh(attempted: Instant) -> bool {
    attempted.elapsed() < Duration::from_secs(10)
}

pub(super) async fn list(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Query(query): Query<ListQuery>,
) -> ApiResult<Response> {
    if !(1..=1_000_000).contains(&query.page) {
        return Err(ApiError::bad_request("page must be 1..1000000"));
    }
    let app = &state.app;
    let (info, driver, cell) = account(app, AccountId::from_uuid(id)).await?;
    let mut cached = cell.lock().await;
    let snapshot = load_page(app, id, &info, driver, &mut cached, query.page).await;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(snapshot)).into_response())
}

// Share page one with the management UI. Other pages only contribute known
// vetoes. Absence from a page never proves a download has completed.
pub(crate) async fn download_holds(
    app: &App,
    id: Uuid,
    inbox: &str,
    entries: &[vane_organizer::InputEntry],
) -> ApiResult<std::collections::BTreeSet<String>> {
    let (info, driver, cell) = account(app, AccountId::from_uuid(id)).await?;
    let mut cached = cell.lock().await;
    let page = load_page(app, id, &info, driver, &mut cached, 1).await;
    if page.error.is_some() {
        return Err(ApiError::conflict("无法核实下载状态"));
    }
    let mut holds = std::collections::BTreeSet::new();
    for task in cached.pages.values().flat_map(|p| &p.snapshot.tasks) {
        if task.status == OfflineTaskStatus::Completed.as_str() {
            continue;
        }
        if let Some(file) = &task.file_id {
            holds.insert(file.clone());
        }
        if let Some(parent) = &task.wp_path_id {
            if parent != inbox {
                holds.insert(parent.clone());
            } else if task.file_id.is_none() {
                return Ok(entries.iter().map(|e| e.file_id.clone()).collect());
            }
        }
    }
    Ok(entries
        .iter()
        .filter(|e| holds.contains(&e.file_id))
        .map(|e| e.file_id.clone())
        .collect())
}

async fn load_page(
    app: &App,
    id: Uuid,
    info: &crate::AccountInfo,
    driver: &dyn CloudDownloads,
    cached: &mut Cached,
    number: u32,
) -> Page {
    if let Some(page) = cached.pages.get(&number)
        && is_fresh(page.attempted)
    {
        return page.snapshot.clone();
    }
    let attempted = Instant::now();
    let result = async {
        let _slot = slot(app).await?;
        app.upstream
            .call(
                info,
                Channel::List,
                QuotaClass::Incremental,
                Duration::from_secs(3),
                Duration::from_secs(30),
                |creds| async move { driver.offline_tasks(&creds, number).await },
            )
            .await
            .map_err(super::upstream_call_error)
    }
    .await;
    let snapshot = match result {
        Ok(page) => {
            cached.record(app, id, &page);
            Page::from(page)
        }
        Err(_) => {
            tracing::warn!(account=%id,"cloud download list unavailable");
            let mut page = cached
                .pages
                .get(&number)
                .map(|p| p.snapshot.clone())
                .unwrap_or(Page {
                    page: number,
                    page_count: None,
                    count: None,
                    next_page: None,
                    tasks: Vec::new(),
                    updated_at: None,
                    error: None,
                });
            page.error = Some("云下载任务暂时无法更新，请稍后重试或检查账号授权与冷却");
            page
        }
    };
    if cached.pages.len() >= 8
        && !cached.pages.contains_key(&number)
        && let Some(oldest) = cached
            .pages
            .iter()
            .min_by_key(|(_, p)| p.attempted)
            .map(|(key, _)| *key)
    {
        cached.pages.remove(&oldest);
    }
    cached.pages.insert(
        number,
        CachedPage {
            attempted,
            snapshot: snapshot.clone(),
        },
    );
    snapshot
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AddBody {
    urls: Vec<String>,
    #[serde(default = "root")]
    wp_path_id: String,
}
fn root() -> String {
    "0".into()
}

#[derive(Serialize)]
struct AddResult {
    index: usize,
    success: bool,
    code: u64,
    message: &'static str,
    info_hash: Option<String>,
}

pub(super) async fn add(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Result<Json<AddBody>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Response> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("invalid cloud download request"))?;
    let directory =
        FileId::new(&body.wp_path_id).map_err(|_| ApiError::bad_request("invalid wp_path_id"))?;
    let links = OfflineLinks::new(body.urls, directory)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let result = submit_links(&state.app, id, links).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}
pub(super) async fn submit_links(
    app: &App,
    id: Uuid,
    links: OfflineLinks,
) -> ApiResult<serde_json::Value> {
    let (info, driver, cell) = account(app, AccountId::from_uuid(id)).await?;
    let mut cached = cell.lock().await;
    let _slot = slot(app).await?;
    let links = &links;
    let result = app
        .upstream
        .mutate(
            &info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_secs(3),
            Duration::from_secs(30),
            |creds| async move { driver.offline_add(&creds, links).await },
        )
        .await;
    cached.pages.clear();
    let results = result
        .inspect_err(|_| tracing::warn!(account=%id,"cloud download submission error"))
        .map_err(|error| mutation_error(driver, error))?
        .into_iter()
        .map(|r| AddResult {
            index: r.index,
            success: r.success,
            code: r.code,
            info_hash: r.info_hash.map(|v| v.as_str().to_owned()),
            message: if r.success {
                "已添加"
            } else {
                driver
                    .rejection(r.code)
                    .unwrap_or("网盘未接受此链接，请核对任务列表与错误码")
            },
        })
        .collect::<Vec<_>>();
    let accepted = results.iter().filter(|r| r.success).count();
    for hash in results
        .iter()
        .filter(|r| r.success)
        .filter_map(|r| r.info_hash.as_deref())
    {
        cached.observe(hash, OfflineTaskStatus::Pending);
    }
    if accepted > 0 {
        tracing::info!(account=%id,count=accepted,"cloud download submitted");
    }
    if accepted < results.len() {
        tracing::warn!(account=%id,count=results.len()-accepted,"cloud download rejected");
    }
    Ok(serde_json::json!({"results":results}))
}

pub(super) async fn delete(
    State(state): State<Arc<AdminState>>,
    Path((id, hash)): Path<(Uuid, String)>,
) -> ApiResult<Response> {
    let hash =
        OfflineTaskHash::new(&hash).map_err(|_| ApiError::bad_request("invalid info_hash"))?;
    let app = &state.app;
    let (info, driver, cell) = account(app, AccountId::from_uuid(id)).await?;
    let mut cached = cell.lock().await;
    let _slot = slot(app).await?;
    let hash = &hash;
    let result = app
        .upstream
        .mutate(
            &info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_secs(3),
            Duration::from_secs(30),
            |creds| async move { driver.offline_delete(&creds, hash).await },
        )
        .await;
    cached.pages.clear();
    result.map_err(|error| mutation_error(driver, error))?;
    cached.active.retain(|(key, _)| key != hash.as_str());
    Ok((
        StatusCode::NO_CONTENT,
        [(header::CACHE_CONTROL, "no-store")],
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ClearBody {
    scope: String,
}

pub(super) async fn clear(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Result<Json<ClearBody>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Response> {
    let Json(body) =
        body.map_err(|_| ApiError::bad_request("invalid cloud download clear request"))?;
    let scope = body
        .scope
        .parse::<OfflineClearScope>()
        .map_err(|_| ApiError::bad_request("scope must be COMPLETED or FAILED"))?;
    let app = &state.app;
    let (info, driver, cell) = account(app, AccountId::from_uuid(id)).await?;
    let mut cached = cell.lock().await;
    let _slot = slot(app).await?;
    let result = app
        .upstream
        .mutate(
            &info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_secs(3),
            Duration::from_secs(30),
            |creds| async move { driver.offline_clear(&creds, scope).await },
        )
        .await;
    cached.pages.clear();
    result.map_err(|error| mutation_error(driver, error))?;
    Ok((
        StatusCode::NO_CONTENT,
        [(header::CACHE_CONTROL, "no-store")],
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observe_only_new_transitions_and_cope_with_missing_status() {
        use OfflineTaskStatus::*;
        let mut cache = Cached::default();
        assert!(!cache.observe("history", Completed));
        assert!(!cache.observe("old", Failed));
        assert!(!cache.observe("a", Pending));
        assert!(cache.observe("a", Downloading));
        assert!(!cache.observe("a", Downloading));
        assert!(!cache.observe("a", Unknown));
        assert!(cache.observe("a", Completed));
        assert!(!cache.observe("a", Completed));
        assert!(!cache.observe("a", Pending));
        assert!(cache.observe("a", Failed));
        for i in 0..1100 {
            cache.observe(&i.to_string(), Pending);
        }
        assert_eq!(cache.active.len(), 1024);
    }
    #[tokio::test(start_paused = true)]
    async fn offline_page_expires_exactly_ten_seconds_after_attempt() {
        let attempted = Instant::now();
        tokio::time::advance(Duration::from_millis(9999)).await;
        assert!(is_fresh(attempted));
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(!is_fresh(attempted));
    }
}
