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
    #[cfg(feature = "organizer-probe")]
    #[error("probe path changed")]
    ProbeChanged,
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
            let file =
                FileId::new(&id).map_err(|_| WorkflowError::Invalid("已保存目录 ID 无效"))?;
            let chain = directory_path::resolve_with_wait(
                app,
                AccountId::from_uuid(account),
                &file,
                admission_timeout,
            )
            .await?;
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
            if record.kind == "organizer" && record.id.to_string() == p.id {
                continue;
            }
            if record.kind == "task" {
                if self.overlap(&p.source_dir_id, &record.source_id)? {
                    return Err(WorkflowError::Overlap);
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
pub(crate) async fn check_execution_roots(app: &App, rule: &OrganizerRule) -> WorkflowResult<()> {
    let p = rule.params();
    let account =
        Uuid::parse_str(&p.account_id).map_err(|_| WorkflowError::Invalid("规则账号无效"))?;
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
pub(crate) async fn check_probe(
    app: &App,
    account: Uuid,
    root: &str,
    path: &str,
) -> WorkflowResult<()> {
    let check =
        IsolationCheck::resolve_with_wait(app, account, &[root], false, Duration::from_secs(30))
            .await?;
    let resolved = check.roots.get(root).ok_or(WorkflowError::Overlap)?;
    if resolved.path != path || resolved.ids.len() < 2 || root == "0" {
        return Err(WorkflowError::ProbeChanged);
    }
    for record in &check.records {
        for other in [&record.source_id]
            .into_iter()
            .chain(record.target_id.iter())
            .chain(record.trash_id.iter())
        {
            if check.overlap(root, other)? {
                return Err(WorkflowError::Overlap);
            }
        }
    }
    Ok(())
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

// Keep optional manual naming inside the same before/after root checks.
pub(crate) async fn scan_plan<E: From<WorkflowError>>(
    app: &App,
    row: &repo::RuleRow,
    enhance: impl AsyncFnOnce(OrganizerPlan) -> Result<OrganizerPlan, E>,
) -> Result<OrganizerPlan, E> {
    let rule = row.rule().map_err(WorkflowError::from)?;
    let (plan, roots) = observe(app, row.account_id, &rule).await?;
    let plan = enhance(plan).await?;
    roots.recheck(app, &rule).await?;
    Ok(plan)
}

async fn observe(
    app: &App,
    account: Uuid,
    rule: &OrganizerRule,
) -> WorkflowResult<(OrganizerPlan, IsolationCheck)> {
    if !rule.runnable() {
        return Err(WorkflowError::Inactive);
    }
    let p = rule.params();
    let mut extra = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
    extra.extend(p.trash_dir_id.as_deref());
    let check = IsolationCheck::resolve_with_wait(
        app,
        account,
        &extra,
        false,
        organizer::READ_ADMISSION_TIMEOUT,
    )
    .await?;
    check.rule(rule)?;
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(AccountId::from_uuid(account))
        .await?;
    let source =
        FileId::new(&p.source_dir_id).map_err(|_| WorkflowError::Invalid("源目录 ID 无效"))?;
    let target =
        FileId::new(&p.target_dir_id).map_err(|_| WorkflowError::Invalid("目标目录 ID 无效"))?;
    let (entries, names) = organizer::scan(app, &info, &source, &target)
        .await
        .map_err(WorkflowError::Scan)?;
    let exts = app
        .cfg()
        .video_extensions
        .iter()
        .map(|e| e.as_str().to_owned())
        .collect::<Vec<_>>();
    let engine = OrganizerEngine::with_video_extensions(p.config.clone(), &exts)?;
    let plan = engine.plan(entries, names, Some(rule.binding()?))?;
    Ok((plan, check))
}

impl IsolationCheck {
    async fn recheck(self, app: &App, rule: &OrganizerRule) -> WorkflowResult<()> {
        let p = rule.params();
        let mut extra = vec![p.source_dir_id.as_str(), p.target_dir_id.as_str()];
        extra.extend(p.trash_dir_id.as_deref());
        // Resolve again outside a transaction, then commit against the registry snapshot.
        let after = IsolationCheck::resolve_with_wait(
            app,
            self.account,
            &extra,
            false,
            organizer::READ_ADMISSION_TIMEOUT,
        )
        .await?;
        after.rule(rule)?;
        if self.records != after.records || self.roots != after.roots {
            return Err(WorkflowError::ScanChanged);
        }
        Ok(())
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
        if check_rule(app, id).await.is_err() {
            tracing::warn!(%id,"scheduled organizer check deferred");
        }
    }
}

async fn check_rule(app: &Arc<App>, id: Uuid) -> WorkflowResult<()> {
    let permit = organizer_admission(app).await?;
    let candidate = locked::<_, WorkflowError>(app, id, async {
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
        let plan = scan_plan(app, &row, async |plan| Ok::<_, WorkflowError>(plan)).await?;
        let decision =
            plan.automatic_decision(check.previous.as_deref(), write_enabled(app).await?);
        let (next_hash, selection) = match decision {
            AutomaticDecision::Ineligible => (None, None),
            AutomaticDecision::Observe(hash) => (Some(hash), None),
            AutomaticDecision::Execute(ids) => (None, Some(ids)),
        };
        let run =
            if selection.is_some() || !repo::latest_matches(&app.pool, id, plan.hash()).await? {
                Some(repo::save_plan(&app.pool, id, &plan).await?)
            } else {
                None
            };
        repo::finish_check(&app.pool, &row, minutes, next_hash).await?;
        Ok(run
            .zip(selection)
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
        .await?;
        dispatch(app, reservation, permit).await?;
    }
    Ok(())
}
