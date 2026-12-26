//! Session, registry and storage adapters for organizer admission.
use super::{App, ExecutionError, Result, checked_binding, claim_locks, live, locks, world};
use uuid::Uuid;
use vane_db::{
    PgAdvisoryLockGuard,
    repos::{organizer as rules, organizer_executions as repo},
};
use vane_organizer::{
    AdmissionExecution, ExecutionAdmissionError, ExecutionAdmissionObserver,
    ExecutionAdmissionStore, ExecutionClaimScope, ExecutionRun, ExecutionWorld, OrganizerPlan,
    enums::OrganizerExecutionEnvironment as Environment,
};

pub(super) struct Lease {
    pub(super) priority: super::priority::Priority,
    pub(super) rule_guard: PgAdvisoryLockGuard,
    pub(super) roots_guard: PgAdvisoryLockGuard,
    pub(super) task_guards: Vec<PgAdvisoryLockGuard>,
    claims: Vec<Uuid>,
}
pub(super) struct Store<'a>(pub(super) &'a App, pub(super) Option<Uuid>);

#[async_trait::async_trait]
impl ExecutionAdmissionStore for Store<'_> {
    type Error = ExecutionError;
    type Lease = Lease;
    async fn require(&self, environment: Environment) -> Result<()> {
        if environment == Environment::Open115 {
            live(self.0).await?;
        }
        Ok(())
    }
    async fn preview(&self, id: Uuid) -> Result<Option<OrganizerPlan>> {
        if self.1.is_none()
            && let Some((_, draft)) = self.0.organizer_drafts.get(&id).await
        {
            return Ok(Some((*draft).clone()));
        }
        if !rules::scoped_preview(&self.0.pool, id).await? {
            return Ok(None);
        }
        Ok(rules::get_plan(&self.0.pool, id)
            .await?
            .map(|(_, plan)| plan))
    }
    async fn load(&self, id: Uuid) -> Result<Option<AdmissionExecution>> {
        let Some(stored) = repo::get(&self.0.pool, id).await? else {
            return Ok(None);
        };
        let snapshot = stored.journal.snapshot();
        let preview = Uuid::parse_str(&snapshot.preview_run_id)
            .map_err(|_| ExecutionError::BindingChanged)?;
        let rule =
            Uuid::parse_str(&snapshot.rule_id).map_err(|_| ExecutionError::BindingChanged)?;
        let current = rules::get(&self.0.pool, rule)
            .await?
            .ok_or(ExecutionError::NotFound)?
            .rule()?;
        if !rules::scoped_preview(&self.0.pool, preview).await?
            || (stored.plan.snapshot().config.inbox_baseline.is_some()
                && !current.matches_plan(&stored.plan)?)
        {
            return Err(ExecutionError::BindingChanged);
        }
        Ok(Some(AdmissionExecution::new(
            ExecutionRun::new(
                stored.plan,
                stored.journal,
                stored.environment,
                stored.revision,
            )?,
            stored.cancel_requested,
        )))
    }
    async fn reserve(&self, rule: Uuid) -> Result<Lease> {
        let (rule_guard, roots_guard) = locks(self.0, rule).await?;
        // Start before the first upstream baseline read, including explicit resume.
        let account = rules::get(&self.0.pool, rule)
            .await?
            .ok_or(ExecutionError::NotFound)?
            .account_id;
        Ok(Lease {
            priority: self.0.organizing.enter(account),
            rule_guard,
            roots_guard,
            task_guards: vec![],
            claims: vec![],
        })
    }
    async fn consumed(&self, preview: Uuid) -> Result<bool> {
        Ok(repo::for_preview(&self.0.pool, preview).await?.is_some())
    }
    async fn closed(&self, id: Uuid) -> Result<bool> {
        Ok(
            vane_db::repos::organizer_dispositions::get(&self.0.pool, id)
                .await?
                .is_some(),
        )
    }
    async fn runnable(&self, rule: Uuid) -> Result<bool> {
        let Some(current) = rules::get(&self.0.pool, rule).await? else {
            return Ok(false);
        };
        Ok(current.rule()?.runnable())
    }
    async fn claim(&self, lease: &mut Lease, scope: ExecutionClaimScope) -> Result<()> {
        let claims = match scope {
            ExecutionClaimScope::New {
                rule_id,
                target_path,
                environment: Environment::Open115,
            } => {
                if self.1.is_some() && rules::unresolved(&self.0.pool, rule_id).await? {
                    return Err(ExecutionError::Busy);
                }
                repo::affected_tasks(&self.0.pool, rule_id, target_path.as_deref()).await?
            }
            ExecutionClaimScope::New { .. } => vec![],
            ExecutionClaimScope::Existing { execution_id } => {
                repo::claims(&self.0.pool, execution_id).await?
            }
        };
        lease.task_guards = claim_locks(self.0, &claims).await?;
        lease.claims = claims;
        Ok(())
    }
    async fn insert(&self, lease: &Lease, execution: &ExecutionRun) -> Result<()> {
        // Edits and admission share the rule lease. An edit may have won
        // between the initial lookup and reserve. Never freeze the old view.
        let id = Uuid::parse_str(&execution.journal().snapshot().preview_run_id)
            .map_err(|_| ExecutionError::BindingChanged)?;
        let source = if let Some(observation) = self.1 {
            repo::AdmissionSource::Automatic { observation }
        } else if let Some((_, draft)) = self.0.organizer_drafts.get(&id).await {
            if draft.hash() != execution.plan().hash() {
                return Err(ExecutionError::BindingChanged);
            }
            repo::AdmissionSource::Draft
        } else {
            repo::AdmissionSource::Saved
        };
        repo::insert_for_admission(
            &self.0.pool,
            execution.plan(),
            execution.journal(),
            execution.environment(),
            &lease.claims,
            self.0
                .operator
                .startup()
                .resources
                .params()
                .organizer_unfinished,
            source,
        )
        .await?;
        if source == repo::AdmissionSource::Draft {
            self.0.organizer_drafts.invalidate(&id).await;
        }
        Ok(())
    }
    async fn request_resume(&self, id: Uuid) -> Result<()> {
        repo::request_resume(&self.0.pool, id).await?;
        Ok(())
    }
    async fn release(&self, lease: Lease) -> Result<()> {
        for guard in lease.task_guards {
            guard.unlock().await?;
        }
        lease.roots_guard.unlock().await?;
        lease.rule_guard.unlock().await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl ExecutionAdmissionObserver for Store<'_> {
    type Error = ExecutionError;
    async fn baseline(
        &self,
        plan: &OrganizerPlan,
    ) -> Result<(ExecutionWorld, Option<OrganizerPlan>)> {
        if self.1.is_some() {
            return crate::organizer_workflow::confirm(self.0, plan)
                .await
                .map(|(world, current)| (world, Some(current)))
                .map_err(|_| ExecutionError::Scan);
        }
        let (info, _) = checked_binding(self.0, plan, None).await?;
        let reads = crate::organizer::Reads::new(
            plan.snapshot()
                .binding
                .as_ref()
                .ok_or(ExecutionError::BindingChanged)?,
        );
        let actual = world(self.0, &info, plan, None, false, &reads).await?;
        let paths = reads.finish().map_err(|_| ExecutionError::BindingChanged)?;
        checked_binding(self.0, plan, Some(paths)).await?;
        Ok((actual, None))
    }
}

pub(super) fn error(error: ExecutionAdmissionError<ExecutionError>) -> ExecutionError {
    match error {
        ExecutionAdmissionError::Infrastructure(error) => error,
        ExecutionAdmissionError::Domain(error) => ExecutionError::Domain(error),
        ExecutionAdmissionError::Missing => ExecutionError::NotFound,
        ExecutionAdmissionError::AlreadyStarted => ExecutionError::AlreadyStarted,
        ExecutionAdmissionError::Disposed => ExecutionError::Disposed,
        ExecutionAdmissionError::EnvironmentChanged => ExecutionError::EnvironmentChanged,
        ExecutionAdmissionError::BindingChanged => ExecutionError::BindingChanged,
    }
}
