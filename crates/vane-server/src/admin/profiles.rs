//! Bounded, coalesced profile reads; no cloud calls in ordinary account polling.
use super::*;
use crate::{AccountDirectory, PgAccountDirectory};
use std::time::Instant;
use vane_core::enums::QuotaClass;
use vane_drivers::UserInfo;
use vane_library_adapter::Channel;

pub(crate) struct Profiles {
    entries: moka::future::Cache<(AccountId, i64), Arc<tokio::sync::Mutex<Cached>>>,
    slots: tokio::sync::Semaphore,
}

impl Default for Profiles {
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

#[derive(Clone, Default, Serialize)]
pub(super) struct Snapshot {
    user: Option<Profile>,
    updated_at: Option<String>,
    error: Option<&'static str>,
}

#[derive(Clone, Serialize)]
struct Profile {
    user_id: String,
    nickname: Option<String>,
    is_vip: Option<bool>,
    vip_label: Option<String>,
    vip_expires_at: Option<String>,
    total_bytes: Option<String>,
    used_bytes: Option<String>,
    remaining_bytes: Option<String>,
}

pub(super) fn timestamp(value: u64) -> Option<String> {
    (value > 0)
        .then_some(value)
        .and_then(|v| i64::try_from(v).ok())
        .and_then(|v| OffsetDateTime::from_unix_timestamp(v).ok())
        .and_then(|v| {
            v.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
}

impl From<UserInfo> for Profile {
    fn from(user: UserInfo) -> Self {
        Self {
            user_id: user.user_id,
            nickname: user.nickname,
            is_vip: user.is_vip,
            vip_label: user.vip_label,
            vip_expires_at: user.vip_expires_at.and_then(timestamp),
            total_bytes: user.total_bytes.map(|v| v.to_string()),
            used_bytes: user.used_bytes.map(|v| v.to_string()),
            remaining_bytes: user.remaining_bytes.map(|v| v.to_string()),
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
    // A new token version cannot reuse the previous identity after reauthorization.
    let cell = app
        .profiles
        .entries
        .get_with((id, row.token_version), async {
            Arc::new(tokio::sync::Mutex::new(Cached::default()))
        })
        .await;
    let mut cached = cell.lock().await;
    if row.status != AccountStatus::Active.as_str() {
        cached.snapshot.error = Some("账号不可用，请检查授权或启用状态");
    } else if cached.attempted.is_none_or(|at| {
        at.elapsed()
            >= Duration::from_secs(if refresh || cached.snapshot.error.is_some() {
                60
            } else {
                300
            })
    }) {
        cached.attempted = Some(Instant::now());
        let result: ApiResult<UserInfo> = async {
            let _slot = tokio::time::timeout(Duration::from_secs(3), app.profiles.slots.acquire())
                .await
                .map_err(|_| ApiError::internal("profile service busy"))?
                .map_err(|_| ApiError::internal("profile service unavailable"))?;
            let info = PgAccountDirectory::new(app.pool.clone()).info(id).await?;
            let driver = app
                .drivers
                .get(info.driver_kind())
                .ok_or_else(|| ApiError::internal("driver unavailable"))?;
            let driver = driver.as_ref();
            app.upstream
                .call(
                    &info,
                    Channel::List,
                    QuotaClass::Incremental,
                    Duration::from_secs(3),
                    Duration::from_secs(30),
                    |creds| async move { driver.probe(&creds).await },
                )
                .await
                .map_err(super::upstream_call_error)
        }
        .await;
        match result {
            Ok(user) => {
                // Pin the current verified identity; a concurrent
                // Token rotation rejects this old version without overwriting identity.
                if row.driver_kind == DriverKind::Open115.as_str() {
                    let _ = vane_db::repos::account_auth::bind_identity(
                        &app.pool,
                        id,
                        row.token_version,
                        &user.user_id,
                    )
                    .await;
                }
                cached.snapshot = Snapshot {
                    user: Some(user.into()),
                    updated_at: OffsetDateTime::now_utc()
                        .format(&time::format_description::well_known::Rfc3339)
                        .ok(),
                    error: None,
                }
            }
            _ => cached.snapshot.error = Some("115 资料暂时无法更新，请稍后重试或检查账号授权"),
        }
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(cached.snapshot.clone()),
    )
        .into_response())
}
