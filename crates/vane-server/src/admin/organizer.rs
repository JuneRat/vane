//! Preview-first organizer APIs; live KEEP execution requires an explicit config gate.
use super::*;
use crate::organizer_execution::write_enabled;
use vane_db::repos::settings;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WriteSwitch {
    enabled: bool,
    revision: Option<Uuid>,
}

pub(super) async fn set_write(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<WriteSwitch>,
) -> ApiResult<Json<Value>> {
    let app = &state.app;
    vane_db::repos::recovery::require(&app.pool).await?;
    if body.enabled && !app.cfg().organizer_write_enabled {
        return Err(ApiError::conflict("部署配置未允许整理写入"));
    }
    if !settings::set_organizer_write(&app.pool, body.revision, body.enabled).await? {
        return Err(ApiError::conflict("写入设置已变化，请刷新"));
    }
    Ok(Json(json!({"write_enabled":write_enabled(app).await?})))
}

use crate::{AccountDirectory, PgAccountDirectory};
use axum::extract::rejection::JsonRejection;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use vane_db::repos::organizer as repo;
use vane_organizer::{
    ExecutionJournal, InputEntry, ItemStatus, OrganizerEngine, OrganizerError, OrganizerPlan,
    OrganizerPreview, OrganizerRule, OrganizerRuleConfig, OrganizerRuleParams,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    name: String,
    account_id: Uuid,
    source_dir_id: String,
    source_dir_path: String,
    target_dir_id: String,
    target_dir_path: String,
    trash_dir_id: Option<String>,
    trash_dir_path: Option<String>,
    #[serde(default)]
    config: OrganizerRuleConfig,
    #[serde(default = "enabled")]
    auto_trigger_sync: bool,
}
fn enabled() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Patch {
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
    rule_hash: String,
    source_ids: Vec<String>,
    isolate: bool,
    run_id: Option<Uuid>,
}
fn nullable<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

impl Draft {
    fn rule(self, id: Uuid) -> ApiResult<OrganizerRule> {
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
            config: self.config,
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
    let (revision, web) = settings::organizer_write(&state.app.pool).await?;
    let deployment = state.app.cfg().organizer_write_enabled;
    let enabled = deployment && web;
    let rules = rows
        .iter()
        .map(|r| view(r, recent.iter().find(|run| run.rule_id == r.id)))
        .collect::<ApiResult<Vec<_>>>()?;
    Ok(Json(
        json!({"rules":rules,"next":next,"write_revision":revision,"deployment_allowed":deployment,"web_enabled":web,"write_enabled":enabled,"write_block_reason":if enabled { None } else { Some("organizer_write_disabled") }}),
    ))
}

/// HTTP resolves roots before any transaction opens. Under the shared registry
/// lock, compare the complete snapshot before committing either kind of root.
pub(super) struct IsolationCheck {
    account: Uuid,
    records: Vec<repo::RootRecord>,
    roots: BTreeMap<String, ResolvedRoot>,
    only_organizer: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct ResolvedRoot {
    ids: Vec<String>,
    path: String,
}

impl IsolationCheck {
    async fn resolve(
        app: &App,
        account: Uuid,
        extra: &[&str],
        only_organizer: bool,
    ) -> ApiResult<Self> {
        Self::resolve_with_wait(app, account, extra, only_organizer, Duration::from_secs(3)).await
    }

    async fn resolve_with_wait(
        app: &App,
        account: Uuid,
        extra: &[&str],
        only_organizer: bool,
        admission_timeout: Duration,
    ) -> ApiResult<Self> {
        let mut records = {
            let mut conn = app.pool.acquire().await.map_err(DbError::from)?;
            repo::roots(&mut conn, account).await?
        };
        if only_organizer {
            records.retain(|r| r.kind == "organizer");
        }
        let mut ids = std::collections::BTreeSet::new();
        if !only_organizer || records.iter().any(|r| r.kind == "organizer") {
            ids.extend(extra.iter().map(|id| (*id).to_owned()));
            for record in &records {
                if only_organizer && record.kind != "organizer" {
                    continue;
                }
                ids.insert(record.source_id.clone());
                if !only_organizer {
                    ids.extend(
                        record
                            .target_id
                            .iter()
                            .chain(record.trash_id.iter())
                            .cloned(),
                    );
                }
            }
        }
        let mut roots = BTreeMap::new();
        for id in ids {
            let file = FileId::new(&id).map_err(|_| ApiError::internal("已保存目录 ID 无效"))?;
            let chain = directories::resolve_with_wait(
                app,
                AccountId::from_uuid(account),
                &file,
                admission_timeout,
            )
            .await?;
            let path = chain
                .last()
                .ok_or_else(|| ApiError::internal("网盘祖先链为空"))?
                .path
                .clone();
            roots.insert(
                id,
                ResolvedRoot {
                    ids: chain.into_iter().map(|d| d.id).collect(),
                    path,
                },
            );
        }
        Ok(Self {
            account,
            records,
            roots,
            only_organizer,
        })
    }

    fn overlap(&self, a: &str, b: &str) -> ApiResult<bool> {
        let a_chain = self
            .roots
            .get(a)
            .ok_or_else(|| ApiError::internal("目录未完成复核"))?;
        let b_chain = self
            .roots
            .get(b)
            .ok_or_else(|| ApiError::internal("目录未完成复核"))?;
        Ok(a_chain.ids.iter().any(|id| id == b) || b_chain.ids.iter().any(|id| id == a))
    }

    async fn verify(&self, conn: &mut sqlx::PgConnection) -> ApiResult<()> {
        let mut current = repo::roots(conn, self.account).await?;
        if self.only_organizer {
            current.retain(|r| r.kind == "organizer");
        }
        if current != self.records {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "organizer_registry_changed",
                "目录配置在复核期间发生变化，请重新保存",
            ));
        }
        Ok(())
    }

    fn rule(&self, rule: &OrganizerRule) -> ApiResult<()> {
        let p = rule.params();
        let mut own = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
        own.extend(p.trash_dir_id.as_deref());
        for (i, a) in own.iter().enumerate() {
            for b in own.iter().skip(i + 1) {
                if self.overlap(a, b)? {
                    return Err(overlap());
                }
            }
        }
        for (id, path) in [
            (&p.source_dir_id, &p.source_dir_path),
            (&p.target_dir_id, &p.target_dir_path),
        ] {
            if self.roots.get(id).is_none_or(|root| root.path != *path) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "organizer_path_changed",
                    "目录路径与当前网盘位置不符，请重新选择目录",
                ));
            }
        }
        if let (Some(id), Some(path)) = (&p.trash_dir_id, &p.trash_dir_path)
            && self.roots.get(id).is_none_or(|root| root.path != *path)
        {
            return Err(overlap());
        }
        for record in &self.records {
            if record.kind == "organizer" && record.id.to_string() == p.id {
                continue;
            }
            if record.kind == "task" {
                if self.overlap(&p.source_dir_id, &record.source_id)? {
                    return Err(overlap());
                }
            } else {
                // Different rules cannot own overlapping inboxes or use another inbox as a destination.
                for id in [&record.source_id]
                    .into_iter()
                    .chain(record.target_id.iter())
                    .chain(record.trash_id.iter())
                {
                    if self.overlap(&p.source_dir_id, id)? {
                        return Err(overlap());
                    }
                }
                for id in own.iter().skip(1) {
                    if self.overlap(id, &record.source_id)? {
                        return Err(overlap());
                    }
                }
            }
        }
        Ok(())
    }
}

fn overlap() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "organizer_root_overlap",
        "收件箱不得与同步根或其他规则的目录重叠；归档、收件箱和杂项回收目录须彼此隔离",
    )
}

/// Caller holds rule then global registry session locks; HTTP remains outside transactions.
pub(crate) async fn check_execution_roots(app: &App, rule: &OrganizerRule) -> ApiResult<()> {
    let p = rule.params();
    let account = Uuid::parse_str(&p.account_id).map_err(|_| ApiError::internal("规则账号无效"))?;
    let mut extra = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
    extra.extend(p.trash_dir_id.as_deref());
    let check =
        IsolationCheck::resolve_with_wait(app, account, &extra, false, Duration::from_secs(30))
            .await?;
    check.rule(rule)?;
    let mut conn = app.pool.acquire().await.map_err(DbError::from)?;
    check.verify(&mut conn).await
}

/// A protocol probe may not touch any registered source, destination or trash
/// tree, including disabled sync tasks. The caller holds the registry session
/// lock across this HTTP-only check and the bounded probe, without a transaction.
#[cfg(feature = "organizer-probe")]
pub(super) async fn check_probe(app: &App, account: Uuid, root: &str, path: &str) -> ApiResult<()> {
    let check =
        IsolationCheck::resolve_with_wait(app, account, &[root], false, Duration::from_secs(30))
            .await?;
    let resolved = check.roots.get(root).ok_or_else(overlap)?;
    if resolved.path != path || resolved.ids.len() < 2 || root == "0" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "organizer_probe_path_changed",
            "测试目录须为路径一致且与已注册目录隔离的独立目录",
        ));
    }
    for record in &check.records {
        for other in [&record.source_id]
            .into_iter()
            .chain(record.target_id.iter())
            .chain(record.trash_id.iter())
        {
            if check.overlap(root, other)? {
                return Err(overlap());
            }
        }
    }
    Ok(())
}

pub(super) async fn check_task(app: &App, account: Uuid, root: &str) -> ApiResult<IsolationCheck> {
    let check = IsolationCheck::resolve(app, account, &[root], true).await?;
    for record in check.records.iter().filter(|r| r.kind == "organizer") {
        if check.overlap(root, &record.source_id)? {
            return Err(overlap());
        }
    }
    Ok(check)
}
pub(super) async fn verify_task(
    check: &IsolationCheck,
    conn: &mut sqlx::PgConnection,
) -> ApiResult<()> {
    check.verify(conn).await
}

pub(super) async fn locked<T>(
    app: &App,
    id: Uuid,
    work: impl std::future::Future<Output = ApiResult<T>>,
) -> ApiResult<T> {
    let guard = app
        .locks
        .try_acquire(LockDomain::Organizer, id)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "organizer_busy",
                "该规则正在预演或保存，请稍后重试",
            )
        })?;
    let result = work.await;
    guard.unlock().await?;
    result
}

async fn save(app: &App, rule: OrganizerRule, create: bool) -> ApiResult<Value> {
    let p = rule.params();
    let account =
        Uuid::parse_str(&p.account_id).map_err(|_| ApiError::bad_request("账号 ID 无效"))?;
    let row = account_repo::get(&app.pool, AccountId::from_uuid(account))
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    if row.driver_kind != DriverKind::Open115.as_str() {
        return Err(ApiError::bad_request("整理规则仅支持 115 账号"));
    }
    let mut extra = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
    extra.extend(p.trash_dir_id.as_deref());
    let check = IsolationCheck::resolve(app, account, &extra, false).await?;
    check.rule(&rule)?;
    let mut tx = app.pool.begin().await.map_err(DbError::from)?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key(LockDomain::SyncRoots, Uuid::nil()))
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;
    check.verify(&mut tx).await?;
    if create {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM organizer_rules WHERE retired_at IS NULL")
                .fetch_one(&mut *tx)
                .await
                .map_err(DbError::from)?;
        if count >= 512 {
            return Err(ApiError::conflict("最多保存 512 条整理规则"));
        }
    }
    repo::save(&mut tx, &rule, create).await?;
    tx.commit().await.map_err(DbError::from)?;
    let id = Uuid::parse_str(&p.id).map_err(|_| ApiError::internal("规则 ID 无效"))?;
    let row = repo::get(&app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("rule"))?;
    view(&row, None)
}

pub(super) async fn create(
    State(state): State<Arc<AdminState>>,
    body: Result<Json<Draft>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("整理规则请求格式错误"))?;
    let id = Uuid::now_v7();
    let rule = body.rule(id)?;
    let value = locked(&state.app, id, save(&state.app, rule, true)).await?;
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
        if let Some(change) = body.isolation {
            if body.name.is_some()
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
                if repo::recent(&state.app.pool, &[id])
                    .await?
                    .first()
                    .is_none_or(|r| r.run_id != run)
                {
                    return Err(ApiError::conflict("请使用最近一次预演"));
                }
                let (owner, plan) = repo::get_plan(&state.app.pool, run)
                    .await?
                    .ok_or_else(|| ApiError::not_found("run"))?;
                if owner != id
                    || plan.snapshot().binding.as_ref() != Some(&binding)
                    || repo::superseded_by(&state.app.pool, run).await?.is_some()
                {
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
            return save(&state.app, rule, false).await.map(Json);
        }
        if let Some(enabled) = body.enabled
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
            row.rule()?;
            if !repo::set_enabled(&state.app.pool, id, enabled).await? {
                return Err(ApiError::not_found("rule"));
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
        }
        let prior = row.rule()?;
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
        save(&state.app, rule, false).await.map(Json)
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
    config: OrganizerRuleConfig,
    entries: Vec<InputEntry>,
    #[serde(default)]
    existing_target_names: Vec<String>,
}
pub(super) async fn preview(
    State(state): State<Arc<AdminState>>,
    body: Result<Json<Sample>, JsonRejection>,
) -> ApiResult<Json<OrganizerPreview>> {
    let Json(input) = body.map_err(|_| ApiError::bad_request("样本请求格式错误或超过 256 KiB"))?;
    if input.entries.len() > 256 || input.existing_target_names.len() > 256 {
        return Err(ApiError::bad_request("样本最多 256 个条目"));
    }
    let exts = state
        .app
        .cfg()
        .video_extensions
        .iter()
        .map(|e| e.as_str().to_owned())
        .collect::<Vec<_>>();
    OrganizerEngine::with_video_extensions(input.config, &exts)
        .and_then(|e| e.preview(input.entries, input.existing_target_names))
        .map(Json)
        .map_err(|e| ApiError::bad_request(e.to_string()))
}

pub(super) fn plan_view(enabled: bool, id: Uuid, rule: Uuid, plan: &OrganizerPlan) -> Value {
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
    json!({"run_id":id,"rule_id":rule,"rule_hash":plan.snapshot().binding.as_ref().map(|b| &b.rule_hash),"execution":null,"mode":vane_organizer::enums::OrganizerRunMode::DryRun.as_str(),"status":vane_organizer::enums::OrganizerRunStatus::Planned.as_str(),"plan_hash":plan.hash(),"items":plan.items(),"cleanup_mode":plan.snapshot().config.cleanup_mode,
        "naming_groups":plan.naming_groups(),"naming_candidates":plan.snapshot().naming_candidates,"naming_issues":plan.snapshot().naming_issues,"ai_fallback_enabled":plan.snapshot().config.ai_fallback_enabled,"superseded_by":null,"execution_supported_item_ids":supported,"execution_block_reasons":blocked,"write_enabled":enabled})
}

pub(super) async fn plan(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _permit = organizer_admission(&state.app).await?;
    locked(&state.app, id, async {
        let row = repo::get(&state.app.pool, id)
            .await?
            .ok_or_else(|| ApiError::not_found("rule"))?;
        let plan = scan_plan(&state.app, &row, true).await?;
        let run = repo::save_plan(&state.app.pool, id, &plan).await?;
        Ok(Json(plan_view(
            write_enabled(&state.app).await?,
            run,
            id,
            &plan,
        )))
    })
    .await
}

async fn scan_plan(app: &App, row: &repo::RuleRow, manual: bool) -> ApiResult<OrganizerPlan> {
    let rule = row.rule()?;
    if !rule.runnable() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "organizer_inactive",
            "规则已停用或退役",
        ));
    }
    let p = rule.params();
    let mut extra = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
    extra.extend(p.trash_dir_id.as_deref());
    let check = IsolationCheck::resolve_with_wait(
        app,
        row.account_id,
        &extra,
        false,
        crate::organizer::READ_ADMISSION_TIMEOUT,
    )
    .await?;
    check.rule(&rule)?;
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(AccountId::from_uuid(row.account_id))
        .await?;
    let source = FileId::new(&p.source_dir_id).map_err(|_| ApiError::internal("源目录 ID 无效"))?;
    let target =
        FileId::new(&p.target_dir_id).map_err(|_| ApiError::internal("目标目录 ID 无效"))?;
    let (entries, names) = crate::organizer::scan(app, &info, &source, &target)
        .await
        .map_err(|e| match e {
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
        })?;
    let exts = app
        .cfg()
        .video_extensions
        .iter()
        .map(|e| e.as_str().to_owned())
        .collect::<Vec<_>>();
    let engine = OrganizerEngine::with_video_extensions(p.config.clone(), &exts)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let plan = engine
        .plan(
            entries,
            names,
            Some(
                rule.binding()
                    .map_err(|e| ApiError::bad_request(e.to_string()))?,
            ),
        )
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let plan = if manual {
        super::organizer_naming::enhance(app, &plan).await?
    } else {
        plan
    };
    // Resolve again outside a transaction, then commit against the registry snapshot.
    let after = IsolationCheck::resolve_with_wait(
        app,
        row.account_id,
        &extra,
        false,
        crate::organizer::READ_ADMISSION_TIMEOUT,
    )
    .await?;
    after.rule(&rule)?;
    if check.records != after.records || check.roots != after.roots {
        return Err(ApiError::conflict("目录在扫描期间发生变化，请重新预演"));
    }
    Ok(plan)
}

pub(super) async fn run(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let (rule, plan) = repo::get_plan(&state.app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("run"))?;
    let mut value = plan_view(write_enabled(&state.app).await?, id, rule, &plan);
    let current = repo::get(&state.app.pool, rule)
        .await?
        .ok_or_else(|| ApiError::not_found("rule"))?
        .rule()?;
    value["write_enabled"] = json!(value["write_enabled"] == true && current.runnable());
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
    plan_hash: String,
    selected_item_ids: Vec<String>,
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
    if repo::superseded_by(&state.app.pool, id).await?.is_some() {
        return Err(ApiError::conflict("此预演已被修改替代，请读取当前计划"));
    }
    let (_, plan) = repo::get_plan(&state.app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("run"))?;
    if body.plan_hash != plan.hash()
        || body.selected_item_ids.is_empty()
        || body.selected_item_ids.len() > 10000
    {
        return Err(ApiError::bad_request("计划摘要或选中条目无效"));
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
        .any(|id| !ids.insert(id) || !ready.contains(id.as_str()))
    {
        return Err(ApiError::bad_request("只能选择计划中可执行且不重复的条目"));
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
        ExecutionError::Review(error) => review_error(error),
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
            "存在在途或未知写入，或执行已经完成，不能解除占用",
        ),
        ExecutionError::WriteDisabled => ApiError::new(
            StatusCode::CONFLICT,
            "organizer_write_disabled",
            "云端整理写入开关已关闭，当前仅支持预演和审计查询",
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
    execution_json(write_enabled(app).await?, stored, rule_active, disposition)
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

pub(super) async fn organizer_admission(app: &App) -> ApiResult<vane_jobs::capacity::Permit> {
    vane_db::repos::recovery::require(&app.pool).await?;
    let wait = std::time::Duration::from_secs(app.cfg().resources.params().organizer_wait_secs);
    app.background
        .organizer
        .acquire(wait)
        .await
        .map_err(|error| {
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
        })
}

async fn start_execution(
    app: &Arc<App>,
    reservation: crate::organizer_execution::ExecutionReservation,
    permit: vane_jobs::capacity::Permit,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let value = execution_view(app, reservation.stored()).await?;
    let worker_app = app.clone();
    if let Err((reservation, _permit)) = app.runs.spawn_with((reservation, permit), move |(reservation, permit)| async move {
        let _permit = permit;
        if reservation.execute(&worker_app, Arc::new(std::sync::atomic::AtomicBool::new(false))).await.is_err() {
            // Durable checkpoint is authoritative. Never retry a possibly sent write here.
            tracing::warn!("organizer worker stopped; inspect durable execution journal before explicit recovery");
        }
    }) {
        reservation.release().await.map_err(execution_error)?;
        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE,"shutting_down","服务正在停止；执行记录已保留，请稍后核对并恢复"));
    }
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
    #[serde(default)]
    expected_review_hash: Option<String>,
    #[serde(default)]
    directory_id: Option<String>,
    #[serde(default)]
    mode: vane_organizer::ReviewMode,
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
    let closed = match body.kind.as_str() {
        "abandon_remaining"
            if body.expected_review_hash.is_none()
                && body.directory_id.is_none()
                && body.mode == vane_organizer::ReviewMode::PlannedLayout =>
        {
            crate::organizer_execution::abandon_remaining(
                &state.app,
                id,
                body.expected_revision,
                &body.expected_journal_hash,
            )
            .await
        }
        "abandon_reviewed"
            if body.expected_review_hash.as_deref().is_some_and(valid_hash)
                && valid_directory(body.directory_id.as_deref())
                && (body.mode != vane_organizer::ReviewMode::CurrentLocation
                    || body.directory_id.is_none()) =>
        {
            crate::organizer_execution::abandon_reviewed(
                &state.app,
                id,
                body.expected_revision,
                &body.expected_journal_hash,
                body.expected_review_hash
                    .as_deref()
                    .ok_or_else(|| ApiError::bad_request("缺少核验摘要"))?,
                vane_organizer::ReviewOptions {
                    mode: body.mode,
                    directory: body.directory_id.as_deref(),
                },
            )
            .await
        }
        _ => return Err(ApiError::bad_request("invalid organizer disposition")),
    }
    .map_err(execution_error)?;
    Ok(Json(
        json!({"execution_id":id,"disposition":closed.snapshot()}),
    ))
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn valid_directory(id: Option<&str>) -> bool {
    id.is_none_or(|id| !id.starts_with('0') && FileId::new(id).is_ok())
}

fn review_error(error: vane_organizer::ReviewServiceError) -> ApiError {
    use vane_organizer::{ReviewError, ReviewServiceError as E};
    let (code, message) = match error {
        E::Missing => return ApiError::not_found("organizer execution"),
        E::Storage => return ApiError::internal("organizer review storage unavailable or invalid"),
        E::Changed => ("organizer_revision_changed", "执行或绑定已变化，请重新核验"),
        E::Disposed => ("organizer_disposed", "此执行已处置，不能再次核验或修改"),
        E::ObservationChanged => (
            "organizer_review_changed",
            "当前布局与确认的核验结果不同，请重新核验",
        ),
        E::Observation | E::Review(ReviewError::WorldChanged) => (
            "organizer_scan_changed",
            "目录核验不完整或布局与原计划不符，占用保留",
        ),
        E::Review(ReviewError::NeedsDirectoryIdentity) => (
            "organizer_review_directory_required",
            "新建目录没有回执，请明确填写核对过的目录 ID",
        ),
        E::Review(ReviewError::InvalidIdentity) => (
            "organizer_review_identity_invalid",
            "目录 ID 不适用或与原记录冲突",
        ),
        E::Review(ReviewError::Ineligible | ReviewError::InvalidSnapshot) => (
            "organizer_disposition_ineligible",
            "此执行不满足未知写入核验条件",
        ),
    };
    ApiError::new(StatusCode::CONFLICT, code, message)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReviewRequest {
    expected_revision: i64,
    expected_journal_hash: String,
    #[serde(default)]
    directory_id: Option<String>,
    #[serde(default)]
    mode: vane_organizer::ReviewMode,
}
pub(super) async fn review_execution(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Result<Json<ReviewRequest>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("核验请求格式错误"))?;
    if body.expected_revision < 0
        || !valid_hash(&body.expected_journal_hash)
        || !valid_directory(body.directory_id.as_deref())
        || (body.mode == vane_organizer::ReviewMode::CurrentLocation && body.directory_id.is_some())
    {
        return Err(ApiError::bad_request("invalid organizer review"));
    }
    let review = crate::organizer_execution::inspect_unknown(
        &state.app,
        id,
        body.expected_revision,
        &body.expected_journal_hash,
        vane_organizer::ReviewOptions {
            mode: body.mode,
            directory: body.directory_id.as_deref(),
        },
    )
    .await
    .map_err(execution_error)?;
    Ok(Json(
        json!({"review":review.snapshot(), "review_hash":review.hash().map_err(|_| ApiError::internal("invalid review hash"))?}),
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
pub(super) struct AuditPage {
    #[serde(default = "audit_begin")]
    after_revision: i64,
    #[serde(default = "audit_limit")]
    limit: i64,
}
fn audit_begin() -> i64 {
    -1
}
fn audit_limit() -> i64 {
    50
}
pub(super) async fn execution_audit(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Query(page): Query<AuditPage>,
) -> ApiResult<Json<Value>> {
    if page.after_revision < -1 || !(1..=100).contains(&page.limit) {
        return Err(ApiError::bad_request(
            "审计页最多 100 条，after_revision 不得小于 -1",
        ));
    }
    vane_db::repos::organizer_executions::get(&state.app.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("execution"))?;
    Ok(Json(
        vane_db::repos::organizer_executions::audit(
            &state.app.pool,
            id,
            page.after_revision,
            page.limit,
        )
        .await?,
    ))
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
        let run = if request.sync_run_id.is_some() {
            vane_db::repos::organizer_sync::bound_run(pool, &request.handoff).await?
        } else {
            None
        };
        let run = run
            .map(|run| -> ApiResult<Value> {
                Ok(json!({"id":run.id,"status":run.status()?.as_str()}))
            })
            .transpose()?;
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
        let enabled = write_enabled(app).await?;
        for (stored, disposition) in rows {
            executions.push(execution_json(enabled, &stored, rule_active, disposition)?);
        }
    }
    Ok(Json(json!({"executions":executions})))
}

pub(crate) async fn scheduled_checks(app: &Arc<App>) {
    let Ok(ids) = repo::due_checks(&app.pool).await else {
        tracing::warn!("cannot list scheduled organizer checks");
        return;
    };
    for id in ids {
        if check_rule(app, id).await.is_err() {
            tracing::warn!(%id,"scheduled organizer check deferred");
        }
    }
}

async fn check_rule(app: &Arc<App>, id: Uuid) -> ApiResult<()> {
    let permit = organizer_admission(app).await?;
    let candidate = locked(app, id, async {
        let Some(row) = repo::get(&app.pool, id).await? else {
            return Ok(None);
        };
        let rule = row.rule()?;
        let config = &rule.params().config;
        let Some(minutes) = config.check_minutes.filter(|_| rule.runnable()) else {
            return Ok(None);
        };
        let Some(check) = repo::begin_check(&app.pool, &row, minutes).await? else {
            return Ok(None);
        };
        if repo::unresolved(&app.pool, id).await? {
            return Ok(None);
        }
        let plan = scan_plan(app, &row, false).await?;
        let ids = automatic_selection(&plan);
        let eligible = ids.is_some() && write_enabled(app).await?;
        let stable = eligible && check.previous.as_deref() == Some(plan.hash());
        let run = if stable || !repo::latest_matches(&app.pool, id, plan.hash()).await? {
            Some(repo::save_plan(&app.pool, id, &plan).await?)
        } else {
            None
        };
        repo::finish_check(
            &app.pool,
            &row,
            minutes,
            (eligible && !stable).then_some(plan.hash()),
        )
        .await?;
        Ok(run
            .zip(ids)
            .filter(|_| stable)
            .map(|(run, ids)| (run, plan.hash().to_owned(), ids)))
    })
    .await?;
    if let Some((run, hash, ids)) = candidate {
        let reservation = crate::organizer_execution::prepare(
            app,
            run,
            &hash,
            ids,
            vane_organizer::enums::OrganizerExecutionEnvironment::Open115,
            true,
        )
        .await
        .map_err(execution_error)?;
        let _ = start_execution(app, reservation, permit).await?;
    }
    Ok(())
}

fn automatic_selection(plan: &OrganizerPlan) -> Option<Vec<String>> {
    if !plan.snapshot().config.auto_execute {
        return None;
    }
    let mut ids = Vec::new();
    for item in plan.items() {
        match item.status() {
            ItemStatus::Ready => ids.push(item.item_id().to_owned()),
            ItemStatus::SkipIsolated => continue,
            _ => return None,
        }
    }
    if ids.is_empty() {
        return None;
    }
    ExecutionJournal::validate_selection(plan, &ids).ok()?;
    Some(ids)
}
