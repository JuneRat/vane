use super::*;

// ---------------------------------------------------------------- accounts

/// `accounts.quota_config` as served to clients: the Phase 1 QPS pair plus the
/// Phase 2 three-channel knobs (architecture.md §5.3). Same flat snake_case
/// shape as the JSONB column.
#[derive(Serialize)]
pub(super) struct LimitsOut {
    pub(super) list_qps: f32,
    pub(super) downurl_qps: f32,
    pub(super) qpm: u32,
    pub(super) qph: u32,
    pub(super) p0_reserve_ratio: f32,
    pub(super) p2_max_hour_utilization: f32,
    pub(super) sync_cooldown_secs: u64,
    pub(super) playback_cooldown_secs: u64,
}

impl From<QuotaParams> for LimitsOut {
    fn from(p: QuotaParams) -> Self {
        Self {
            list_qps: p.list_qps,
            downurl_qps: p.downurl_qps,
            qpm: p.qpm,
            qph: p.qph,
            p0_reserve_ratio: p.p0_reserve_ratio,
            p2_max_hour_utilization: p.p2_max_hour_utilization,
            sync_cooldown_secs: p.sync_cooldown_secs,
            playback_cooldown_secs: p.playback_cooldown_secs,
        }
    }
}

#[derive(Serialize)]
pub(super) struct AccountOut {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) driver_kind: String,
    pub(super) status: String,
    pub(super) ip_scope: String,
    pub(super) limits: LimitsOut,
    #[serde(with = "time::serde::rfc3339")]
    pub(super) refresh_token_expires_at: OffsetDateTime,
    pub(super) token_version: i64,
    pub(super) quota_state: serde_json::Value,
    pub(super) events: serde_json::Value,
}

pub(super) fn limits_of(row: &AccountRow) -> LimitsOut {
    // The stored value is echoed as-is — even one that no longer validates —
    // so an administrator can see exactly what is wrong; only a body that
    // does not even decode is shown as the documented defaults. Writes always
    // go through `RateLimits::from_params`, so this path never persists a bad
    // value.
    serde_json::from_value::<vane_db::json::QuotaConfigJson>(row.quota_config.clone())
        .ok()
        .map(|q| LimitsOut::from(q.to_params()))
        .unwrap_or_else(|| LimitsOut::from(QuotaParams::DEFAULT))
}

/// The raw stored parameters, for PATCH merging.
pub(super) fn params_of(row: &AccountRow) -> QuotaParams {
    serde_json::from_value::<vane_db::json::QuotaConfigJson>(row.quota_config.clone())
        .map(|q| q.to_params())
        .unwrap_or_default()
}

pub(super) async fn accounts_list(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<Vec<AccountOut>>> {
    let rows = account_repo::list(&state.app.pool).await?;
    let mut quotas = vane_db::repos::console::quotas(&state.app.pool).await?;
    let mut events = vane_db::repos::console::account_events(&state.app.pool).await?;
    Ok(Json(
        rows.iter()
            .map(|r| {
                account_snapshot(
                    &state.app,
                    r,
                    quotas.remove(&r.id),
                    events.remove(&r.id).unwrap_or_default(),
                )
            })
            .collect(),
    ))
}

pub(super) async fn account_get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<AccountOut>> {
    let row = account_repo::get(&state.app.pool, AccountId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    Ok(Json(account_out(&state.app, &row).await?))
}

pub(super) async fn accounts_create() -> ApiResult<Json<serde_json::Value>> {
    Err(ApiError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "accounts are created only by POST /api/v1/accounts/115/device-code + poll after a successful authorization",
    ))
}

#[derive(Deserialize)]
pub(super) struct AccountPatch {
    pub(super) name: Option<String>,
    pub(super) status: Option<String>,
    pub(super) ip_scope: Option<String>,
    // `quota_config`: every key optional; absent keys keep their stored value.
    pub(super) list_qps: Option<f32>,
    pub(super) downurl_qps: Option<f32>,
    pub(super) qpm: Option<u32>,
    pub(super) qph: Option<u32>,
    pub(super) p0_reserve_ratio: Option<f32>,
    pub(super) p2_max_hour_utilization: Option<f32>,
    pub(super) sync_cooldown_secs: Option<u64>,
    pub(super) playback_cooldown_secs: Option<u64>,
    /// Anything else the client sent. Quota keys are accepted **flat** only
    /// (`{"qpm": 30}`); a body shaped like the response (`{"limits": {...}}`)
    /// must not be ignored silently — that would answer 200 and write nothing.
    #[serde(flatten)]
    pub(super) unknown: serde_json::Map<String, serde_json::Value>,
}

impl AccountPatch {
    /// Reject unexpected keys before anything is validated or written.
    pub(super) fn check_known(&self) -> ApiResult<()> {
        if self.unknown.is_empty() {
            return Ok(());
        }
        let mut keys: Vec<&str> = self.unknown.keys().map(String::as_str).collect();
        keys.sort_unstable();
        Err(ApiError::bad_request(format!(
            "unknown field(s) {} for an account; quota keys are sent flat ({{\"qpm\": 30}}), not nested under `limits`",
            keys.iter()
                .map(|k| format!("{k:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        )))
    }

    /// Whether the patch touches `quota_config` at all.
    pub(super) fn touches_quota(&self) -> bool {
        [
            self.list_qps.is_some(),
            self.downurl_qps.is_some(),
            self.qpm.is_some(),
            self.qph.is_some(),
            self.p0_reserve_ratio.is_some(),
            self.p2_max_hour_utilization.is_some(),
            self.sync_cooldown_secs.is_some(),
            self.playback_cooldown_secs.is_some(),
        ]
        .into_iter()
        .any(|b| b)
    }

    /// Merge onto the stored parameters (absent keys keep their value).
    pub(super) fn merged_quota(&self, current: QuotaParams) -> QuotaParams {
        QuotaParams {
            list_qps: self.list_qps.unwrap_or(current.list_qps),
            downurl_qps: self.downurl_qps.unwrap_or(current.downurl_qps),
            qpm: self.qpm.unwrap_or(current.qpm),
            qph: self.qph.unwrap_or(current.qph),
            p0_reserve_ratio: self.p0_reserve_ratio.unwrap_or(current.p0_reserve_ratio),
            p2_max_hour_utilization: self
                .p2_max_hour_utilization
                .unwrap_or(current.p2_max_hour_utilization),
            sync_cooldown_secs: self
                .sync_cooldown_secs
                .unwrap_or(current.sync_cooldown_secs),
            playback_cooldown_secs: self
                .playback_cooldown_secs
                .unwrap_or(current.playback_cooldown_secs),
        }
    }
}

pub(super) async fn account_patch(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<AccountPatch>,
) -> ApiResult<Json<AccountOut>> {
    // A mis-shaped body (e.g. the nested `limits` of the response shape) is
    // refused loudly instead of answering 200 with nothing written.
    body.check_known()?;
    let account_id = AccountId::from_uuid(id);
    let mut tx = state.app.pool.begin().await.map_err(DbError::from)?;
    let row = account_repo::get_for_update(&mut tx, account_id)
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    // Validate every field before the first write so a 400 never leaves a
    // partially applied patch behind.
    let name = match body.name.as_deref().map(str::trim) {
        Some("") => return Err(ApiError::bad_request("name must not be empty")),
        Some(n) if n.chars().count() > 128 || n.chars().any(char::is_control) => {
            return Err(ApiError::bad_request(
                "name must be 1..=128 characters without control characters",
            ));
        }
        Some(n) => Some(n.to_owned()),
        None => None,
    };
    let status = body
        .status
        .as_deref()
        .map(parse_enum::<AccountStatus>)
        .transpose()?;
    let scope = body
        .ip_scope
        .as_deref()
        .map(parse_enum::<IpScope>)
        .transpose()?;
    let limits = if body.touches_quota() {
        Some(
            RateLimits::from_params(body.merged_quota(params_of(&row)))
                .map_err(|e| ApiError::bad_request(e.to_string()))?,
        )
    } else {
        None
    };
    if status == Some(AccountStatus::ReauthRequired) {
        return Err(ApiError::bad_request("status must be ACTIVE or DISABLED"));
    }
    // Preserve the reauthorization requirement through disable/enable attempts.
    if status.is_some()
        && (row.status == AccountStatus::ReauthRequired.as_str()
            || (status == Some(AccountStatus::Active)
                && row.refresh_token_expires_at <= OffsetDateTime::now_utc()))
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "reauth_required",
            "请先重新扫码授权账号",
        ));
    }
    let row =
        account_repo::patch_locked(&mut tx, account_id, name.as_deref(), status, scope, limits)
            .await?;
    tx.commit().await.map_err(DbError::from)?;
    if let Some(l) = limits {
        state
            .app
            .governor
            .configure_versioned(account_id, row.quota_revision()?, l);
    }
    Ok(Json(account_out(&state.app, &row).await?))
}

pub(super) async fn account_out(app: &App, r: &AccountRow) -> ApiResult<AccountOut> {
    let id = AccountId::from_uuid(r.id);
    let stored = account_repo::quota_state(&app.pool, id).await?;
    Ok(account_snapshot(
        app,
        r,
        stored,
        events::view(app, r.id).await?,
    ))
}
pub(super) fn account_snapshot(
    app: &App,
    r: &AccountRow,
    stored: Option<vane_db::rows::AccountQuotaStateRow>,
    events: serde_json::Value,
) -> AccountOut {
    let id = AccountId::from_uuid(r.id);
    let date = |when: Option<OffsetDateTime>| {
        when.and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
    };
    let quota_state = serde_json::json!({
        "refresh_cooldown_until": date(stored.as_ref().and_then(|q| q.refresh_cooldown_until)),
        "sync_cooldown_until": date(stored.as_ref().and_then(|q| q.sync_cooldown_until)),
        "playback_cooldown_until": date(stored.as_ref().and_then(|q| q.playback_cooldown_until)),
        "window_snapshot": app.governor.snapshot(id).or_else(|| stored.map(|q| q.window_snapshot))
    });
    AccountOut {
        events,
        quota_state,
        id: r.id,
        name: r.name.clone(),
        driver_kind: r.driver_kind.clone(),
        status: r.status.clone(),
        ip_scope: r.ip_scope.clone(),
        limits: limits_of(r),
        refresh_token_expires_at: r.refresh_token_expires_at,
        token_version: r.token_version,
    }
}

pub(super) async fn account_delete(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let account_id = AccountId::from_uuid(id);
    if account_repo::get(&state.app.pool, account_id)
        .await?
        .is_none()
    {
        return Err(ApiError::not_found("account"));
    }
    let tasks = sync_tasks::list_for_account(&state.app.pool, account_id).await?;
    if !tasks.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "account_has_tasks",
            format!(
                "account still owns {} task(s); delete them first",
                tasks.len()
            ),
        ));
    }
    account_repo::delete(&state.app.pool, account_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------- 115 device flow

#[derive(Deserialize)]
pub(super) struct DeviceCodeRequest {
    pub(super) account_name: String,
    #[serde(default)]
    pub(super) target_account_id: Option<Uuid>,
}

#[derive(Serialize)]
pub(super) struct DeviceCodeResponse {
    pub(super) session_id: String,
    pub(super) qrcode_content: String,
    #[serde(with = "time::serde::rfc3339")]
    pub(super) expires_at: OffsetDateTime,
}

pub(super) async fn device_code(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<DeviceCodeRequest>,
) -> ApiResult<Json<DeviceCodeResponse>> {
    if body.account_name.trim().is_empty() {
        return Err(ApiError::bad_request("account_name must not be empty"));
    }
    let app_id = settings::effective_app_id(&state.app)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "app_id_required",
                "请先在全局设置中配置 115 App ID",
            )
        })?;
    let view = state
        .app
        .sessions
        .start(
            Arc::clone(&state.app.open115),
            state.app.pool.clone(),
            Arc::clone(&state.app.key),
            app_id,
            body.account_name,
            body.target_account_id.map(AccountId::from_uuid),
        )
        .await?;
    Ok(Json(DeviceCodeResponse {
        session_id: view.session_id,
        qrcode_content: view
            .qrcode_content
            .ok_or_else(|| ApiError::internal("session without QR content"))?,
        expires_at: view.expires_at,
    }))
}

#[derive(Deserialize)]
pub(super) struct PollRequest {
    pub(super) session_id: String,
}

pub(super) async fn device_poll(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<PollRequest>,
) -> ApiResult<Json<SessionView>> {
    state
        .app
        .sessions
        .get(&body.session_id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("session expired or unknown"))
}
