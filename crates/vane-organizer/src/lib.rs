//! Inbox rules, immutable previews and durable execution use cases. No HTTP or database access.
mod completion;
mod config;
mod disposition;
mod engine;
pub mod enums;
mod execution;
mod execution_admission;
pub use execution_admission::{
    AdmissionExecution, ExecutionAdmissionError, ExecutionAdmissionObserver,
    ExecutionAdmissionService, ExecutionAdmissionStore, ExecutionClaimScope, PreparedExecution,
};
mod execution_service;
pub use execution_service::{
    ExecutionObservationError, ExecutionObserver, ExecutionRun, ExecutionService,
    ExecutionServiceError, ExecutionStore, ExecutionWriteOutcome, ExecutionWriter,
};
mod model;
mod naming;
pub use naming::{
    NamingBatchResult, NamingCandidate, NamingEvidence, NamingField, NamingGroup, NamingIssue,
    NamingOrigin, NamingProfile, NamingProvider,
};
mod observation;
mod pipeline;
pub use observation::{
    CompleteScan, DirectoryReader, OBSERVATION_PAGE_SIZE, ObservationError, ObservationWorldError,
    observed_execution_fact,
};
mod review;
pub use review::{
    DirectoryIdentitySource, ExecutionReview, ObservedWorld, ReviewError, ReviewMode,
    ReviewOptions, ReviewPosition, ReviewSnapshot, ReviewSubject, ReviewedDirectory,
    ReviewedDirectoryFile, ReviewedLocation,
};
mod review_service;
pub use review_service::{
    ReviewExecution, ReviewObserver, ReviewObserverError, ReviewService, ReviewServiceError,
    ReviewStore, ReviewStoreError,
};

pub use completion::{
    ArchivedDirectory, CompletionSnapshot, ExecutionCompletion, SyncHandoff, SyncHandoffSnapshot,
    SyncTaskBinding,
};
pub use config::{
    CleanupMode, FolderLayout, NamingInput, OrganizerRuleConfig, RenameOperation, RenamePipeline,
    RenameStep,
};
pub use disposition::{DispositionSnapshot, ExecutionDisposition};
pub use engine::OrganizerEngine;
pub use execution::{
    AutomaticDecision, ExecutionBlockReason, ExecutionCommand, ExecutionFact, ExecutionJournal,
    ExecutionSnapshot, ExecutionStep, ExecutionWorld,
};
pub use model::{
    InputEntry, InputItem, ItemStatus, OrganizerPlan, OrganizerPreview, OrganizerRule,
    OrganizerRuleParams, PlanBinding, PlanItem, PlanSnapshot, PlannedFile,
};
pub use pipeline::{NamingTrace, PipelineTarget, RenameStepTrace, StepStatus};

/// Bounded work and invariant failures. Messages never echo untrusted input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OrganizerError {
    #[error("organizer rule is invalid: {0}")]
    InvalidRule(&'static str),
    #[error("organizer {pipeline} pipeline step {index} is invalid: {reason}")]
    InvalidStep {
        pipeline: &'static str,
        index: usize,
        reason: &'static str,
    },
    #[error("organizer snapshot is invalid: {0}")]
    InvalidSnapshot(&'static str),
    #[error("organizer preview exceeds its work limit")]
    WorkLimit,
    #[error("organizer preview hash does not match its snapshot")]
    HashMismatch,
    #[error("organizer snapshot cannot be encoded")]
    Encoding,
    #[error("organizer execution is invalid: {0}")]
    InvalidExecution(&'static str),
    #[error("organizer execution is unsupported: {0}")]
    UnsupportedExecution(ExecutionBlockReason),
    #[error("organizer execution facts changed or are incomplete")]
    ExecutionFactsChanged,
}

pub const MAX_ENTRIES: usize = 10_000;
pub const MAX_DEPTH: usize = 8;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod naming_tests;
