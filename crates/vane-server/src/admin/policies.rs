//! Operator policy API. GET returns configuration presence, never receiver secrets.
use super::*;
use crate::operator::{Overrides, RetentionInput, encode_notification};
use vane_core::{
    alert::AlertFormat,
    operator::{NotificationPolicy, PolicyKind, RunRetention},
    playback_policy::{DirectLinkRewrite, DirectLinkRewrites, PlaybackPolicy, PlaybackRule},
};
use vane_db::repos::{route_config, settings};

struct Stored {
    revision: u64,
    overrides: Overrides,
}

async fn stored(app: &App) -> ApiResult<Stored> {
    let mut tx = app.pool.begin().await.map_err(DbError::from)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;
    let revision = route_config::revision_in_tx(&mut tx).await?;
    let rows = settings::policies_in_tx(&mut tx).await?;
    tx.commit().await.map_err(DbError::from)?;
    let overrides = Overrides::decode(rows, &app.key)
        .map_err(|_| ApiError::internal("保存的策略无法验证，请检查配置和主密钥"))?;
    Ok(Stored {
        revision,
        overrides,
    })
}

#[derive(Serialize)]
struct Setting<T> {
    source: &'static str,
    version: Option<Uuid>,
    value: T,
}

fn setting<T>(stored: &Stored, kind: PolicyKind, value: T) -> Setting<T> {
    let entry = stored.overrides.entry(kind);
    Setting {
        source: if entry.is_some() {
            "database"
        } else {
            "startup"
        },
        version: entry.map(|entry| entry.id),
        value,
    }
}

#[derive(Serialize)]
struct NotificationView {
    enabled: bool,
    format: AlertFormat,
    url_configured: bool,
    recipient_configured: bool,
    notify_sync_completed: bool,
    notify_organizer_completed: bool,
}

pub(super) async fn get(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    let stored = stored(&state.app).await?;
    let unfinished =
        vane_db::repos::organizer_executions::unfinished_count(&state.app.pool).await?;
    let refresh_pending = vane_db::repos::media_refresh::pending_count(&state.app.pool).await?;
    let _gate = state
        .app
        .operator
        .gate
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let startup = state.app.operator.startup();
    let effective = stored.overrides.effective(&startup);
    let notification = stored
        .overrides
        .notifications(&startup)
        .map_err(|_| ApiError::internal("通知配置无法验证"))?;
    let snapshot = crate::sidecar::Snapshot::capture(&state.app.proxy);
    let core_revision = snapshot.config_revision;
    let core_applied = core_revision == stored.revision;
    let etag = snapshot
        .encoded()
        .ok()
        .map(|bytes| format!("\"{}\"", blake3::hash(&bytes).to_hex()));
    let proxies: Vec<_> = state.app.nodes.active().into_iter().map(|node| serde_json::json!({
        "node_id":node.node_id,
        "applied":core_applied && etag.is_some() && node.applied_snapshot_etag == etag,
        "last_seen_at":node.last_seen_at.format(&time::format_description::well_known::Rfc3339).ok()})).collect();
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(serde_json::json!({
        "revision":stored.revision.to_string(),
        "notifications":setting(&stored, PolicyKind::Notifications, NotificationView {
            enabled:notification.enabled(),
            format:notification.format(),
            url_configured:notification.url().is_some(),
            recipient_configured:notification.recipient().is_some(),
            notify_sync_completed:notification.notify_sync_completed(),
            notify_organizer_completed:notification.notify_organizer_completed(),
        }),
        "playback_rules":setting(&stored, PolicyKind::PlaybackRules, effective.playback_rules.rules()),
        "direct_link_rewrites":setting(&stored, PolicyKind::DirectLinkRewrites, effective.direct_link_rewrites.rules()),
        "retention":setting(&stored, PolicyKind::Retention, RetentionInput { days:effective.sync_runs_retention_days,count:effective.sync_runs_retention_count }),
        "resources":setting(&stored, PolicyKind::Resources, effective.resources),
        "resource_usage":state.app.background.snapshot(),
        "cloud_usage":state.app.traffic.snapshot(),
        "refresh_pending":refresh_pending,
        "organizer_backlog":{"used":unfinished,"limit":effective.resources.params().organizer_unfinished},
        "effect":{"core_applied":core_applied,"core_revision":core_revision.to_string(),"proxies":proxies}}))).into_response())
}

#[derive(Default)]
enum SecretUpdate {
    #[default]
    Keep,
    Clear,
    Replace(SecretString),
}
impl<'de> Deserialize<'de> for SecretUpdate {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Option::<String>::deserialize(deserializer)? {
            Some(value) => Self::Replace(SecretString::new(value)),
            None => Self::Clear,
        })
    }
}
impl SecretUpdate {
    fn resolve(self, old: Option<&SecretString>) -> Option<SecretString> {
        match self {
            Self::Keep => old.cloned(),
            Self::Clear => None,
            Self::Replace(value) => Some(value),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NotificationInput {
    enabled: bool,
    format: AlertFormat,
    #[serde(default)]
    url: SecretUpdate,
    #[serde(default)]
    recipient: SecretUpdate,
    #[serde(default)]
    notify_sync_completed: bool,
    #[serde(default)]
    notify_organizer_completed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    #[serde(deserialize_with = "expected_version")]
    expected_version: Option<Uuid>,
    value: serde_json::Value,
}

fn expected_version<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Uuid>, D::Error> {
    Option::deserialize(d)
}

fn kind(raw: &str) -> ApiResult<PolicyKind> {
    PolicyKind::ALL
        .into_iter()
        .find(|kind| kind.as_str() == raw)
        .ok_or_else(|| ApiError::not_found("策略不存在"))
}

fn changed() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "settings_changed",
        "该策略已被修改，请重新读取并核对后再保存",
    )
}

pub(super) async fn put(
    State(state): State<Arc<AdminState>>,
    Path(raw): Path<String>,
    body: Result<Json<Update>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Response> {
    let kind = kind(&raw)?;
    let Json(body) = body.map_err(|_| ApiError::bad_request("设置格式不正确"))?;
    let stored = stored(&state.app).await?;
    if stored.overrides.entry(kind).map(|entry| entry.id) != body.expected_version {
        return Err(changed());
    }
    let invalid = || ApiError::bad_request("策略内容无效，请检查格式、数量、URL、CIDR 和数值范围");
    let id = Uuid::now_v7();
    let value = match kind {
        PolicyKind::Notifications => {
            let raw: NotificationInput =
                serde_json::from_value(body.value).map_err(|_| invalid())?;
            let old = stored
                .overrides
                .notifications(&state.app.operator.startup())
                .map_err(|_| ApiError::internal("通知配置无法验证"))?;
            let value = NotificationPolicy::new(
                raw.enabled,
                raw.format,
                raw.url.resolve(old.url()),
                raw.recipient.resolve(old.recipient()),
            )
            .map_err(|_| invalid())?
            .with_events(raw.notify_sync_completed, raw.notify_organizer_completed);
            encode_notification(id, &value, &state.app.key).map_err(ApiError::internal)?
        }
        PolicyKind::PlaybackRules => {
            let raw: Vec<PlaybackRule> =
                serde_json::from_value(body.value).map_err(|_| invalid())?;
            let rules = PlaybackPolicy::new(raw).map_err(|_| invalid())?;
            serde_json::to_string(rules.rules()).map_err(|_| invalid())?
        }
        PolicyKind::DirectLinkRewrites => {
            let raw: Vec<DirectLinkRewrite> =
                serde_json::from_value(body.value).map_err(|_| invalid())?;
            let rules = DirectLinkRewrites::new(raw).map_err(|_| invalid())?;
            serde_json::to_string(rules.rules()).map_err(|_| invalid())?
        }
        PolicyKind::Resources => {
            let value: vane_core::resources::ResourcePolicy =
                serde_json::from_value(body.value).map_err(|_| invalid())?;
            serde_json::to_string(&value).map_err(|_| invalid())?
        }
        PolicyKind::Retention => {
            let raw: RetentionInput = serde_json::from_value(body.value).map_err(|_| invalid())?;
            let value = RunRetention::new(raw.days, raw.count).map_err(|_| invalid())?;
            serde_json::to_string(&value).map_err(|_| invalid())?
        }
    };
    if !settings::set_policy(
        &state.app.pool,
        kind,
        body.expected_version,
        Some((id, value)),
    )
    .await?
    {
        return Err(changed());
    }
    if state.app.reload_servers().await.is_err() {
        tracing::warn!("operator policy saved; application pending");
    }
    get(State(state)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Expected {
    #[serde(deserialize_with = "expected_version")]
    expected_version: Option<Uuid>,
}

pub(super) async fn reset(
    State(state): State<Arc<AdminState>>,
    Path(raw): Path<String>,
    body: Result<Json<Expected>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Response> {
    let kind = kind(&raw)?;
    let Json(body) = body.map_err(|_| ApiError::bad_request("设置格式不正确"))?;
    if !settings::set_policy(&state.app.pool, kind, body.expected_version, None).await? {
        return Err(changed());
    }
    if state.app.reload_servers().await.is_err() {
        tracing::warn!("operator policy reset; application pending");
    }
    get(State(state)).await
}

pub(super) async fn test_notification(
    State(state): State<Arc<AdminState>>,
    body: Result<Json<Expected>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Response> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("设置格式不正确"))?;
    let stored = stored(&state.app).await?;
    if stored
        .overrides
        .entry(PolicyKind::Notifications)
        .map(|entry| entry.id)
        != body.expected_version
    {
        return Err(changed());
    }
    if state.app.proxy.snapshot().config_revision != stored.revision {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "settings_pending",
            "通知配置正在生效，请稍后重试",
        ));
    }
    let _permit = state
        .app
        .operator
        .notification_test
        .try_acquire()
        .map_err(|_| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "notification_test_busy",
                "已有通知测试正在发送",
            )
        })?;
    {
        let now = tokio::time::Instant::now();
        let mut next = state
            .app
            .operator
            .next_notification_test
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if next.is_some_and(|next| next > now) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "notification_test_limited",
                "通知测试至少间隔 5 秒",
            ));
        }
        *next = Some(now + Duration::from_secs(5));
    }
    let notification = stored
        .overrides
        .notifications(&state.app.operator.startup())
        .map_err(|_| ApiError::internal("通知配置无法验证"))?;
    let tested_at = time::OffsetDateTime::now_utc();
    let result = crate::alerts::test_notification(&state.http, &notification).await;
    let mut result =
        serde_json::to_value(result).map_err(|_| ApiError::internal("通知测试回执无法编码"))?;
    result["settings_version"] = serde_json::json!(body.expected_version);
    result["tested_at"] = serde_json::json!(
        tested_at
            .format(&time::format_description::well_known::Rfc3339)
            .ok()
    );
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}
