//! Preview-first organizer APIs; execution is scoped to a plan or a reviewed inbox.
use super::organizer_naming::{ManualEdit, apply_edits};
use super::*;
use vane_db::repos::recovery;

use crate::organizer_workflow::{self as workflow, IsolationCheck, WorkflowError};
pub(super) use workflow::{check_task, locked, organizer_admission, verify_task};

use axum::extract::rejection::JsonRejection;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use vane_db::repos::organizer as repo;
use vane_organizer::{
    ExecutionJournal, InputEntry, ItemStatus, OrganizerEngine, OrganizerError, OrganizerPlan,
    OrganizerRule, OrganizerRuleConfig, OrganizerRuleParams,
};

impl From<WorkflowError> for ApiError {
    fn from(error: WorkflowError) -> Self {
        match error {
            WorkflowError::Database(e) => e.into(),
            WorkflowError::Directory(e) => e.into(),
            WorkflowError::Account(e) => e.into(),
            WorkflowError::Execution(e) => execution_error(e),
            WorkflowError::Domain(e) => ApiError::bad_request(e.to_string()),
            WorkflowError::Invalid(reason) => ApiError::internal(reason),
            WorkflowError::ScanChanged => ApiError::conflict("目录在扫描期间发生变化，请重新预演"),
            WorkflowError::Stopped => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "shutting_down",
                "服务正在停止；执行记录已保留，请稍后核对并恢复",
            ),
            WorkflowError::Scan(e) => match e {
                crate::organizer::ScanError::Upstream(e) => upstream_call_error(e),
                crate::organizer::ScanError::Incomplete => ApiError::new(
                    StatusCode::CONFLICT,
                    "organizer_scan_changed",
                    "扫描不完整或目录内容发生变化，请重新预演",
                ),
                crate::organizer::ScanError::WorkLimit => ApiError::new(
                    StatusCode::CONFLICT,
                    "organizer_work_limit",
                    "预演超过 8 层目录、10000 个条目或 512 页限制，请缩小收件箱",
                ),
            },
            WorkflowError::Admission(error) => {
                use vane_jobs::capacity::AdmissionError;
                match error {
                    AdmissionError::Closed => ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "shutting_down",
                        "服务正在停止，未受理整理请求",
                    ),
                    AdmissionError::Full => ApiError::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "organizer_capacity",
                        "整理等待队列已满，未受理；请稍后重试",
                    ),
                    AdmissionError::Timeout => ApiError::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "organizer_wait_timeout",
                        "等待整理容量超时，未受理；请稍后重试",
                    ),
                }
            }
            WorkflowError::Overlap => ApiError::new(
                StatusCode::CONFLICT,
                "organizer_root_overlap",
                "收件箱不得与同步根或其他规则的目录重叠；归档、收件箱和杂项回收目录须彼此隔离",
            ),
            WorkflowError::RegistryChanged => ApiError::new(
                StatusCode::CONFLICT,
                "organizer_registry_changed",
                "目录配置在复核期间发生变化，请重新保存",
            ),
            WorkflowError::PathChanged => ApiError::new(
                StatusCode::CONFLICT,
                "organizer_path_changed",
                "目录路径与当前网盘位置不符，请重新选择目录",
            ),
            WorkflowError::Busy => ApiError::new(
                StatusCode::CONFLICT,
                "organizer_busy",
                "该规则正在预演或保存，请稍后重试",
            ),
            WorkflowError::Inactive => ApiError::new(
                StatusCode::CONFLICT,
                "organizer_inactive",
                "规则已停用或退役",
            ),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    policy_id: Option<Uuid>,
    name: String,
    account_id: Uuid,
    #[serde(default)]
    manual: bool,
    #[serde(default)]
    source_dir_id: String,
    #[serde(default)]
    source_dir_path: String,
    #[serde(default)]
    target_dir_id: String,
    #[serde(default)]
    target_dir_path: String,
    trash_dir_id: Option<String>,
    trash_dir_path: Option<String>,
    config: Option<OrganizerRuleConfig>,
    #[serde(default = "enabled")]
    auto_trigger_sync: bool,
}
fn enabled() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Patch {
    expected_updated_at: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    policy_id: Option<Option<Uuid>>,
    isolation: Option<IsolationEdit>,
    name: Option<String>,
    account_id: Option<Uuid>,
    source_dir_id: Option<String>,
    source_dir_path: Option<String>,
    target_dir_id: Option<String>,
    target_dir_path: Option<String>,
    // Presence must distinguish omission from an explicit null.
    #[serde(default, deserialize_with = "nullable")]
    trash_dir_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    trash_dir_path: Option<Option<String>>,
    config: Option<OrganizerRuleConfig>,
    auto_trigger_sync: Option<bool>,
    enabled: Option<bool>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IsolationEdit {
    plan_hash: Option<String>,
    rule_hash: String,
    source_ids: Vec<String>,
    isolate: bool,
    run_id: Option<Uuid>,
}
fn nullable<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

impl Draft {
    fn rule(self, id: Uuid) -> ApiResult<OrganizerRule> {
        if self.manual != (self.source_dir_id.is_empty() && self.source_dir_path.is_empty()) {
            return Err(ApiError::bad_request(
                "手动策略不绑定收件箱，普通规则必须指定收件箱",
            ));
        }
        OrganizerRule::new(OrganizerRuleParams {
            id: id.to_string(),
            name: self.name,
            account_id: self.account_id.to_string(),
            source_dir_id: self.source_dir_id,
            source_dir_path: self.source_dir_path,
            target_dir_id: self.target_dir_id,
            target_dir_path: self.target_dir_path,
            trash_dir_id: self.trash_dir_id,
            trash_dir_path: self.trash_dir_path,
            config: self.config.unwrap_or_default(),
            auto_trigger_sync: self.auto_trigger_sync,
        })
        .map_err(|e| ApiError::bad_request(e.to_string()))
    }
}

fn view(row: &repo::RuleRow, recent: Option<&repo::RunSummary>) -> ApiResult<Value> {
    let rule = row.rule()?;
    let mut v =
        serde_json::to_value(rule.params()).map_err(|_| ApiError::internal("规则编码失败"))?;
    v["created_at"] = json!(
        row.created_at
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| ApiError::internal("时间编码失败"))?
    );
    v["updated_at"] = json!(
        row.updated_at
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| ApiError::internal("时间编码失败"))?
    );
    v["policy_id"] = json!(row.policy_id);
    v["manual"] = json!(rule.manual());
    v["enabled"] = json!(row.enabled);
    v["retired_at"] = json!(
        row.retired_at
            .map(|t| t.format(&time::format_description::well_known::Rfc3339))
            .transpose()
            .map_err(|_| ApiError::internal("时间编码失败"))?
    );
    v["rule_hash"] = json!(
        rule.fingerprint()
            .map_err(|_| ApiError::internal("规则摘要无法生成"))?
    );
    if let Some(b) = &rule.params().config.inbox_baseline {
        v["protected_count"] = json!(b.protected.len());
        v["baseline_revision"] = json!(b.revision);
        if let Some(config) = v["config"].as_object_mut() {
            config.remove("inbox_baseline");
        }
    }
    v["latest_run"] = json!(recent);
    Ok(v)
}

pub(super) async fn list(
    State(state): State<Arc<AdminState>>,
    Query(page): Query<ResourcePage>,
) -> ApiResult<Json<Value>> {
    let mut rows = if page.retired {
        repo::retired_page(&state.app.pool, page.after).await?
    } else {
        repo::list(&state.app.pool).await?
    };
    let next = if page.retired && rows.len() > 100 {
        rows.pop();
        rows.last().map(|r| r.id)
    } else {
        None
    };
    let recent = repo::recent(
        &state.app.pool,
        &rows.iter().map(|r| r.id).collect::<Vec<_>>(),
    )
    .await?;
    let rules = rows
        .iter()
        .map(|r| view(r, recent.iter().find(|run| run.rule_id == r.id)))
        .collect::<ApiResult<Vec<_>>>()?;
    Ok(Json(json!({"rules":rules,"next":next})))
}

// The root registry lock serializes binding changes with execution admission.
// Persist the validated effective config so scheduling and old snapshots keep
// using the same rule identity. Never inherit a destination or write grant.
async fn save_bindings(
    conn: &mut sqlx::PgConnection,
    rule: &OrganizerRule,
    previous: Option<time::OffsetDateTime>,
    policy_id: Option<Uuid>,
) -> ApiResult<()> {
    let id = Uuid::parse_str(&rule.params().id).map_err(|_| ApiError::internal("规则 ID 无效"))?;
    if let Some(policy_id) = policy_id {
        let policy = repo::get_for_share(conn, policy_id)
            .await?
            .ok_or_else(|| ApiError::conflict("策略已不存在"))?
            .rule()?;
        let effective = rule
            .with_policy(&policy)
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        if effective.params() != rule.params() {
            return Err(ApiError::conflict("共享策略已变化，请刷新后重新选择"));
        }
    }
    if let Some(version) = previous {
        let current = repo::get_for_share(conn, id)
            .await?
            .ok_or_else(|| ApiError::not_found("rule"))?;
        if current.updated_at != version {
            return Err(ApiError::conflict("整理配置已变化，请刷新后重新核对"));
        }
        let old = current.rule()?;
        if old.params() != rule.params() && repo::unresolved_in(conn, id).await? {
            return Err(ApiError::conflict("请先处理未完成的整理执行"));
        }
        if rule.manual() {
            for child in repo::linked_inboxes(conn, id).await? {
                let inbox = child.rule()?;
                let mut params = inbox.params().clone();
                params.config.auto_execute = false;
                let paused = OrganizerRule::restore_lifecycle(params, child.enabled, None)
                    .map_err(|e| ApiError::bad_request(e.to_string()))?;
                let next = paused.with_policy(rule).map_err(|_| {
                    ApiError::conflict("策略与已绑定收件箱不兼容，请先解除引用或调整目录")
                })?;
                if paused.params() == next.params() {
                    continue;
                }
                if repo::unresolved_in(conn, child.id).await? {
                    return Err(ApiError::conflict("引用策略的收件箱有未完成执行"));
                }
                repo::save_binding(conn, &next, false, Some(id)).await?;
            }
        }
    }
    repo::save_binding(conn, rule, previous.is_none(), policy_id).await?;
    Ok(())
}

// Baselines are server-owned. Never accept protected IDs from an editor.
async fn protect_stock(
    app: &App,
    rule: OrganizerRule,
    policy: Option<Uuid>,
    account: Uuid,
) -> ApiResult<OrganizerRule> {
    use crate::{AccountDirectory, PgAccountDirectory};
    let mut p = rule.params().clone();
    p.config.inbox_baseline = None;
    if rule.runnable() && p.config.auto_execute {
        let id = Uuid::parse_str(&p.id).map_err(|_| ApiError::internal("规则 ID 无效"))?;
        if let Some(old) = repo::get(&app.pool, id).await?
            && old.enabled
            && old.policy_id == policy
        {
            let mut prior = old.rule()?.params().clone();
            let baseline = prior.config.inbox_baseline.take();
            prior.name.clone_from(&p.name);
            prior.auto_trigger_sync = p.auto_trigger_sync;
            prior
                .config
                .isolated_sources
                .clone_from(&p.config.isolated_sources);
            prior.config.isolation_revision = p.config.isolation_revision;
            if prior == p {
                p.config.inbox_baseline = baseline;
            }
        }
        if p.config.inbox_baseline.is_none() {
            let info = PgAccountDirectory::new(app.pool.clone())
                .info(AccountId::from_uuid(account))
                .await
                .map_err(WorkflowError::from)?;
            let source = vane_core::ids::FileId::new(&p.source_dir_id)
                .map_err(|_| ApiError::bad_request("收件箱 ID 无效"))?;
            let mut scan = crate::organizer::CompleteScan::with_reads(app, &info, None)
                .map_err(WorkflowError::Scan)?;
            let protected = scan.inventory(&source).await.map_err(|e| match e {
                crate::organizer::ScanError::WorkLimit => {
                    ApiError::conflict("存量超过 1000 项或分页过多，请选择空收件箱或手动整理")
                }
                _ => WorkflowError::Scan(e).into(),
            })?;
            p.config.inbox_baseline = Some(vane_organizer::InboxBaseline {
                downloading: Default::default(),
                revision: Uuid::now_v7(),
                protected,
            });
        }
    }
    OrganizerRule::restore_lifecycle(p, rule.runnable(), None)
        .map_err(|e| ApiError::bad_request(e.to_string()))
}

async fn save(
    app: &App,
    rule: OrganizerRule,
    previous: Option<time::OffsetDateTime>,
    policy_id: Option<Uuid>,
) -> ApiResult<Value> {
    let p = rule.params();
    let account =
        Uuid::parse_str(&p.account_id).map_err(|_| ApiError::bad_request("账号 ID 无效"))?;
    let row = account_repo::get(&app.pool, AccountId::from_uuid(account))
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    if app.provider(&row.driver_kind).organizer.is_none() {
        return Err(ApiError::bad_request("该驱动不支持整理"));
    }
    let mut extra = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
    extra.retain(|id| !id.is_empty());
    extra.extend(p.trash_dir_id.as_deref());
    let check = IsolationCheck::resolve(app, account, &extra, false).await?;
    check.rule(&rule)?;
    let rule = protect_stock(app, rule, policy_id, account).await?;
    let p = rule.params();
    let mut tx = app.pool.begin().await.map_err(DbError::from)?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key(LockDomain::SyncRoots, Uuid::nil()))
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;
    check.verify(&mut tx).await?;
    if previous.is_none() {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM organizer_rules WHERE retired_at IS NULL")
                .fetch_one(&mut *tx)
                .await
                .map_err(DbError::from)?;
        if count >= 512 {
            return Err(ApiError::conflict("最多保存 512 条整理规则"));
        }
    }
    save_bindings(&mut tx, &rule, previous, policy_id).await?;
    tx.commit().await.map_err(DbError::from)?;
    let id = Uuid::parse_str(&p.id).map_err(|_| ApiError::internal("规则 ID 无效"))?;
    let row = repo::get(&app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("rule"))?;
    view(&row, None)
}

// A caller linking by id alone gets the current settings with automatic
// writes off. The transaction compares them again before accepting the link.
async fn policy_config(app: &App, id: Uuid) -> ApiResult<OrganizerRuleConfig> {
    let rule = repo::get(&app.pool, id)
        .await?
        .ok_or_else(|| ApiError::conflict("策略已不存在"))?
        .rule()?;
    if !rule.manual() || !rule.runnable() {
        return Err(ApiError::conflict("请选择已启用的整理策略"));
    }
    Ok(rule.params().config.clone())
}

pub(super) async fn create(
    State(state): State<Arc<AdminState>>,
    body: Result<Json<Draft>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("整理规则请求格式错误"))?;
    let mut body = body;
    let id = Uuid::now_v7();
    let policy_id = body.policy_id;
    if let Some(policy) = policy_id
        && body.config.is_none()
    {
        body.config = Some(policy_config(&state.app, policy).await?);
    }
    let rule = body.rule(id)?;
    let value = locked(&state.app, id, save(&state.app, rule, None, policy_id)).await?;
    Ok((StatusCode::CREATED, Json(value)))
}

pub(super) async fn patch(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Result<Json<Patch>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("整理规则请求格式错误"))?;
    locked(&state.app, id, async {
        let row = repo::get(&state.app.pool, id)
            .await?
            .ok_or_else(|| ApiError::not_found("rule"))?;
        if row.retired_at.is_some() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "organizer_retired",
                "规则已退役，不能修改或重新启用",
            ));
        }
        // A disabled inbox may have changed since the operator saw its destination.
        let auto = body
            .config
            .as_ref()
            .map_or(row.rule()?.params().config.auto_execute, |c| c.auto_execute);
        let granting = body.isolation.is_none() && auto && body.enabled.unwrap_or(row.enabled);
        if granting || body.expected_updated_at.is_some() {
            let version = row
                .updated_at
                .format(&time::format_description::well_known::Rfc3339)
                .map_err(|_| ApiError::internal("时间编码失败"))?;
            if body.expected_updated_at.as_deref() != Some(version.as_str()) {
                return Err(ApiError::conflict("整理配置已变化，请刷新后重新核对"));
            }
        }
        if let Some(change) = body.isolation {
            if body.policy_id.is_some()
                || body.name.is_some()
                || body.account_id.is_some()
                || body.source_dir_id.is_some()
                || body.source_dir_path.is_some()
                || body.target_dir_id.is_some()
                || body.target_dir_path.is_some()
                || body.trash_dir_id.is_some()
                || body.trash_dir_path.is_some()
                || body.config.is_some()
                || body.auto_trigger_sync.is_some()
                || body.enabled.is_some()
                || change.source_ids.is_empty()
                || change.source_ids.len() > 1024
            {
                return Err(ApiError::bad_request("隔离操作需独立提交 1 至 1024 项"));
            }
            let current = row.rule()?;
            let binding = current
                .binding()
                .map_err(|_| ApiError::internal("无法检查整理规则"))?;
            if binding.rule_hash != change.rule_hash {
                return Err(ApiError::conflict("规则已变化，请刷新后重试"));
            }
            let mut params = current.params().clone();
            let ids = &mut params.config.isolated_sources;
            if change.isolate {
                let run = change
                    .run_id
                    .ok_or_else(|| ApiError::bad_request("请选择预演"))?;
                let (owner, plan) =
                    if let Some((owner, draft)) = state.app.organizer_drafts.get(&run).await {
                        if change.plan_hash.as_deref() != Some(draft.hash()) {
                            return Err(stale_preview("核对结果已变化，请重新核对"));
                        }
                        (owner, draft)
                    } else {
                        if repo::recent(&state.app.pool, &[id])
                            .await?
                            .first()
                            .is_none_or(|r| r.run_id != run)
                            || repo::superseded_by(&state.app.pool, run).await?.is_some()
                        {
                            return Err(ApiError::conflict("请使用最近一次核对结果"));
                        }
                        let (owner, plan) = repo::get_plan(&state.app.pool, run)
                            .await?
                            .ok_or_else(|| ApiError::not_found("run"))?;
                        (owner, Arc::new(plan))
                    };
                if owner != id || plan.snapshot().binding.as_ref() != Some(&binding) {
                    return Err(ApiError::conflict("规则或预演已变化，请重新预演"));
                }
                let eligible: std::collections::BTreeSet<_> = plan
                    .items()
                    .iter()
                    .filter(|item| {
                        item.status() != ItemStatus::Ready
                            || ExecutionJournal::validate_selection(
                                &plan,
                                &[item.item_id().to_owned()],
                            )
                            .is_err()
                    })
                    .map(|item| item.source_id())
                    .collect();
                for source in change.source_ids {
                    if !eligible.contains(source.as_str()) || !ids.insert(source) {
                        return Err(ApiError::bad_request("只能隔离预演中的待处理项"));
                    }
                }
            } else {
                for source in change.source_ids {
                    if !ids.remove(&source) {
                        return Err(ApiError::conflict("隔离记录已变化"));
                    }
                }
            }
            params.config.isolation_revision = Some(Uuid::now_v7());
            let rule = OrganizerRule::restore_lifecycle(params, row.enabled, None)
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
            return save(&state.app, rule, Some(row.updated_at), row.policy_id)
                .await
                .map(Json);
        }
        if let Some(enabled) = body.enabled
            && body.policy_id.is_none()
            && body.name.is_none()
            && body.account_id.is_none()
            && body.source_dir_id.is_none()
            && body.source_dir_path.is_none()
            && body.target_dir_id.is_none()
            && body.target_dir_path.is_none()
            && body.trash_dir_id.is_none()
            && body.trash_dir_path.is_none()
            && body.config.is_none()
            && body.auto_trigger_sync.is_none()
        {
            let current = row.rule()?;
            if enabled && current.params().config.auto_execute {
                let active = OrganizerRule::restore_lifecycle(current.params().clone(), true, None)
                    .map_err(|e| ApiError::bad_request(e.to_string()))?;
                return save(&state.app, active, Some(row.updated_at), row.policy_id)
                    .await
                    .map(Json);
            }
            if !repo::set_enabled(&state.app.pool, id, enabled).await? {
                return Err(ApiError::conflict("请先解除收件箱对该策略的引用"));
            }
            let updated = repo::get(&state.app.pool, id)
                .await?
                .ok_or_else(|| ApiError::not_found("rule"))?;
            return view(&updated, None).map(Json);
        }
        let mut p = row.rule()?.params().clone();
        if let Some(v) = body.name {
            p.name = v;
        }
        if let Some(v) = body.account_id {
            p.account_id = v.to_string();
        }
        if let Some(v) = body.source_dir_id {
            p.source_dir_id = v;
        }
        if let Some(v) = body.source_dir_path {
            p.source_dir_path = v;
        }
        if let Some(v) = body.target_dir_id {
            p.target_dir_id = v;
        }
        if let Some(v) = body.target_dir_path {
            p.target_dir_path = v;
        }
        if let Some(v) = body.trash_dir_id {
            p.trash_dir_id = v;
        }
        if let Some(v) = body.trash_dir_path {
            p.trash_dir_path = v;
        }
        if let Some(v) = body.config {
            if v.isolated_sources != p.config.isolated_sources
                || v.isolation_revision != p.config.isolation_revision
            {
                return Err(ApiError::conflict("隔离清单已变化，请刷新后重新编辑"));
            }
            p.config = v;
        } else if let Some(Some(policy)) = body.policy_id
            && row.policy_id != Some(policy)
        {
            let mut config = policy_config(&state.app, policy).await?;
            config.isolated_sources = p.config.isolated_sources;
            config.isolation_revision = p.config.isolation_revision;
            p.config = config;
        }
        let prior = row.rule()?;
        if prior.manual() != p.source_dir_id.is_empty() {
            return Err(ApiError::bad_request("不能更改整理策略的来源类型"));
        }
        if !p.config.isolated_sources.is_empty()
            && (p.account_id != prior.params().account_id
                || p.source_dir_id != prior.params().source_dir_id)
        {
            return Err(ApiError::conflict("更换账号或收件箱前请先解除隔离"));
        }
        if let Some(v) = body.auto_trigger_sync {
            p.auto_trigger_sync = v;
        }
        let rule = OrganizerRule::restore_lifecycle(p, body.enabled.unwrap_or(row.enabled), None)
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        save(
            &state.app,
            rule,
            Some(row.updated_at),
            body.policy_id.unwrap_or(row.policy_id),
        )
        .await
        .map(Json)
    })
    .await
}

pub(super) async fn delete(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    locked(&state.app, id, async {
        let mut tx = state.app.pool.begin().await.map_err(DbError::from)?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock_key(LockDomain::SyncRoots, Uuid::nil()))
            .execute(&mut *tx)
            .await
            .map_err(DbError::from)?;
        let row = repo::get(&state.app.pool, id)
            .await?
            .ok_or_else(|| ApiError::not_found("rule"))?;
        row.rule()?;
        if !repo::linked_inboxes(&mut tx, id).await?.is_empty() {
            return Err(ApiError::conflict("请先解除收件箱对该策略的引用"));
        }
        if !repo::retire(&mut tx, id).await? {
            return Err(ApiError::not_found("rule"));
        }
        tx.commit().await.map_err(DbError::from)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sample {
    #[serde(default)]
    live: bool,
    #[serde(default)]
    edits: Vec<ManualEdit>,
    #[serde(default)]
    config: OrganizerRuleConfig,
    entries: Vec<InputEntry>,
    #[serde(default)]
    existing_target_names: Vec<String>,
}
pub(super) async fn preview(
    State(state): State<Arc<AdminState>>,
    body: Result<Json<Sample>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(input) = body.map_err(|_| ApiError::bad_request("预览请求格式错误或超过 256 KiB"))?;
    if input.entries.len() > 256
        || input.existing_target_names.len() > 256
        || input.edits.len() > 256
    {
        return Err(ApiError::bad_request("预览最多 256 个条目"));
    }
    let exts = state
        .app
        .cfg()
        .video_extensions
        .iter()
        .map(|e| e.as_str().to_owned())
        .collect::<Vec<_>>();
    let invalid = |e: OrganizerError| ApiError::bad_request(e.to_string());
    let engine = OrganizerEngine::with_video_extensions(input.config, &exts).map_err(invalid)?;
    if input.live {
        // This unbound calculation cannot enter execution admission. In particular
        // the client supplies no target occupancy, provider data or execution proof.
        let (items, groups) = engine
            .live_preview(
                input.entries,
                input.edits.into_iter().map(Into::into).collect(),
            )
            .map_err(invalid)?;
        return Ok(Json(
            json!({"items":items,"naming_groups":groups,"cleanup_mode":engine.config().cleanup_mode}),
        ));
    }
    if !input.edits.is_empty() {
        return Err(ApiError::bad_request("仅实时预览支持单项修正"));
    }
    let preview = engine
        .preview(input.entries, input.existing_target_names)
        .map_err(invalid)?;
    Ok(Json(json!(preview)))
}

/// Browser facts only reject a changed source. Never use them as execution inputs.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Review {
    rule_hash: String,
    entries: Vec<InputEntry>,
    edits: Vec<ManualEdit>,
}
fn review(plan: OrganizerPlan, review: Option<Review>) -> ApiResult<OrganizerPlan> {
    let Some(review) = review else {
        return Ok(plan);
    };
    let actual = plan.snapshot();
    if review.entries.len() > 256
        || review.edits.len() > 256
        || actual
            .binding
            .as_ref()
            .is_none_or(|b| b.rule_hash != review.rule_hash)
        || actual.entries.len() != review.entries.len()
    {
        return Err(ApiError::conflict("来源或规则已变化，请重新加载预览"));
    }
    let mut expected: BTreeMap<_, _> = review.entries.iter().map(|e| (&e.file_id, e)).collect();
    for entry in &actual.entries {
        if expected.remove(&entry.file_id).is_none_or(|e| {
            e.parent_id != entry.parent_id
                || e.relative_path != entry.relative_path
                || e.is_dir != entry.is_dir
                || (!e.is_dir && e.size_bytes != entry.size_bytes)
        }) {
            return Err(ApiError::conflict("来源已变化，请重新加载预览"));
        }
    }
    apply_edits(plan, review.edits)
}

pub(super) async fn draft_view(
    app: &App,
    id: Uuid,
    rule: Uuid,
    plan: OrganizerPlan,
) -> ApiResult<Json<Value>> {
    let mut view = plan_view(recovery::allowed(&app.pool).await?, id, rule, &plan);
    view["draft"] = json!(true);
    app.organizer_drafts
        .insert(id, (rule, Arc::new(plan)))
        .await;
    Ok(Json(view))
}

fn plan_view(enabled: bool, id: Uuid, rule: Uuid, plan: &OrganizerPlan) -> Value {
    let mut supported = Vec::new();
    let mut blocked = BTreeMap::new();
    for item in plan
        .items()
        .iter()
        .filter(|i| i.status() == ItemStatus::Ready)
    {
        match ExecutionJournal::validate_selection(plan, &[item.item_id().to_owned()]) {
            Ok(()) => supported.push(item.item_id()),
            Err(OrganizerError::UnsupportedExecution(reason)) => {
                blocked.insert(item.item_id(), json!(reason));
            }
            Err(_) => {
                blocked.insert(item.item_id(), json!("INVALID_SELECTION"));
            }
        }
    }
    json!({"rename_only":plan.snapshot().config.rename_only,"target_path":plan.snapshot().binding.as_ref().and_then(|b| b.manual_target_path.as_deref()),"addon_order":plan.snapshot().config.addon_order,"source_path":plan.snapshot().binding.as_ref().and_then(|b| b.manual_source_path.as_deref()),"run_id":id,"rule_id":rule,"rule_hash":plan.snapshot().binding.as_ref().map(|b| &b.rule_hash),"execution":null,"mode":vane_organizer::enums::OrganizerRunMode::DryRun.as_str(),"status":vane_organizer::enums::OrganizerRunStatus::Planned.as_str(),"plan_hash":plan.hash(),"items":plan.items(),"cleanup_mode":plan.snapshot().config.cleanup_mode,
        "naming_groups":plan.naming_groups(),"naming_candidates":plan.snapshot().naming_candidates,"naming_issues":plan.snapshot().naming_issues,"ai_fallback_enabled":plan.snapshot().config.ai_fallback_enabled,"superseded_by":null,"execution_supported_item_ids":supported,"execution_block_reasons":blocked,"write_enabled":enabled})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    review: Option<Review>,
    target_dir_id: Option<String>,
    target_dir_path: Option<String>,
    addon_order: Option<Vec<String>>,
    account_id: Uuid,
    rule_hash: String,
    parent_id: String,
    parent_path: String,
    #[serde(default)]
    rename_only: bool,
    ids: Vec<String>,
}

pub(super) async fn selection(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<Selection>,
) -> ApiResult<Json<Value>> {
    if !(1..=200).contains(&body.ids.len()) {
        return Err(ApiError::bad_request("每次请选择 1 至 200 项"));
    }
    let _permit = organizer_admission(&state.app).await?;
    locked(&state.app, id, async {
        let row = repo::get(&state.app.pool, id)
            .await?
            .ok_or_else(|| ApiError::not_found("rule"))?;
        let rule = row.rule()?;
        if !rule.manual()
            || row.account_id != body.account_id
            || !rule.runnable()
            || rule.fingerprint().map_err(WorkflowError::from)? != body.rule_hash
        {
            return Err(ApiError::conflict("整理策略或账号已变化，请刷新后重试"));
        }
        let plan = workflow::selected_plan(
            &state.app,
            &row,
            &body.parent_id,
            &body.parent_path,
            &body.ids,
            body.addon_order.as_deref(),
            match (
                body.target_dir_id.as_deref(),
                body.target_dir_path.as_deref(),
            ) {
                (None, None) => None,
                (Some(id), Some(path)) => Some((id, path)),
                _ => return Err(ApiError::bad_request("请选择完整的归档目标")),
            },
            body.rename_only,
        )
        .await?;
        let plan = review(plan, body.review)?;
        let plan = super::organizer_naming::enhance(&state.app, &plan).await?;
        draft_view(&state.app, Uuid::now_v7(), id, plan).await
    })
    .await
}

pub(super) async fn plan(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    draft: Option<Json<Review>>,
) -> ApiResult<Json<Value>> {
    let _permit = organizer_admission(&state.app).await?;
    locked(&state.app, id, async {
        let row = repo::get(&state.app.pool, id)
            .await?
            .ok_or_else(|| ApiError::not_found("rule"))?;
        let plan = workflow::scan_plan(&state.app, &row, false, async |plan| {
            let plan = review(plan, draft.map(|Json(d)| d))?;
            super::organizer_naming::enhance(&state.app, &plan).await
        })
        .await?;
        draft_view(&state.app, Uuid::now_v7(), id, plan).await
    })
    .await
}

pub(super) async fn run(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    if let Some((rule, plan)) = state.app.organizer_drafts.get(&id).await {
        let mut view = plan_view(recovery::allowed(&state.app.pool).await?, id, rule, &plan);
        view["draft"] = json!(true);
        return Ok(Json(view));
    }
    let (rule, plan) = repo::get_plan(&state.app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("run"))?;
    let mut value = plan_view(recovery::allowed(&state.app.pool).await?, id, rule, &plan);
    let current = repo::get(&state.app.pool, rule)
        .await?
        .ok_or_else(|| ApiError::not_found("rule"))?
        .rule()?;
    value["draft"] = json!(false);
    value["write_enabled"] = json!(
        value["write_enabled"] == true
            && current.runnable()
            && repo::scoped_preview(&state.app.pool, id).await?
            && current.matches_plan(&plan).map_err(DbError::from)?
    );
    value["superseded_by"] = json!(repo::superseded_by(&state.app.pool, id).await?);
    value["execution"] =
        match vane_db::repos::organizer_executions::for_preview(&state.app.pool, id).await? {
            Some(stored) => execution_view(&state.app, &stored).await?,
            None => Value::Null,
        };
    Ok(Json(value))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Execute {
    #[serde(default)]
    confirm_recycle_count: usize,
    plan_hash: String,
    selected_item_ids: Vec<String>,
}
pub(super) fn stale_preview(message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "organizer_preview_stale", message)
}

pub(super) async fn execute(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Result<Json<Execute>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("执行请求格式错误"))?;
    if body.selected_item_ids.is_empty() || body.selected_item_ids.len() > 10000 {
        return Err(ApiError::bad_request("选中条目数量无效"));
    }
    let permit = organizer_admission(&state.app).await?;
    let plan = if let Some((_, plan)) = state.app.organizer_drafts.get(&id).await {
        plan
    } else {
        if !repo::scoped_preview(&state.app.pool, id).await? {
            return Err(stale_preview("核对结果已过期，请重新核对"));
        }
        if repo::superseded_by(&state.app.pool, id).await?.is_some() {
            return Err(stale_preview("此预演已被修改替代，请读取当前计划"));
        }
        let (_, plan) = repo::get_plan(&state.app.pool, id)
            .await?
            .ok_or_else(|| stale_preview("核对结果已过期，请重新核对"))?;
        Arc::new(plan)
    };
    if body.plan_hash != plan.hash() {
        return Err(stale_preview("核对结果已变化，请重新核对"));
    }
    let mut ids = std::collections::HashSet::new();
    let ready: std::collections::HashSet<_> = plan
        .items()
        .iter()
        .filter(|i| i.status() == vane_organizer::ItemStatus::Ready)
        .map(|i| i.item_id())
        .collect();
    if body
        .selected_item_ids
        .iter()
        .any(|id| !ids.insert(id.as_str()) || !ready.contains(id.as_str()))
    {
        return Err(ApiError::bad_request("只能选择计划中可执行且不重复的条目"));
    }
    let recycle_count =
        if plan.snapshot().config.cleanup_mode == vane_organizer::CleanupMode::Delete {
            plan.items()
                .iter()
                .filter(|i| ids.contains(i.item_id()))
                .map(|i| i.cleanup().len() + usize::from(i.remove_source_dir()))
                .sum()
        } else {
            0
        };
    if recycle_count != body.confirm_recycle_count {
        return Err(ApiError::bad_request(
            "请核对并确认移入 115 回收站的文件及目录数量",
        ));
    }
    let reservation = crate::organizer_execution::prepare_live(
        &state.app,
        id,
        &body.plan_hash,
        body.selected_item_ids,
    )
    .await
    .map_err(execution_error)?;
    start_execution(&state.app, reservation, permit).await
}

fn execution_error(error: crate::organizer_execution::ExecutionError) -> ApiError {
    use crate::organizer_execution::ExecutionError;
    match error {
        ExecutionError::Database(e) => e.into(),
        ExecutionError::Domain(e) => ApiError::bad_request(e.to_string()),
        ExecutionError::NotFound => ApiError::not_found("organizer execution or preview"),
        ExecutionError::Busy => ApiError::new(
            StatusCode::CONFLICT,
            "organizer_busy",
            "整理规则或目录注册表正忙，请稍后重试",
        ),
        ExecutionError::AlreadyStarted => ApiError::new(
            StatusCode::CONFLICT,
            "organizer_already_started",
            "此预演已消费或执行已结束，请查看已有执行记录",
        ),
        ExecutionError::Disposed => ApiError::new(
            StatusCode::CONFLICT,
            "organizer_disposed",
            "此执行已显式终止，不能恢复",
        ),
        ExecutionError::RevisionChanged => ApiError::new(
            StatusCode::CONFLICT,
            "organizer_revision_changed",
            "执行记录已变化，请重新读取后处置",
        ),
        ExecutionError::DispositionIneligible => ApiError::new(
            StatusCode::CONFLICT,
            "organizer_disposition_ineligible",
            "执行已经完成，无需或不能终止剩余计划",
        ),
        ExecutionError::EnvironmentChanged | ExecutionError::LiveProvider => ApiError::new(
            StatusCode::CONFLICT,
            "organizer_environment_changed",
            "执行环境不匹配，禁止跨环境恢复",
        ),
        ExecutionError::BindingChanged => ApiError::new(
            StatusCode::CONFLICT,
            "organizer_binding_changed",
            "规则、账号或目录已变化，请重新核对",
        ),
        ExecutionError::Scan => ApiError::new(
            StatusCode::CONFLICT,
            "organizer_scan_changed",
            "目录扫描未完成或事实已变化，请重新核对",
        ),
    }
}

async fn execution_view(
    app: &App,
    stored: &vane_db::repos::organizer_executions::StoredExecution,
) -> ApiResult<Value> {
    let rule_id = Uuid::parse_str(&stored.journal.snapshot().rule_id)
        .map_err(|_| ApiError::internal("invalid rule identity"))?;
    let rule_active = repo::get(&app.pool, rule_id)
        .await?
        .ok_or_else(|| ApiError::not_found("rule"))?
        .rule()?
        .runnable();
    let s = stored.journal.snapshot();
    let id = Uuid::parse_str(&s.execution_id)
        .map_err(|_| ApiError::internal("invalid execution identity"))?;
    let disposition = vane_db::repos::organizer_dispositions::get(&app.pool, id).await?;
    let preview = Uuid::parse_str(&s.preview_run_id)
        .map_err(|_| ApiError::internal("invalid preview identity"))?;
    execution_json(
        recovery::allowed(&app.pool).await? && repo::scoped_preview(&app.pool, preview).await?,
        stored,
        rule_active,
        disposition,
    )
}

fn execution_json(
    enabled: bool,
    stored: &vane_db::repos::organizer_executions::StoredExecution,
    rule_active: bool,
    disposition: Option<vane_organizer::ExecutionDisposition>,
) -> ApiResult<Value> {
    let s = stored.journal.snapshot();
    Ok(
        json!({"execution_id":s.execution_id,"preview_run_id":s.preview_run_id,"rule_id":s.rule_id,
        "status":s.status.as_str(),"environment":stored.environment.as_str(),"revision":stored.revision.to_string(),
        "plan_hash":s.plan_hash,"selected_item_ids":s.selected_item_ids,"cancel_requested":stored.cancel_requested,
        "failure":s.failure,"steps":s.steps,"commands":stored.journal.commands(),
        "write_enabled":enabled && rule_active,"rule_active":rule_active,"journal_hash":stored.journal.hash().map_err(DbError::from)?,
        "disposition":disposition.map(|d| d.snapshot().clone())}),
    )
}

async fn start_execution(
    app: &Arc<App>,
    reservation: crate::organizer_execution::ExecutionReservation,
    permit: vane_jobs::capacity::Permit,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let value = execution_view(app, reservation.stored()).await?;
    workflow::dispatch(app, reservation, permit).await?;
    Ok((StatusCode::ACCEPTED, Json(value)))
}

pub(super) async fn execution(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let stored = vane_db::repos::organizer_executions::get(&state.app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("execution"))?;
    let value = execution_view(&state.app, &stored).await?;
    Ok(Json(value))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DispositionRequest {
    kind: String,
    expected_revision: i64,
    expected_journal_hash: String,
}
pub(super) async fn disposition(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Result<Json<DispositionRequest>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("处置请求格式错误"))?;
    if body
        .kind
        .parse::<vane_organizer::enums::OrganizerDispositionKind>()
        .is_err()
        || body.expected_revision < 0
        || body.expected_journal_hash.len() != 64
        || !body
            .expected_journal_hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(ApiError::bad_request("invalid organizer disposition"));
    }
    let closed = crate::organizer_execution::abandon_remaining(
        &state.app,
        id,
        body.expected_revision,
        &body.expected_journal_hash,
    )
    .await
    .map_err(execution_error)?;
    Ok(Json(
        json!({"execution_id":id,"disposition":closed.snapshot()}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Control {}

pub(super) async fn cancel_execution(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Result<Json<Control>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(_) = body.map_err(|_| ApiError::bad_request("取消请求须为空 JSON 对象"))?;
    let stored = vane_db::repos::organizer_executions::get(&state.app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("execution"))?;
    vane_db::repos::organizer_executions::request_cancel(&state.app.pool, id).await?;
    let mut value = execution_view(&state.app, &stored).await?;
    value["cancel_requested"] =
        json!(vane_db::repos::organizer_executions::cancel_requested(&state.app.pool, id).await?);
    Ok(Json(value))
}

pub(super) async fn resume_execution(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Result<Json<Control>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let Json(_) = body.map_err(|_| ApiError::bad_request("恢复请求须为空 JSON 对象"))?;
    let permit = organizer_admission(&state.app).await?;
    let reservation = crate::organizer_execution::reserve_resume_live(&state.app, id)
        .await
        .map_err(execution_error)?;
    start_execution(&state.app, reservation, permit).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ExecutionList {
    rule_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncPage {
    #[serde(default = "first_step")]
    after_step: i32,
    #[serde(default = "sync_page_limit")]
    limit: i64,
}
fn first_step() -> i32 {
    -1
}
fn sync_page_limit() -> i64 {
    50
}

pub(super) async fn execution_sync(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Query(page): Query<SyncPage>,
) -> ApiResult<Json<Value>> {
    if page.after_step < -1 || !(1..=100).contains(&page.limit) {
        return Err(ApiError::bad_request(
            "after_step must be >= -1; limit must be 1..100",
        ));
    }
    vane_db::repos::organizer_executions::get(&state.app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("execution"))?;
    let pool = &state.app.pool;
    let mut requests =
        vane_db::repos::organizer_sync::page(pool, id, page.after_step, page.limit + 1).await?;
    let more = requests.len() > page.limit as usize;
    if more {
        requests.pop();
    }
    let next = if more {
        requests.last().map(|q| q.handoff.snapshot().directory_step)
    } else {
        None
    };
    let mut items = Vec::with_capacity(requests.len());
    for request in requests {
        let run = if request.sync_run_id.is_some() && request.archived_result.is_none() {
            vane_db::repos::organizer_sync::bound_run(pool, &request.handoff).await?
        } else {
            None
        };
        let run = run
            .map(|run| -> ApiResult<Value> {
                Ok(json!({"id":run.id,"status":run.status()?.as_str()}))
            })
            .transpose()?
            .or_else(|| {
                request.archived_result.map(|status| {
                    json!({
                        "id": request.sync_run_id, "status": status.as_str(), "archived": true
                    })
                })
            });
        use vane_library::Store;
        let request_id = Uuid::parse_str(&request.handoff.snapshot().request_id)
            .map_err(|_| ApiError::internal("invalid handoff identity"))?;
        let library = vane_db::repos::library_requests::PgStore(pool.clone())
            .get(request_id)
            .await
            .map_err(|_| ApiError::internal("library result unavailable"))?
            .map(|q| json!({"state":q.state(),"issue":q.issue(),"cancel_requested":q.cancelled()}));
        items.push(json!({"request_id":request.handoff.snapshot().request_id,
            "directory":request.handoff.directory(),"task":request.handoff.snapshot().task,
            "status":request.status.as_str(),"issue_code":request.issue_code,"sync_run":run,"library_request":library}));
    }
    Ok(Json(
        json!({"captured":vane_db::repos::organizer_sync::captured(pool,id).await?,"items":items,"next_step":next,
        "notifications_enabled":state.app.cfg().alert_webhook_url.is_some(),
        "notification":vane_db::repos::alerts::organizer_notice(pool,id).await?}),
    ))
}
pub(super) async fn execution_list(
    State(state): State<Arc<AdminState>>,
    Query(query): Query<ExecutionList>,
) -> ApiResult<Json<Value>> {
    let app = &state.app;
    let rows = vane_db::repos::organizer_executions::history(&app.pool, query.rule_id).await?;
    let mut executions = Vec::with_capacity(rows.len());
    if !rows.is_empty() {
        let rule_active = repo::get(&app.pool, query.rule_id)
            .await?
            .ok_or_else(|| ApiError::not_found("rule"))?
            .rule()?
            .runnable();
        let enabled = recovery::allowed(&app.pool).await?;
        for (stored, disposition, scoped) in rows {
            executions.push(execution_json(
                enabled && scoped,
                &stored,
                rule_active,
                disposition,
            )?);
        }
    }
    Ok(Json(json!({"executions":executions})))
}
