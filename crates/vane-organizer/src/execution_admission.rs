//! Fixed execution admission and explicit recovery qualification.
use crate::enums::OrganizerExecutionEnvironment as Environment;
use crate::{ExecutionJournal, ExecutionRun, ExecutionWorld, OrganizerError, OrganizerPlan};
use std::error::Error as StdError;
use uuid::Uuid;

pub struct AdmissionExecution {
    execution: ExecutionRun,
    cancel_requested: bool,
}

#[cfg(test)]
#[path = "execution_admission_tests.rs"]
mod tests;
impl AdmissionExecution {
    pub fn new(execution: ExecutionRun, cancel_requested: bool) -> Self {
        Self {
            execution,
            cancel_requested,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ExecutionClaimScope {
    New {
        target_path: Option<String>,
        rule_id: Uuid,
        environment: Environment,
    },
    Existing {
        execution_id: Uuid,
    },
}

/// Opaque session ownership is returned to the process supervisor, which must
/// retain it for the whole execution. No connection type enters domain code.
pub struct PreparedExecution<L> {
    execution: ExecutionRun,
    lease: L,
    cancel_requested: bool,
}
impl<L> PreparedExecution<L> {
    pub fn into_parts(self) -> (ExecutionRun, L, bool) {
        (self.execution, self.lease, self.cancel_requested)
    }
}

#[async_trait::async_trait]
pub trait ExecutionAdmissionStore: Send + Sync {
    type Error: StdError + Send + Sync + 'static;
    type Lease: Send;
    async fn require(&self, environment: Environment) -> Result<(), Self::Error>;
    async fn preview(&self, id: Uuid) -> Result<Option<OrganizerPlan>, Self::Error>;
    async fn load(&self, id: Uuid) -> Result<Option<AdmissionExecution>, Self::Error>;
    /// Acquire the rule and root sessions in the documented order.
    async fn reserve(&self, rule: Uuid) -> Result<Self::Lease, Self::Error>;
    async fn consumed(&self, preview: Uuid) -> Result<bool, Self::Error>;
    async fn closed(&self, id: Uuid) -> Result<bool, Self::Error>;
    async fn runnable(&self, rule: Uuid) -> Result<bool, Self::Error>;
    /// New admission captures affected tasks; resume keeps the original claims.
    async fn claim(
        &self,
        lease: &mut Self::Lease,
        scope: ExecutionClaimScope,
    ) -> Result<(), Self::Error>;
    /// Atomically check bounded unfinished capacity and persist exact identity,
    /// plan, journal, environment and claims before returning acceptance.
    async fn insert(
        &self,
        lease: &Self::Lease,
        execution: &ExecutionRun,
    ) -> Result<(), Self::Error>;
    async fn request_resume(&self, id: Uuid) -> Result<(), Self::Error>;
    async fn release(&self, lease: Self::Lease) -> Result<(), Self::Error>;
}

#[async_trait::async_trait]
pub trait ExecutionAdmissionObserver: Send + Sync {
    type Error: StdError + Send + Sync + 'static;
    /// Verify current binding before and after a complete baseline scan.
    /// Only automatic checks supply a second complete observation.
    async fn baseline(
        &self,
        plan: &OrganizerPlan,
    ) -> Result<(ExecutionWorld, Option<OrganizerPlan>), Self::Error>;
}

#[derive(Debug, thiserror::Error)]
pub enum ExecutionAdmissionError<E: StdError + 'static> {
    #[error(transparent)]
    Infrastructure(E),
    #[error(transparent)]
    Domain(#[from] OrganizerError),
    #[error("organizer execution or preview was not found")]
    Missing,
    #[error("organizer preview or execution is already terminal or consumed")]
    AlreadyStarted,
    #[error("organizer execution has been explicitly closed")]
    Disposed,
    #[error("organizer execution belongs to a different environment")]
    EnvironmentChanged,
    #[error("organizer execution binding changed")]
    BindingChanged,
}

pub struct ExecutionAdmissionService<'a, S, O> {
    store: &'a S,
    observer: &'a O,
}
impl<'a, S, O> ExecutionAdmissionService<'a, S, O>
where
    S: ExecutionAdmissionStore,
    O: ExecutionAdmissionObserver<Error = S::Error>,
{
    pub fn new(store: &'a S, observer: &'a O) -> Self {
        Self { store, observer }
    }

    fn rule(plan: &OrganizerPlan) -> Result<Uuid, ExecutionAdmissionError<S::Error>> {
        plan.snapshot()
            .binding
            .as_ref()
            .and_then(|b| Uuid::parse_str(&b.rule_id).ok())
            .ok_or(ExecutionAdmissionError::BindingChanged)
    }

    pub async fn prepare(
        &self,
        preview: Uuid,
        hash: &str,
        selected: Vec<String>,
        environment: Environment,
    ) -> Result<PreparedExecution<S::Lease>, ExecutionAdmissionError<S::Error>> {
        self.store
            .require(environment)
            .await
            .map_err(ExecutionAdmissionError::Infrastructure)?;
        let plan = self
            .store
            .preview(preview)
            .await
            .map_err(ExecutionAdmissionError::Infrastructure)?
            .ok_or(ExecutionAdmissionError::Missing)?;
        if plan.hash() != hash {
            return Err(OrganizerError::HashMismatch.into());
        }
        ExecutionJournal::validate_selection(&plan, &selected)?;
        let rule = Self::rule(&plan)?;
        let mut lease = self
            .store
            .reserve(rule)
            .await
            .map_err(ExecutionAdmissionError::Infrastructure)?;
        let outcome = async {
            if self
                .store
                .consumed(preview)
                .await
                .map_err(ExecutionAdmissionError::Infrastructure)?
            {
                return Err(ExecutionAdmissionError::AlreadyStarted);
            }
            self.store
                .claim(
                    &mut lease,
                    ExecutionClaimScope::New {
                        rule_id: rule,
                        target_path: plan
                            .snapshot()
                            .binding
                            .as_ref()
                            .and_then(|b| b.manual_target_path.clone()),
                        environment,
                    },
                )
                .await
                .map_err(ExecutionAdmissionError::Infrastructure)?;
            let (actual, confirmation) = self
                .observer
                .baseline(&plan)
                .await
                .map_err(ExecutionAdmissionError::Infrastructure)?;
            self.store
                .require(environment)
                .await
                .map_err(ExecutionAdmissionError::Infrastructure)?;
            let (plan, selected, preview) = match confirmation {
                Some(current) if current.hash() != plan.hash() => {
                    let stable = current.stable_selection(&plan, &selected)?;
                    (current, stable, Uuid::now_v7())
                }
                _ => (plan, selected, preview),
            };
            let journal = ExecutionJournal::new(
                Uuid::now_v7().to_string(),
                preview.to_string(),
                &plan,
                selected,
                actual,
            )?;
            let execution = ExecutionRun::new(plan, journal, environment, 0)?;
            self.store
                .insert(&lease, &execution)
                .await
                .map_err(ExecutionAdmissionError::Infrastructure)?;
            Ok(execution)
        }
        .await;
        match outcome {
            Ok(execution) => Ok(PreparedExecution {
                execution,
                lease,
                cancel_requested: false,
            }),
            Err(error) => {
                self.store
                    .release(lease)
                    .await
                    .map_err(ExecutionAdmissionError::Infrastructure)?;
                Err(error)
            }
        }
    }

    /// Explicit recovery only. Never replaces the original execution or claims.
    pub async fn resume(
        &self,
        id: Uuid,
        environment: Environment,
        explicit: bool,
    ) -> Result<PreparedExecution<S::Lease>, ExecutionAdmissionError<S::Error>> {
        self.store
            .require(environment)
            .await
            .map_err(ExecutionAdmissionError::Infrastructure)?;
        let initial = self
            .store
            .load(id)
            .await
            .map_err(ExecutionAdmissionError::Infrastructure)?
            .ok_or(ExecutionAdmissionError::Missing)?;
        if initial.execution.id() != id {
            return Err(ExecutionAdmissionError::BindingChanged);
        }
        let rule = Self::rule(initial.execution.plan())?;
        let mut lease = self
            .store
            .reserve(rule)
            .await
            .map_err(ExecutionAdmissionError::Infrastructure)?;
        let outcome = async {
            let mut stored = self
                .store
                .load(id)
                .await
                .map_err(ExecutionAdmissionError::Infrastructure)?
                .ok_or(ExecutionAdmissionError::Missing)?;
            if stored.execution.id() != id || Self::rule(stored.execution.plan())? != rule {
                return Err(ExecutionAdmissionError::BindingChanged);
            }
            if self
                .store
                .closed(id)
                .await
                .map_err(ExecutionAdmissionError::Infrastructure)?
            {
                return Err(ExecutionAdmissionError::Disposed);
            }
            if stored.execution.environment() != environment {
                return Err(ExecutionAdmissionError::EnvironmentChanged);
            }
            if stored.execution.terminal() {
                return Err(ExecutionAdmissionError::AlreadyStarted);
            }
            if !self
                .store
                .runnable(rule)
                .await
                .map_err(ExecutionAdmissionError::Infrastructure)?
            {
                return Err(ExecutionAdmissionError::BindingChanged);
            }
            self.store
                .claim(
                    &mut lease,
                    ExecutionClaimScope::Existing { execution_id: id },
                )
                .await
                .map_err(ExecutionAdmissionError::Infrastructure)?;
            if explicit {
                self.store
                    .request_resume(id)
                    .await
                    .map_err(ExecutionAdmissionError::Infrastructure)?;
                stored.cancel_requested = false;
            }
            Ok(stored)
        }
        .await;
        match outcome {
            Ok(stored) => Ok(PreparedExecution {
                execution: stored.execution,
                lease,
                cancel_requested: stored.cancel_requested,
            }),
            Err(error) => {
                self.store
                    .release(lease)
                    .await
                    .map_err(ExecutionAdmissionError::Infrastructure)?;
                Err(error)
            }
        }
    }
}
