use super::*;

// ---------------------------------------------------------------- accounts

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DefaultLimits {
    version: Option<Uuid>,
    limits: QuotaParams,
}

pub(super) async fn defaults(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<DefaultLimits>> {
    let mut conn = state
        .app
        .pool
        .acquire()
        .await
        .map_err(vane_db::DbError::from)?;
    let (version, limits) = vane_db::repos::settings::open115_default_limits(&mut conn).await?;
    Ok(Json(DefaultLimits {
        version,
        limits: limits.params(),
    }))
}

pub(super) async fn save_defaults(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<DefaultLimits>,
) -> ApiResult<Json<DefaultLimits>> {
    let limits =
        RateLimits::from_params(body.limits).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let version =
        vane_db::repos::settings::set_open115_default_limits(&state.app.pool, body.version, limits)
            .await?
            .ok_or_else(|| ApiError::conflict("默认限速已修改，请刷新后核对"))?;
    Ok(Json(DefaultLimits {
        version: Some(version),
        limits: limits.params(),
    }))
}

#[derive(Serialize)]
pub(super) struct AccountOut {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) driver_kind: String,
    capabilities: crate::providers::Capabilities,
    pub(super) status: String,
    pub(super) ip_scope: String,
    pub(super) limits: QuotaParams,
    #[serde(with = "time::serde::rfc3339")]
    pub(super) refresh_token_expires_at: OffsetDateTime,
    pub(super) token_version: i64,
    pub(super) quota_state: serde_json::Value,
    pub(super) events: serde_json::Value,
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
        "请通过对应网盘驱动的授权入口添加账号",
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
        let current = row.quota_params().map_err(|_| {
            ApiError::new(
                StatusCode::CONFLICT,
                "invalid_quota_config",
                "无法读取已保存的账号配额，未修改账号",
            )
        })?;
        Some(
            RateLimits::from_params(body.merged_quota(current))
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
        capabilities: app.provider(&r.driver_kind).capabilities(),
        status: r.status.clone(),
        ip_scope: r.ip_scope.clone(),
        // Keep other accounts and non-quota actions available if one row cannot decode.
        // This display fallback must never be used as the basis for a write.
        limits: r.quota_params().unwrap_or_default(),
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

pub(super) async fn drivers(State(state): State<Arc<AdminState>>) -> Json<Vec<serde_json::Value>> {
    Json(state.app.drivers.kinds().into_iter().map(|kind| {
        let name = kind.as_str();
        serde_json::json!({"driver_kind": name, "capabilities": state.app.provider(name).capabilities()})
    }).collect())
}
