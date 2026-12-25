//! Shared rule locking, directory isolation, observation and scheduled dispatch.
use crate::{
    AccountDirectory, App, PgAccountDirectory, directory_path,
    organizer::{self, ScanError},
    organizer_execution::{self, write_enabled},
};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use uuid::Uuid;
use vane_core::ids::{AccountId, FileId};
use vane_db::{DbError, LockDomain, repos::organizer as repo};
use vane_organizer::{AutomaticDecision, OrganizerEngine, OrganizerPlan, OrganizerRule};

#[derive(Debug, thiserror::Error)]
pub(crate) enum WorkflowError {
    #[error(transparent)]
    Database(#[from] DbError),
    #[error(transparent)]
    Directory(#[from] directory_path::DirectoryError),
    #[error(transparent)]
    Account(#[from] vane_cloud::account::AccountError),
    #[error(transparent)]
    Execution(#[from] organizer_execution::ExecutionError),
    #[error(transparent)]
    Domain(#[from] vane_organizer::OrganizerError),
    #[error("organizer scan failed")]
    Scan(ScanError),
    #[error("organizer admission failed")]
    Admission(vane_jobs::capacity::AdmissionError),
    #[error("organizer stopped")]
    Stopped,
    #[error("{0}")]
    Invalid(&'static str),
    #[error("rule is busy")]
    Busy,
    #[error("rule inactive")]
    Inactive,
    #[error("registry changed")]
    RegistryChanged,
    #[error("directory changed during scan")]
    ScanChanged,
    #[error("directory path changed")]
    PathChanged,
    #[error("directory overlap")]
    Overlap,
}

type WorkflowResult<T> = Result<T, WorkflowError>;

/// Resolve roots before any transaction opens. Under the shared registry
/// lock, compare the complete snapshot before committing either kind of root.
pub(crate) struct IsolationCheck {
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
    pub(crate) async fn resolve(
        app: &App,
        account: Uuid,
        extra: &[&str],
        only_organizer: bool,
    ) -> WorkflowResult<Self> {
        Self::resolve_with_wait(app, account, extra, only_organizer, Duration::from_secs(3)).await
    }

    async fn resolve_with_wait(
        app: &App,
        account: Uuid,
        extra: &[&str],
        only_organizer: bool,
        admission_timeout: Duration,
    ) -> WorkflowResult<Self> {
        Self::resolve_observed(
            app,
            account,
            extra,
            only_organizer,
            admission_timeout,
            Default::default(),
            None,
        )
        .await
    }
    async fn resolve_observed(
        app: &App,
        account: Uuid,
        extra: &[&str],
        only_organizer: bool,
        admission_timeout: Duration,
        mut paths: organizer::Paths,
        active_rule: Option<&str>,
    ) -> WorkflowResult<Self> {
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
                // The actual roots of this operation are already in extra. Keep
                // the complete registry for the subsequent consistency check.
                if record.kind != "task"
                    && active_rule.is_some_and(|id| record.id.to_string() == id)
                {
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
            let file =
                FileId::new(&id).map_err(|_| WorkflowError::Invalid("已保存目录 ID 无效"))?;
            let chain = match paths.remove(&id) {
                Some(nodes) => directory_path::breadcrumbs(nodes, &id)?,
                None => {
                    directory_path::resolve_with_wait(
                        app,
                        AccountId::from_uuid(account),
                        &file,
                        admission_timeout,
                    )
                    .await?
                }
            };
            let path = chain
                .last()
                .ok_or(WorkflowError::Invalid("网盘祖先链为空"))?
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

    fn protect_roots(
        &self,
        rule: &OrganizerRule,
        entries: &[vane_organizer::InputEntry],
    ) -> WorkflowResult<()> {
        if rule.params().config.rename_only
            && entries
                .iter()
                .any(|e| e.is_dir && self.roots.values().any(|r| r.ids.contains(&e.file_id)))
        {
            return Err(WorkflowError::Overlap);
        }
        Ok(())
    }

    fn overlap(&self, a: &str, b: &str) -> WorkflowResult<bool> {
        let a_chain = self
            .roots
            .get(a)
            .ok_or(WorkflowError::Invalid("目录未完成复核"))?;
        let b_chain = self
            .roots
            .get(b)
            .ok_or(WorkflowError::Invalid("目录未完成复核"))?;
        Ok(a_chain.ids.iter().any(|id| id == b) || b_chain.ids.iter().any(|id| id == a))
    }

    pub(crate) async fn verify(&self, conn: &mut sqlx::PgConnection) -> WorkflowResult<()> {
        let mut current = repo::roots(conn, self.account).await?;
        if self.only_organizer {
            current.retain(|r| r.kind == "organizer");
        }
        if current != self.records {
            return Err(WorkflowError::RegistryChanged);
        }
        Ok(())
    }

    pub(crate) fn rule(&self, rule: &OrganizerRule) -> WorkflowResult<()> {
        let p = rule.params();
        if rule.manual() {
            if p.target_dir_id.is_empty() {
                return Ok(());
            }
            if self
                .roots
                .get(&p.target_dir_id)
                .is_none_or(|root| root.path != p.target_dir_path)
            {
                return Err(WorkflowError::PathChanged);
            }
            if let (Some(id), Some(path)) = (&p.trash_dir_id, &p.trash_dir_path) {
                if self.roots.get(id).is_none_or(|root| root.path != *path) {
                    return Err(WorkflowError::PathChanged);
                }
                if self.overlap(id, &p.target_dir_id)? {
                    return Err(WorkflowError::Overlap);
                }
            }
            for record in &self.records {
                if record.kind == "organizer"
                    && (self.overlap(&p.target_dir_id, &record.source_id)?
                        || p.trash_dir_id
                            .as_ref()
                            .map(|id| self.overlap(id, &record.source_id))
                            .transpose()?
                            .unwrap_or(false))
                {
                    return Err(WorkflowError::Overlap);
                }
            }
            return Ok(());
        }
        if p.config.rename_only {
            if self
                .roots
                .get(&p.source_dir_id)
                .is_none_or(|root| root.path != p.source_dir_path)
            {
                return Err(WorkflowError::PathChanged);
            }
            for record in &self.records {
                if record.kind == "task"
                    && self.roots[&p.source_dir_id].ids.contains(&record.source_id)
                {
                    continue;
                }
                if record.kind != "policy" && self.overlap(&p.source_dir_id, &record.source_id)? {
                    return Err(WorkflowError::Overlap);
                }
                if let Some(trash) = &record.trash_id
                    && self.overlap(&p.source_dir_id, trash)?
                {
                    return Err(WorkflowError::Overlap);
                }
            }
            return Ok(());
        }
        let mut own = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
        own.extend(p.trash_dir_id.as_deref());
        for (i, a) in own.iter().enumerate() {
            for b in own.iter().skip(i + 1) {
                if self.overlap(a, b)? {
                    return Err(WorkflowError::Overlap);
                }
            }
        }
        for (id, path) in [
            (&p.source_dir_id, &p.source_dir_path),
            (&p.target_dir_id, &p.target_dir_path),
        ] {
            if self.roots.get(id).is_none_or(|root| root.path != *path) {
                return Err(WorkflowError::PathChanged);
            }
        }
        if let (Some(id), Some(path)) = (&p.trash_dir_id, &p.trash_dir_path)
            && self.roots.get(id).is_none_or(|root| root.path != *path)
        {
            return Err(WorkflowError::Overlap);
        }
        for record in &self.records {
            if record.kind != "task" && record.id.to_string() == p.id {
                continue;
            }
            if record.kind == "task" || record.kind == "policy" {
                for id in std::iter::once(&record.source_id).chain(record.trash_id.iter()) {
                    if self.overlap(&p.source_dir_id, id)? {
                        return Err(WorkflowError::Overlap);
                    }
                }
            } else {
                // Different rules cannot own overlapping inboxes or use another inbox as a destination.
                for id in [&record.source_id]
                    .into_iter()
                    .chain(record.target_id.iter())
                    .chain(record.trash_id.iter())
                {
                    if self.overlap(&p.source_dir_id, id)? {
                        return Err(WorkflowError::Overlap);
                    }
                }
                for id in own.iter().skip(1) {
                    if self.overlap(id, &record.source_id)? {
                        return Err(WorkflowError::Overlap);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Caller holds rule then global registry session locks; HTTP remains outside transactions.
pub(crate) async fn check_execution_roots(
    app: &App,
    rule: &OrganizerRule,
    paths: organizer::Paths,
    entries: &[vane_organizer::InputEntry],
) -> WorkflowResult<()> {
    let p = rule.params();
    let account =
        Uuid::parse_str(&p.account_id).map_err(|_| WorkflowError::Invalid("规则账号无效"))?;
    let mut extra = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
    extra.extend(p.trash_dir_id.as_deref());
    let check = IsolationCheck::resolve_observed(
        app,
        account,
        &extra,
        false,
        Duration::from_secs(30),
        paths,
        (!p.config.rename_only).then_some(p.id.as_str()),
    )
    .await?;
    check.rule(rule)?;
    check.protect_roots(rule, entries)?;
    let mut conn = app.pool.acquire().await.map_err(DbError::from)?;
    check.verify(&mut conn).await
}

pub(crate) async fn check_task(
    app: &App,
    account: Uuid,
    root: &str,
) -> WorkflowResult<IsolationCheck> {
    let check = IsolationCheck::resolve(app, account, &[root], true).await?;
    for record in check.records.iter().filter(|r| r.kind == "organizer") {
        if check.overlap(root, &record.source_id)? {
            return Err(WorkflowError::Overlap);
        }
    }
    Ok(check)
}
pub(crate) async fn verify_task(
    check: &IsolationCheck,
    conn: &mut sqlx::PgConnection,
) -> WorkflowResult<()> {
    check.verify(conn).await
}

pub(crate) async fn locked<T, E: From<WorkflowError>>(
    app: &App,
    id: Uuid,
    work: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let guard = app
        .locks
        .try_acquire(LockDomain::Organizer, id)
        .await
        .map_err(WorkflowError::from)?
        .ok_or(WorkflowError::Busy)?;
    let result = work.await;
    guard.unlock().await.map_err(WorkflowError::from)?;
    result
}

// Verify paths before optional naming and recheck registry ownership afterwards.
pub(crate) async fn scan_plan<E: From<WorkflowError>>(
    app: &App,
    row: &repo::RuleRow,
    automatic: bool,
    enhance: impl AsyncFnOnce(OrganizerPlan) -> Result<OrganizerPlan, E>,
) -> Result<OrganizerPlan, E> {
    let rule = row.rule().map_err(WorkflowError::from)?;
    if rule.manual() {
        return Err(WorkflowError::Invalid("请从网盘管理选择文件后预演").into());
    }
    let (plan, roots) = observe(
        app,
        row.account_id,
        &rule,
        rule.binding().map_err(WorkflowError::from)?,
        None,
        None,
        automatic,
    )
    .await?;
    let plan = enhance(plan).await?;
    roots.recheck(app).await?;
    Ok(plan)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn selected_plan(
    app: &App,
    row: &repo::RuleRow,
    parent: &str,
    path: &str,
    ids: &[String],
    order: Option<&[String]>,
    target: Option<(&str, &str)>,
    rename_only: bool,
) -> WorkflowResult<OrganizerPlan> {
    let policy = row.rule()?;
    let (rule, binding) = if rename_only {
        if target.is_some() {
            return Err(WorkflowError::Invalid("原地改名不能指定归档目标"));
        }
        policy.rename_selection(parent, path, order)?
    } else {
        policy.with_selection(parent, path, order, target)?
    };
    let (plan, roots) =
        observe(app, row.account_id, &rule, binding, Some(ids), None, false).await?;
    roots.recheck(app).await?;
    Ok(plan)
}

/// Run the second complete observation inside the execution lease. The
/// confirmed pages also supply the journal baseline, without a third scan.
pub(crate) async fn confirm(
    app: &App,
    prior: &OrganizerPlan,
) -> WorkflowResult<(vane_organizer::ExecutionWorld, OrganizerPlan)> {
    let binding = prior
        .snapshot()
        .binding
        .as_ref()
        .ok_or(WorkflowError::Inactive)?;
    let id = Uuid::parse_str(&binding.rule_id).map_err(|_| WorkflowError::Inactive)?;
    let row = repo::get(&app.pool, id)
        .await?
        .ok_or(WorkflowError::Inactive)?;
    let rule = row.rule()?;
    if rule.manual()
        || !rule.matches_plan(prior)?
        || !rule.params().config.auto_execute
        || prior.snapshot().config.inbox_baseline.is_none()
    {
        return Err(WorkflowError::Inactive);
    }
    let mut world = vane_organizer::ExecutionWorld::new();
    let (plan, roots) = observe(
        app,
        row.account_id,
        &rule,
        rule.binding()?,
        None,
        Some(&mut world),
        true,
    )
    .await?;
    roots.recheck(app).await?;
    // An AI response is valid only for the exact observation it described.
    // Admission must never send names or try another provider under its lease.
    if !prior.snapshot().naming_candidates.is_empty() || !prior.snapshot().naming_issues.is_empty()
    {
        let mut raw = prior.snapshot().clone();
        raw.naming_candidates.clear();
        raw.naming_issues.clear();
        if &raw != plan.snapshot() {
            return Err(WorkflowError::Inactive);
        }
        return Ok((world, prior.clone()));
    }
    Ok((world, plan))
}

async fn observe(
    app: &App,
    account: Uuid,
    rule: &OrganizerRule,
    binding: vane_organizer::PlanBinding,
    selected: Option<&[String]>,
    baseline: Option<&mut vane_organizer::ExecutionWorld>,
    automatic: bool,
) -> WorkflowResult<(OrganizerPlan, IsolationCheck)> {
    if !rule.runnable() {
        return Err(WorkflowError::Inactive);
    }
    let p = rule.params();
    let mut extra = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
    extra.extend(p.trash_dir_id.as_deref());
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(AccountId::from_uuid(account))
        .await?;
    if app
        .provider(info.driver_kind().as_str())
        .organizer
        .is_none()
    {
        return Err(WorkflowError::Invalid("该驱动不支持整理"));
    }
    let source =
        FileId::new(&p.source_dir_id).map_err(|_| WorkflowError::Invalid("源目录 ID 无效"))?;
    let target =
        FileId::new(&p.target_dir_id).map_err(|_| WorkflowError::Invalid("目标目录 ID 无效"))?;
    let trash = if p.config.cleanup_mode == vane_organizer::CleanupMode::MoveToTrashDir {
        Some(
            FileId::new(
                p.trash_dir_id
                    .as_deref()
                    .ok_or(WorkflowError::Invalid("杂项回收目录 ID 缺失"))?,
            )
            .map_err(|_| WorkflowError::Invalid("杂项回收目录 ID 无效"))?,
        )
    } else {
        None
    };
    let exts = app
        .cfg()
        .video_extensions
        .iter()
        .map(|e| e.as_str().to_owned())
        .collect::<Vec<_>>();
    let mut config = p.config.clone();
    if !automatic {
        config.inbox_baseline = None;
    }
    let engine = OrganizerEngine::with_video_extensions(config, &exts)?;
    let reads = organizer::Reads::new(&binding);
    let mut scan = organizer::CompleteScan::with_reads(app, &info, Some(&reads))
        .map_err(WorkflowError::Scan)?;
    if baseline.is_some() {
        scan.capture_baseline();
    }
    let (entries, names, trash_names) = scan
        .preview(&source, &target, trash.as_ref(), &engine, selected)
        .await
        .map_err(WorkflowError::Scan)?;
    if let Some(world) = baseline {
        *world = scan.into_baseline().ok_or(WorkflowError::ScanChanged)?;
    }
    let paths = reads.finish().map_err(|_| WorkflowError::ScanChanged)?;
    let check = IsolationCheck::resolve_observed(
        app,
        account,
        &extra,
        false,
        organizer::READ_ADMISSION_TIMEOUT,
        paths,
        (!p.config.rename_only).then_some(p.id.as_str()),
    )
    .await?;
    check.rule(rule)?;
    check.protect_roots(rule, &entries)?;
    let engine = if automatic
        && !entries.is_empty()
        && app
            .provider(info.driver_kind().as_str())
            .downloads
            .is_some()
    {
        let mut config = engine.config().clone();
        config
            .inbox_baseline
            .as_mut()
            .ok_or(WorkflowError::Inactive)?
            .downloading =
            crate::admin::offline_tasks::download_holds(app, account, &p.source_dir_id, &entries)
                .await
                .map_err(|_| WorkflowError::ScanChanged)?;
        OrganizerEngine::with_video_extensions(config, &exts)?
    } else {
        engine
    };
    let plan = engine.plan_with_trash(entries, names, trash_names, Some(binding))?;
    Ok((plan, check))
}

impl IsolationCheck {
    async fn recheck(self, app: &App) -> WorkflowResult<()> {
        let mut conn = app.pool.acquire().await.map_err(DbError::from)?;
        self.verify(&mut conn).await
    }
}
pub(crate) async fn organizer_admission(app: &App) -> WorkflowResult<vane_jobs::capacity::Permit> {
    vane_db::repos::recovery::require(&app.pool).await?;
    let wait = std::time::Duration::from_secs(app.cfg().resources.params().organizer_wait_secs);
    app.background
        .organizer
        .acquire(wait)
        .await
        .map_err(WorkflowError::Admission)
}
pub(crate) async fn dispatch(
    app: &Arc<App>,
    reservation: organizer_execution::ExecutionReservation,
    permit: vane_jobs::capacity::Permit,
) -> WorkflowResult<()> {
    let worker_app = app.clone();
    if let Err((reservation, _permit)) = app.runs.spawn_with((reservation, permit), move |(reservation, permit)| async move {
        let _permit = permit;
        if reservation.execute(&worker_app, Arc::new(std::sync::atomic::AtomicBool::new(false))).await.is_err() {
            // Durable checkpoint is authoritative. Never retry a possibly sent write here.
            tracing::warn!("organizer worker stopped; inspect durable execution journal before explicit recovery");
        }
    }) {
        reservation.release().await?;
        return Err(WorkflowError::Stopped);
    }
    Ok(())
}

pub(crate) async fn scheduled_checks(app: &Arc<App>) {
    let Ok(ids) = repo::due_checks(&app.pool).await else {
        tracing::warn!("cannot list scheduled organizer checks");
        return;
    };
    for id in ids {
        if app.runs.is_closed() {
            break;
        }
        tokio::time::sleep(crate::scheduler::deterministic_stagger(id)).await;
        if app.runs.is_closed() {
            break;
        }
        if check_rule(app, id).await.is_err() {
            tracing::warn!(%id, "scheduled organizer check deferred");
        }
    }
}

fn needs_automatic_naming(plan: &OrganizerPlan) -> bool {
    let s = plan.snapshot();
    s.config.auto_execute
        && s.config.ai_fallback_enabled
        && s.naming_issues.is_empty()
        && s.naming_candidates.is_empty()
        && !plan.ai_naming_groups().is_empty()
}

async fn check_rule(app: &Arc<App>, id: Uuid) -> WorkflowResult<()> {
    let permit = organizer_admission(app).await?;
    let candidate = locked::<_, WorkflowError>(app, id, async {
        let Some(row) = repo::get(&app.pool, id).await? else {
            return Ok(None);
        };
        let rule = row.rule()?;
        let config = &rule.params().config;
        if !rule.runnable() || !config.auto_execute {
            return Ok(None);
        };
        let Some(check) = repo::begin_check(&app.pool, &row).await? else {
            return Ok(None);
        };
        if repo::unresolved(&app.pool, id).await? {
            repo::finish_check(&app.pool, &row, None).await?;
            return Ok(None);
        }
        let (revision, enabled) = vane_db::repos::settings::organizer_write(&app.pool).await?;
        if !enabled
            || config
                .inbox_baseline
                .as_ref()
                .is_none_or(|b| Some(b.revision) != revision)
        {
            repo::finish_check(&app.pool, &row, None).await?;
            return Ok(None);
        }
        // Selection is provisional. Admission repeats the complete preview
        // under all locks and compares each destination before journaling any write.
        if enabled
            && let Some(hash) = check.previous.as_deref()
            && let Some(run) = repo::available_preview(&app.pool, id, hash).await?
            && let Some((_, plan)) = repo::get_plan(&app.pool, run).await?
            && !needs_automatic_naming(&plan)
            && let AutomaticDecision::Execute(ids) = plan.automatic_decision(Some(hash), enabled)
        {
            return Ok(Some((run, hash.to_owned(), ids)));
        }
        let plan = scan_plan(app, &row, true, async |plan| Ok::<_, WorkflowError>(plan)).await?;
        let writable = write_enabled(app).await?;
        let naming = writable && needs_automatic_naming(&plan);
        if naming
            && check.previous.as_deref() == Some(plan.hash())
            && repo::available_preview(&app.pool, id, plan.hash())
                .await?
                .is_some()
        {
            // Serialize one attempt per stable observation. A rejected or rotated
            // provider leaves the names for manual handling rather than retrying.
            let Ok(named) = crate::admin::enhance_organizer(app, &plan).await else {
                repo::finish_check(&app.pool, &row, None).await?;
                return Ok(None);
            };
            let run = repo::save_plan(&app.pool, id, &named).await?;
            if let AutomaticDecision::Execute(ids) =
                named.automatic_decision(Some(named.hash()), write_enabled(app).await?)
            {
                return Ok(Some((run, named.hash().to_owned(), ids)));
            }
            repo::finish_check(&app.pool, &row, None).await?;
            return Ok(None);
        }
        let next_hash = match plan.automatic_decision(None, writable) {
            AutomaticDecision::Observe(hash) => Some(hash),
            _ if naming => Some(plan.hash()),
            _ => None,
        };
        if repo::available_preview(&app.pool, id, plan.hash())
            .await?
            .is_none()
        {
            repo::save_plan(&app.pool, id, &plan).await?;
        }
        repo::finish_check(&app.pool, &row, next_hash).await?;
        Ok(None)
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
        .await?;
        dispatch(app, reservation, permit).await?;
    }
    Ok(())
}
