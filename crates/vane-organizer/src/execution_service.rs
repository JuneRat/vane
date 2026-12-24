//! Durable organizer execution. Adapters retain sessions and perform effects.
use crate::enums::{
    OrganizerExecutionEnvironment as Environment, OrganizerExecutionStatus as Status,
    OrganizerStepStatus as StepStatus,
};
use crate::{ExecutionCommand, ExecutionJournal, ExecutionWorld, OrganizerError, OrganizerPlan};
use std::{
    error::Error as StdError,
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

/// A restored execution and its exact immutable plan. Only this domain advances it.
pub struct ExecutionRun {
    plan: OrganizerPlan,
    journal: ExecutionJournal,
    environment: Environment,
    revision: i64,
    id: Uuid,
}
impl ExecutionRun {
    pub fn new(
        plan: OrganizerPlan,
        journal: ExecutionJournal,
        environment: Environment,
        revision: i64,
    ) -> Result<Self, OrganizerError> {
        if revision < 0 {
            return Err(OrganizerError::InvalidExecution("invalid revision"));
        }
        let journal = ExecutionJournal::restore(&plan, journal.snapshot().clone())?;
        let id = Uuid::parse_str(&journal.snapshot().execution_id)
            .map_err(|_| OrganizerError::InvalidExecution("invalid execution identity"))?;
        Ok(Self {
            plan,
            journal,
            environment,
            revision,
            id,
        })
    }
    pub fn plan(&self) -> &OrganizerPlan {
        &self.plan
    }
    pub fn journal(&self) -> &ExecutionJournal {
        &self.journal
    }
    pub fn environment(&self) -> Environment {
        self.environment
    }
    pub fn revision(&self) -> i64 {
        self.revision
    }
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn terminal(&self) -> bool {
        matches!(
            self.journal.snapshot().status,
            Status::Completed | Status::Failed
        )
    }
}

#[async_trait::async_trait]
pub trait ExecutionStore: Send + Sync {
    type Error: StdError + Send + Sync + 'static;
    /// Commit the exact successor with revision CAS. Completion and cross-domain
    /// handoff must be atomic; return the next revision only after commit.
    async fn checkpoint(&self, execution: &ExecutionRun) -> Result<i64, Self::Error>;
    async fn cancelled(&self, id: Uuid) -> Result<bool, Self::Error>;
    /// Recheck live write configuration and recovery protection. A failed check
    /// denies admission, never grants write permission.
    async fn admitted(&self, execution: &ExecutionRun) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExecutionObservationError {
    #[error("organizer execution binding changed")]
    BindingChanged,
    #[error("organizer execution facts changed")]
    FactsChanged,
    #[error("organizer execution observation failed or is incomplete")]
    ReadFailed,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ObservationScope {
    Before,
    After,
    Archive,
}
#[async_trait::async_trait]
pub trait ExecutionObserver: Send + Sync {
    type Context: Send + Sync;
    /// Verify the runnable binding before and after one complete observation.
    /// Context contains account identity, never HTTP or database handles.
    async fn observe(
        &self,
        execution: &ExecutionRun,
        scope: ObservationScope,
    ) -> Result<(Self::Context, ExecutionWorld), ExecutionObservationError>;
}

/// Only the transport can establish whether a write was actually sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionWriteOutcome {
    /// Proven local refusal before network dispatch; no possibly-sent request.
    NotSent,
    Receipt {
        created_id: Option<String>,
    },
    RateLimited,
    Refused,
    /// Timeout, lost receipt or any other possibly completed side effect.
    Unknown,
}
#[async_trait::async_trait]
pub trait ExecutionWriter<C: Send + Sync>: Send + Sync {
    /// Use shared cloud resources and recheck persisted cancellation, live
    /// admission and the local stop flag immediately before each actual send.
    /// Send the entire journal.in_flight() slice as one request. A dropped
    /// future leaves all of its members unresolved.
    async fn write(
        &self,
        context: &C,
        execution: &ExecutionRun,
        cancel: &AtomicBool,
    ) -> ExecutionWriteOutcome;
}

#[derive(Debug, thiserror::Error)]
pub enum ExecutionServiceError<E: StdError + 'static> {
    #[error(transparent)]
    Storage(E),
    #[error(transparent)]
    Domain(#[from] OrganizerError),
}

pub struct ExecutionService<'a, S, O, W> {
    store: &'a S,
    observer: &'a O,
    writer: &'a W,
}
impl<'a, S, O, W> ExecutionService<'a, S, O, W>
where
    S: ExecutionStore,
    O: ExecutionObserver,
    W: ExecutionWriter<O::Context>,
{
    pub fn new(store: &'a S, observer: &'a O, writer: &'a W) -> Self {
        Self {
            store,
            observer,
            writer,
        }
    }
    async fn checkpoint(
        &self,
        execution: &mut ExecutionRun,
    ) -> Result<(), ExecutionServiceError<S::Error>> {
        let next = self
            .store
            .checkpoint(execution)
            .await
            .map_err(ExecutionServiceError::Storage)?;
        if execution.revision.checked_add(1) != Some(next) {
            return Err(OrganizerError::InvalidExecution("invalid checkpoint revision").into());
        }
        execution.revision = next;
        Ok(())
    }
    async fn review(
        &self,
        execution: &mut ExecutionRun,
        code: &'static str,
    ) -> Result<(), ExecutionServiceError<S::Error>> {
        execution.journal.stop(Status::NeedsReview, code)?;
        self.checkpoint(execution).await
    }
    async fn cancelled(
        &self,
        execution: &ExecutionRun,
        cancel: &AtomicBool,
    ) -> Result<bool, ExecutionServiceError<S::Error>> {
        Ok(cancel.load(Ordering::Acquire)
            || self
                .store
                .cancelled(execution.id())
                .await
                .map_err(ExecutionServiceError::Storage)?)
    }
    async fn checked(
        &self,
        execution: &mut ExecutionRun,
        scope: ObservationScope,
    ) -> Result<Option<(O::Context, ExecutionWorld)>, ExecutionServiceError<S::Error>> {
        match self.observer.observe(execution, scope).await {
            Ok(actual) => Ok(Some(actual)),
            Err(error) => {
                self.review(
                    execution,
                    match error {
                        ExecutionObservationError::BindingChanged => "root_changed",
                        ExecutionObservationError::FactsChanged => "facts_changed",
                        ExecutionObservationError::ReadFailed => "read_failed",
                    },
                )
                .await?;
                Ok(None)
            }
        }
    }
    /// Explicitly authorized work only. Startup never calls this to replay writes.
    pub async fn run(
        &self,
        execution: &mut ExecutionRun,
        cancel: &AtomicBool,
    ) -> Result<(), ExecutionServiceError<S::Error>> {
        if execution.terminal() {
            return Ok(());
        }
        if let Some(i) = execution.journal.current_index()
            && execution.journal.snapshot().steps[i].status == StepStatus::InFlight
        {
            if matches!(
                execution.journal.current(),
                Some(ExecutionCommand::CreateDirectory { .. })
            ) && execution.journal.snapshot().steps[i].created_id.is_none()
            {
                self.review(execution, "uncertain_write").await?;
                return Ok(());
            }
            let Some((_, actual)) = self.checked(execution, ObservationScope::After).await? else {
                return Ok(());
            };
            if execution.journal.observe_after(&actual).is_err() {
                self.review(execution, "uncertain_write").await?;
                return Ok(());
            }
            self.checkpoint(execution).await?;
            if execution.journal.snapshot().status == Status::Completed {
                return Ok(());
            }
        }
        let Some((mut context, mut before)) =
            self.checked(execution, ObservationScope::Before).await?
        else {
            return Ok(());
        };
        if execution.journal.start(&before).is_err() {
            self.review(execution, "facts_changed").await?;
            return Ok(());
        }
        self.checkpoint(execution).await?;
        loop {
            if self.cancelled(execution, cancel).await? {
                execution
                    .journal
                    .stop(Status::Cancelled, "admission_denied")?;
                self.checkpoint(execution).await?;
                return Ok(());
            }
            if execution
                .journal
                .current()
                .is_some_and(ExecutionCommand::cleanup)
                && execution.journal.check_before(&before).is_err()
            {
                self.review(execution, "facts_changed").await?;
                return Ok(());
            }
            if !self.store.admitted(execution).await {
                self.review(execution, "admission_denied").await?;
                return Ok(());
            }
            execution.journal.dispatch_batch()?;
            self.checkpoint(execution).await?;
            match self.writer.write(&context, execution, cancel).await {
                ExecutionWriteOutcome::NotSent => {
                    let Some((_, actual)) =
                        self.checked(execution, ObservationScope::Before).await?
                    else {
                        return Ok(());
                    };
                    let cancelled = self.cancelled(execution, cancel).await?;
                    if execution.journal.not_sent(&actual, cancelled).is_err() {
                        self.review(execution, "facts_changed").await?;
                    } else {
                        self.checkpoint(execution).await?;
                    }
                    return Ok(());
                }
                ExecutionWriteOutcome::Receipt { created_id } => {
                    if execution.journal.receipt(created_id).is_err() {
                        self.review(execution, "uncertain_write").await?;
                        return Ok(());
                    }
                    // Even if reading cancellation fails, persist the receipt
                    // before returning. Recovery must not lose a created ID.
                    let cancelled = self.cancelled(execution, cancel).await;
                    let deferred =
                        matches!(cancelled, Ok(false)) && execution.journal.defer_receipt();
                    self.checkpoint(execution).await?;
                    cancelled?;
                    if deferred {
                        continue;
                    }
                    let journal = &execution.journal;
                    let scope = if execution.plan.snapshot().config.cleanup_mode
                        == crate::CleanupMode::Keep
                        && journal.current_index().is_some_and(|i| {
                            i + journal.in_flight().len() == journal.commands().len()
                        }) {
                        ObservationScope::Archive
                    } else {
                        ObservationScope::After
                    };
                    let Some((observed_context, actual)) = self.checked(execution, scope).await?
                    else {
                        return Ok(());
                    };
                    let verified = match scope {
                        ObservationScope::Archive => execution.journal.observe_archive(&actual),
                        _ => execution.journal.observe_after(&actual),
                    };
                    if verified.is_err() {
                        self.review(execution, "facts_changed").await?;
                        return Ok(());
                    }
                    self.checkpoint(execution).await?;
                    // Reuse only the immediately preceding verified observation within
                    // this run. Never carry it over a pause, restart or recovery.
                    context = observed_context;
                    before = actual;
                    // A directory recycle can affect new children: refresh its
                    // contents immediately before authorizing that operation.
                    if execution.journal.recycling_directory() {
                        let Some(fresh) = self.checked(execution, ObservationScope::Before).await?
                        else {
                            return Ok(());
                        };
                        (context, before) = fresh;
                    }
                }
                ExecutionWriteOutcome::RateLimited => {
                    execution.journal.rate_limited()?;
                    self.checkpoint(execution).await?;
                    return Ok(());
                }
                ExecutionWriteOutcome::Refused => {
                    let Some((_, actual)) =
                        self.checked(execution, ObservationScope::Before).await?
                    else {
                        return Ok(());
                    };
                    if execution.journal.refused(&actual, false).is_ok() {
                        self.checkpoint(execution).await?;
                    } else {
                        self.review(execution, "uncertain_write").await?;
                    }
                    return Ok(());
                }
                ExecutionWriteOutcome::Unknown => {
                    self.review(execution, "uncertain_write").await?;
                    return Ok(());
                }
            }
            if execution.journal.snapshot().status == Status::Completed {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
#[path = "execution_service_tests.rs"]
mod tests;
