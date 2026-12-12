//! Independently cached 115 cloud download allowances, never event Cookies.
use super::*;
use crate::{AccountDirectory, PgAccountDirectory};
use std::time::Instant;
use vane_core::enums::QuotaClass;
use vane_drivers::open115::offline::OfflineQuota;
use vane_library_adapter::Channel;

pub(crate) struct Quotas {
    entries: moka::future::Cache<(AccountId, i64), Arc<tokio::sync::Mutex<Cached>>>,
    slots: tokio::sync::Semaphore,
}

impl Default for Quotas {
    fn default() -> Self {
        Self {
            entries: moka::future::Cache::builder()
                .max_capacity(1024)
                .time_to_idle(Duration::from_secs(3600))
                .build(),
            slots: tokio::sync::Semaphore::new(4),
        }
    }
}

#[derive(Default)]
struct Cached {
    attempted: Option<Instant>,
    snapshot: Snapshot,
}

impl Cached {
    fn due(&self, refresh: bool, now: Instant) -> bool {
        self.attempted.is_none_or(|at| {
            now.duration_since(at)
                >= Duration::from_secs(if refresh || self.snapshot.error.is_some() {
                    60
                } else {
                    300
                })
        })
    }

    fn complete(&mut self, result: ApiResult<OfflineQuota>) {
        match result {
            Ok(quota) => {
                self.snapshot = Snapshot {
                    quota: Some(quota.into()),
                    updated_at: OffsetDateTime::now_utc()
                        .format(&time::format_description::well_known::Rfc3339)
                        .ok(),
                    error: None,
                }
            }
            Err(_) => {
                self.snapshot.error =
                    Some("115 云下载配额暂时无法更新，请稍后重试或检查 OpenAPI 授权")
            }
        }
    }
}

#[derive(Clone, Default, Serialize)]
struct Snapshot {
    quota: Option<Quota>,
    updated_at: Option<String>,
    error: Option<&'static str>,
}

#[derive(Clone, Serialize)]
struct Quota {
    count: Option<String>,
    used: Option<String>,
    surplus: Option<String>,
    package: Vec<Package>,
}

#[derive(Clone, Serialize)]
struct Package {
    name: Option<String>,
    count: Option<String>,
    used: Option<String>,
    surplus: Option<String>,
    expire_info: Vec<Expiry>,
}

#[derive(Clone, Serialize)]
struct Expiry {
    surplus: Option<String>,
    expires_at: Option<String>,
}

impl From<OfflineQuota> for Quota {
    fn from(quota: OfflineQuota) -> Self {
        Self {
            count: quota.count.map(|v| v.to_string()),
            used: quota.used.map(|v| v.to_string()),
            surplus: quota.surplus.map(|v| v.to_string()),
            package: quota
                .package
                .into_iter()
                .map(|p| Package {
                    name: p.name,
                    count: p.count.map(|v| v.to_string()),
                    used: p.used.map(|v| v.to_string()),
                    surplus: p.surplus.map(|v| v.to_string()),
                    expire_info: p
                        .expire_info
                        .into_iter()
                        .map(|e| Expiry {
                            surplus: e.surplus.map(|v| v.to_string()),
                            expires_at: e.expire_time.and_then(super::profiles::timestamp),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

pub(super) async fn get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    read(&state.app, AccountId::from_uuid(id), false).await
}

pub(super) async fn refresh(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    read(&state.app, AccountId::from_uuid(id), true).await
}

async fn read(app: &App, id: AccountId, refresh: bool) -> ApiResult<Response> {
    let row = account_repo::get(&app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    if row.driver_kind != DriverKind::Open115.as_str() {
        return Err(ApiError::bad_request(
            "cloud download quota requires a 115 account",
        ));
    }
    let cell = app
        .offline_quotas
        .entries
        .get_with((id, row.token_version), async {
            Arc::new(tokio::sync::Mutex::new(Cached::default()))
        })
        .await;
    let mut cached = cell.lock().await;
    if row.status != AccountStatus::Active.as_str() {
        cached.snapshot.error = Some("账号不可用，请检查 OpenAPI 授权或启用状态");
    } else if cached.due(refresh, Instant::now()) {
        cached.attempted = Some(Instant::now());
        let result = async {
            let _slot =
                tokio::time::timeout(Duration::from_secs(3), app.offline_quotas.slots.acquire())
                    .await
                    .map_err(|_| ApiError::internal("quota service busy"))?
                    .map_err(|_| ApiError::internal("quota service unavailable"))?;
            let info = PgAccountDirectory::new(app.pool.clone()).info(id).await?;
            app.upstream
                .call(
                    &info,
                    Channel::List,
                    QuotaClass::Incremental,
                    Duration::from_secs(3),
                    Duration::from_secs(30),
                    |creds| async move { app.open115.offline_quota(&creds).await },
                )
                .await
                .map_err(super::upstream_call_error)
        }
        .await;
        cached.complete(result);
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(cached.snapshot.clone()),
    )
        .into_response())
}

#[cfg(test)]
mod tests;
