//! Operator review use cases. The caller owns organizer/root/claimed-task sessions.
use crate::enums::OrganizerExecutionEnvironment as Environment;
use crate::{
    ExecutionDisposition, ExecutionJournal, ExecutionReview, ObservedWorld, OrganizerPlan,
    ReviewError, ReviewMode, ReviewOptions, ReviewSubject,
};
use async_trait::async_trait;
use uuid::Uuid;

#[derive(Clone)]
pub struct ReviewExecution {
    plan: OrganizerPlan,
    journal: ExecutionJournal,
    environment: Environment,
    revision: i64,
}
impl ReviewExecution {
    pub fn new(
        plan: OrganizerPlan,
        journal: ExecutionJournal,
        environment: Environment,
        revision: i64,
    ) -> Result<Self, ReviewError> {
        if revision < 0 {
            return Err(ReviewError::InvalidSnapshot);
        }
        ExecutionJournal::restore(&plan, journal.snapshot().clone())
            .map_err(|_| ReviewError::InvalidSnapshot)?;
        Ok(Self {
            plan,
            journal,
            environment,
            revision,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReviewStoreError {
    #[error("organizer review execution was not found")]
    Missing,
    #[error("organizer review execution changed")]
    Changed,
    #[error("organizer review storage unavailable or invalid")]
    Storage,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("organizer review observation unavailable or incomplete")]
pub struct ReviewObserverError;

#[async_trait]
pub trait ReviewStore: Send + Sync {
    async fn load(&self, id: Uuid) -> Result<Option<ReviewExecution>, ReviewStoreError>;
    async fn closed(&self, id: Uuid) -> Result<Option<ExecutionDisposition>, ReviewStoreError>;
    /// Fence revision/hash and current local binding in a short transaction.
    async fn close(
        &self,
        id: Uuid,
        execution: &ReviewExecution,
        review: &ExecutionReview,
    ) -> Result<ExecutionDisposition, ReviewStoreError>;
}
#[async_trait]
pub trait ReviewObserver: Send + Sync {
    /// Recheck current account/root/rule binding; inactive rules may be reviewed.
    async fn current(&self, execution: &ReviewExecution) -> Result<bool, ReviewObserverError>;
    /// Read only, through shared cloud resources. No writes or replay are permitted.
    async fn observe(
        &self,
        execution: &ReviewExecution,
        subject: &ReviewSubject,
    ) -> Result<ObservedWorld, ReviewObserverError>;
}

#[derive(Debug, thiserror::Error)]
pub enum ReviewServiceError {
    #[error("organizer execution was not found")]
    Missing,
    #[error("organizer execution revision or binding changed")]
    Changed,
    #[error("organizer execution already has another disposition")]
    Disposed,
    #[error("organizer review changed since confirmation")]
    ObservationChanged,
    #[error("organizer review storage unavailable or invalid")]
    Storage,
    #[error("organizer review observation unavailable or incomplete")]
    Observation,
    #[error(transparent)]
    Review(#[from] ReviewError),
}
impl From<ReviewStoreError> for ReviewServiceError {
    fn from(error: ReviewStoreError) -> Self {
        match error {
            ReviewStoreError::Missing => Self::Missing,
            ReviewStoreError::Changed => Self::Changed,
            ReviewStoreError::Storage => Self::Storage,
        }
    }
}
impl From<ReviewObserverError> for ReviewServiceError {
    fn from(_: ReviewObserverError) -> Self {
        Self::Observation
    }
}

pub struct ReviewService<'a> {
    store: &'a dyn ReviewStore,
    observer: &'a dyn ReviewObserver,
}
impl<'a> ReviewService<'a> {
    pub fn new(store: &'a dyn ReviewStore, observer: &'a dyn ReviewObserver) -> Self {
        Self { store, observer }
    }
    async fn qualify(
        &self,
        id: Uuid,
        revision: i64,
        hash: &str,
    ) -> Result<ReviewExecution, ReviewServiceError> {
        let execution = self
            .store
            .load(id)
            .await?
            .ok_or(ReviewServiceError::Missing)?;
        if execution.journal().snapshot().execution_id != id.to_string()
            || execution.revision() != revision
            || execution
                .journal()
                .hash()
                .map_err(|_| ReviewServiceError::Storage)?
                != hash
        {
            return Err(ReviewServiceError::Changed);
        }
        Ok(execution)
    }
    async fn inspect(
        &self,
        execution: &ReviewExecution,
        options: ReviewOptions<'_>,
    ) -> Result<ExecutionReview, ReviewServiceError> {
        let subject = ExecutionReview::qualify_options(execution.journal(), options)?;
        if !self.observer.current(execution).await? {
            return Err(ReviewServiceError::Changed);
        }
        let observed = self.observer.observe(execution, &subject).await?;
        if !self.observer.current(execution).await? {
            return Err(ReviewServiceError::Changed);
        }
        Ok(match options.mode {
            ReviewMode::PlannedLayout => ExecutionReview::observe(
                execution.journal(),
                execution.environment(),
                execution.revision(),
                observed,
                options.directory,
            )?,
            ReviewMode::CurrentLocation => ExecutionReview::observe_current_location(
                execution.journal(),
                execution.environment(),
                execution.revision(),
                observed,
            )?,
            ReviewMode::CurrentDirectory => ExecutionReview::observe_current_directory(
                execution.journal(),
                execution.environment(),
                execution.revision(),
                observed,
                options.directory,
            )?,
            ReviewMode::CurrentDirectoryLocation => {
                ExecutionReview::observe_current_directory_location(
                    execution.journal(),
                    execution.environment(),
                    execution.revision(),
                    observed,
                    options.directory,
                )?
            }
            ReviewMode::CurrentDirectoryContents => {
                ExecutionReview::observe_current_directory_contents(
                    execution.journal(),
                    execution.environment(),
                    execution.revision(),
                    observed,
                    options.directory,
                )?
            }
        })
    }
    pub async fn preview(
        &self,
        id: Uuid,
        revision: i64,
        hash: &str,
        options: ReviewOptions<'_>,
    ) -> Result<ExecutionReview, ReviewServiceError> {
        if self.store.closed(id).await?.is_some() {
            return Err(ReviewServiceError::Disposed);
        }
        let execution = self.qualify(id, revision, hash).await?;
        self.inspect(&execution, options).await
    }
    pub async fn close(
        &self,
        id: Uuid,
        revision: i64,
        hash: &str,
        confirmed_review: &str,
        options: ReviewOptions<'_>,
    ) -> Result<ExecutionDisposition, ReviewServiceError> {
        if let Some(closed) = self.store.closed(id).await? {
            let same = closed.snapshot().expected_revision == revision
                && closed.snapshot().journal_hash == hash
                && closed.review_hash()? == Some(confirmed_review.into())
                && closed
                    .review()
                    .and_then(ExecutionReview::operator_directory)
                    == options.directory
                && closed
                    .review()
                    .is_some_and(|review| review.mode() == options.mode);
            return if same {
                Ok(closed)
            } else {
                Err(ReviewServiceError::Disposed)
            };
        }
        let execution = self.qualify(id, revision, hash).await?;
        let review = self.inspect(&execution, options).await?;
        if review.hash()? != confirmed_review {
            return Err(ReviewServiceError::ObservationChanged);
        }
        Ok(self.store.close(id, &execution, &review).await?)
    }
}
