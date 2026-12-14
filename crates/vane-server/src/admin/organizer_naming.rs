//! Naming suggestions and edits create immutable successor previews.
use super::*;
use crate::ai_naming::{ChatNamingProvider, ProviderConfig, ResponseMode};
use serde_json::{Value, json};
use vane_db::repos::{organizer as repo, settings};
use vane_organizer::{
    ItemStatus, NamingCandidate, NamingOrigin, NamingProvider, OrganizerEngine, OrganizerPlan,
};

pub(super) async fn get_settings(State(state): State<Arc<AdminState>>) -> ApiResult<Json<Value>> {
    let mut providers = Vec::new();
    for (slot, id, value) in settings::ai_providers(&state.app.pool).await? {
        let cfg = ProviderConfig::open(id, &value, &state.app.key).map_err(ApiError::internal)?;
        providers.push(json!({"slot":slot,"version":id,"endpoint":cfg.endpoint,"model":cfg.model,"response_mode":cfg.response_mode,"local":cfg.local(),"api_key_configured":true}));
    }
    let mut value=providers.iter().find(|v|v["slot"]==1).cloned().unwrap_or_else(||json!({"slot":1,"version":null,"endpoint":"","model":"","response_mode":ResponseMode::default(),"api_key_configured":false}));
    value["providers"] = Value::Array(providers);
    Ok(Json(value))
}
fn first_slot() -> u8 {
    1
}
fn checked_slot(slot: u8) -> ApiResult<u8> {
    if (1..=8).contains(&slot) {
        Ok(slot)
    } else {
        Err(ApiError::bad_request("服务编号须为 1–8"))
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProviderUpdate {
    #[serde(default = "first_slot")]
    slot: u8,
    expected_version: Option<Uuid>,
    endpoint: String,
    model: String,
    api_key: Option<String>,
    #[serde(default)]
    response_mode: ResponseMode,
}
async fn prepare_settings(app: &App, body: ProviderUpdate) -> ApiResult<ProviderConfig> {
    let stored = settings::ai_slot(&app.pool, checked_slot(body.slot)?).await?;
    if stored.as_ref().map(|s| s.0) != body.expected_version {
        return Err(ApiError::conflict("AI 接口设置已变化，请重新读取"));
    }
    let key = match body.api_key {
        Some(v) => v,
        None => match stored {
            Some((id, value)) => {
                let saved =
                    ProviderConfig::open(id, &value, &app.key).map_err(ApiError::internal)?;
                if reqwest::Url::parse(&body.endpoint)
                    .ok()
                    .as_ref()
                    .map(|url| url.as_str())
                    != Some(saved.endpoint.as_str())
                {
                    return Err(ApiError::bad_request("更改接口地址后请重新输入密钥"));
                }
                saved.api_key.expose().to_owned()
            }
            None => return Err(ApiError::bad_request("首次配置需要 API Key")),
        },
    };
    ProviderConfig::new(body.endpoint, body.model, key)
        .map(|cfg| cfg.with_response_mode(body.response_mode))
        .map_err(ApiError::bad_request)
}

pub(super) async fn put_settings(
    State(state): State<Arc<AdminState>>,
    body: Result<Json<ProviderUpdate>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("AI 接口设置格式错误"))?;
    let slot = body.slot;
    let expected_version = body.expected_version;
    let cfg = prepare_settings(&state.app, body).await?;
    let id = Uuid::now_v7();
    let sealed = cfg.seal(id, &state.app.key).map_err(ApiError::internal)?;
    if !settings::set_ai_slot(&state.app.pool, slot, expected_version, Some((id, sealed))).await? {
        return Err(ApiError::conflict("AI 接口设置已变化，请重新读取"));
    }
    get_settings(State(state)).await
}

/// Explicit, bounded synthetic request. Never saves a setting or a naming preview.
pub(super) async fn test_settings(
    State(state): State<Arc<AdminState>>,
    body: Result<Json<ProviderUpdate>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("AI 接口测试格式错误"))?;
    let slot = body.slot;
    let expected_version = body.expected_version;
    let cfg = prepare_settings(&state.app, body).await?;
    let provider = ChatNamingProvider::new(cfg).map_err(ApiError::internal)?;
    let _permit = state.app.operator.ai_test.try_acquire().map_err(|_| {
        ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "ai_test_busy",
            "已有 AI 接口测试正在发送",
        )
    })?;
    {
        let now = tokio::time::Instant::now();
        let mut next = state
            .app
            .operator
            .next_ai_test
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if next.is_some_and(|next| next > now) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "ai_test_limited",
                "AI 接口测试至少间隔 5 秒",
            ));
        }
        *next = Some(now + Duration::from_secs(5));
    }
    let result = provider.test().await;
    if settings::ai_slot(&state.app.pool, slot)
        .await?
        .as_ref()
        .map(|s| s.0)
        != expected_version
    {
        return Err(ApiError::conflict("AI 接口设置已变化，请重新读取"));
    }
    let mut result =
        serde_json::to_value(result).map_err(|_| ApiError::internal("AI 测试回执无法编码"))?;
    result["settings_version"] = json!(expected_version);
    Ok(Json(result))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProviderDelete {
    #[serde(default = "first_slot")]
    slot: u8,
    expected_version: Option<Uuid>,
}
pub(super) async fn delete_settings(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<ProviderDelete>,
) -> ApiResult<Json<Value>> {
    if !settings::set_ai_slot(
        &state.app.pool,
        checked_slot(body.slot)?,
        body.expected_version,
        None,
    )
    .await?
    {
        return Err(ApiError::conflict("AI 接口设置已变化，请重新读取"));
    }
    get_settings(State(state)).await
}

pub(super) async fn enhance(app: &App, plan: &OrganizerPlan) -> ApiResult<OrganizerPlan> {
    if !plan.snapshot().config.ai_fallback_enabled {
        return Ok(plan.clone());
    }
    let groups = plan.ai_naming_groups();
    if groups.is_empty() {
        return Ok(plan.clone());
    }
    let profile = plan
        .snapshot()
        .config
        .naming_profile
        .as_ref()
        .ok_or_else(|| ApiError::internal("AI 命名方案缺失"))?;
    let config = &plan.snapshot().config;
    let stored = settings::ai_providers(&app.pool)
        .await?
        .into_iter()
        .find(|(_, id, _)| Some(*id) == config.ai_provider_version);
    let mut next = plan.clone();
    let mut issues = plan.snapshot().naming_issues.clone();
    let mut reason = "provider_unconfigured";
    let selected = if let Some((slot, id, value)) = stored {
        let cfg = ProviderConfig::open(id, &value, &app.key).map_err(ApiError::internal)?;
        if config.ai_allow_external || cfg.local() {
            Some((slot, id, cfg))
        } else {
            reason = "provider_not_local";
            None
        }
    } else {
        None
    };
    if let Some((slot, id, cfg)) = selected {
        let provider = ChatNamingProvider::new(cfg).map_err(ApiError::internal)?;
        let result = provider
            .suggest(profile, &groups, &plan.snapshot().naming_candidates)
            .await;
        if settings::ai_slot(&app.pool, slot as u8)
            .await?
            .as_ref()
            .map(|s| s.0)
            != Some(id)
        {
            return Err(ApiError::conflict("AI 接口设置已变化，请重新生成候选"));
        }
        for g in &groups {
            issues.remove(&g.source_id);
        }
        issues.extend(result.issues);
        for candidate in result.candidates {
            let group = groups
                .iter()
                .find(|g| g.videos.iter().any(|v| v.file_id == candidate.file_id));
            match next.with_naming_candidates(vec![candidate]) {
                Ok(updated) => next = updated,
                Err(_) => {
                    if let Some(g) = group {
                        issues.insert(g.source_id.clone(), "invalid_result".into());
                    }
                }
            }
        }
    } else {
        for group in &groups {
            issues.insert(group.source_id.clone(), reason.into());
        }
    }
    for group in next.naming_groups() {
        if group.status == ItemStatus::Ready {
            issues.remove(&group.source_id);
        }
    }
    let s = next.snapshot().clone();
    OrganizerEngine::with_video_extensions(s.config, &s.video_extensions)
        .and_then(|e| {
            e.plan_with_candidates(
                s.entries,
                s.existing_target_names,
                s.binding,
                s.naming_candidates,
                issues,
            )
        })
        .map_err(|_| ApiError::internal("命名候选无法重建"))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    plan_hash: String,
    #[serde(default)]
    edits: Vec<ManualEdit>,
    #[serde(default)]
    retry_ai: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManualEdit {
    file_id: String,
    folder_name: String,
    file_stem: String,
}
pub(super) async fn edit(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Result<Json<Edit>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("命名修改格式错误"))?;
    if body.edits.len() > 256 || (body.edits.is_empty() && !body.retry_ai) {
        return Err(ApiError::bad_request("请选择修改或重试命名失败项"));
    }
    let _permit = organizer::organizer_admission(&state.app).await?;
    let (owner, _) = repo::get_plan(&state.app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("run"))?;
    organizer::locked(&state.app, owner, async {
        let (_, plan) = repo::get_plan(&state.app.pool, id)
            .await?
            .ok_or_else(|| ApiError::not_found("run"))?;
        if plan.hash() != body.plan_hash {
            return Err(ApiError::conflict("预演摘要已变化，请重新读取"));
        }
        if repo::superseded_by(&state.app.pool, id).await?.is_some()
            || vane_db::repos::organizer_executions::for_preview(&state.app.pool, id)
                .await?
                .is_some()
        {
            return Err(ApiError::conflict("此预演已被替代或消费，请读取当前计划"));
        }
        let rule = repo::get(&state.app.pool, owner)
            .await?
            .ok_or_else(|| ApiError::not_found("rule"))?
            .rule()?;
        if !rule.runnable()
            || rule
                .binding()
                .map_err(|_| ApiError::internal("整理规则无法验证"))?
                .rule_hash
                != plan
                    .snapshot()
                    .binding
                    .as_ref()
                    .ok_or_else(|| ApiError::internal("预演绑定缺失"))?
                    .rule_hash
        {
            return Err(ApiError::conflict("整理规则已变化，请重新扫描预演"));
        }
        let candidates = body
            .edits
            .into_iter()
            .map(|e| NamingCandidate {
                file_id: e.file_id,
                folder_name: e.folder_name,
                file_stem: e.file_stem,
                origin: NamingOrigin::Manual,
                fields: Default::default(),
                model: None,
                prompt_hash: None,
            })
            .collect();
        let mut next = plan
            .with_naming_candidates(candidates)
            .map_err(|_| ApiError::bad_request("命名候选无效，请检查视频身份、名称和重复项"))?;
        if body.retry_ai {
            next = enhance(&state.app, &next).await?;
        }
        let new_id = repo::save_successor(&state.app.pool, owner, id, &next).await?;
        Ok(Json(organizer::plan_view(
            crate::organizer_execution::write_enabled(&state.app).await?,
            new_id,
            owner,
            &next,
        )))
    })
    .await
}
