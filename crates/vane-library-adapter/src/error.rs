//! Synchronisation errors (typed; `anyhow` is reserved for the binary).

use vane_core::{CoreError, ids::TaskId};
use vane_db::DbError;
use vane_drivers::DriverError;

/// Everything the sync engine can fail with.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("local intent recovery: {0}")]
    IntentRecovery(#[from] vane_library::intent_recovery::Error),
    #[error("managed file changed during effect: {0}")]
    FileChanged(vane_core::ids::MediaFileId),
    #[error("library domain: {0}")]
    LibraryInvariant(#[from] vane_library::entity::LibraryInvariantError),
    #[error("account domain: {0}")]
    AccountInvariant(#[from] vane_cloud::account::AccountInvariantError),
    #[error("background sync admission: {0}")]
    Capacity(#[from] vane_jobs::capacity::AdmissionError),
    /// The registered path no longer proves ownership of the current object.
    #[error("local ownership cannot be verified: {0}")]
    LocalOwnershipConflict(String),
    /// Invalid, stale or ineligible operator file selection.
    #[error("file repair selection: {0}")]
    RepairSelection(String),
    /// Operator requested a safe stop.
    #[error("stopped by operator")]
    Cancelled,
    #[error("sync run {run} failed and could not be settled: {settlement}")]
    RunSettlement {
        run: vane_core::ids::SyncRunId,
        execution: Box<AdapterError>,
        settlement: DbError,
    },
    /// Persistence failure.
    #[error("database: {0}")]
    Db(#[from] DbError),
    /// Netdisk driver failure that was not absorbed by the pipeline.
    #[error("driver: {0}")]
    Driver(#[from] DriverError),
    /// Domain invariant violation.
    #[error("domain: {0}")]
    Core(#[from] CoreError),
    /// A local/remote path violates the governance rules.
    #[error("path: {0}")]
    Path(#[from] vane_core::path::PathError),
    /// A netdisk identifier failed validation.
    #[error("id: {0}")]
    Id(#[from] vane_core::ids::IdError),
    /// Filesystem failure.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// Credentials could not be obtained (missing account, decrypt failure, refresh refused).
    #[error("credentials unavailable: {0}")]
    Credentials(String),
    /// Task row does not exist.
    #[error("sync task {0} not found")]
    TaskNotFound(TaskId),
    /// The task is disabled and the caller did not force the run.
    #[error("sync task {0} is disabled")]
    TaskDisabled(TaskId),
    /// Permanent retirement cannot be overridden by force.
    #[error("sync task {0} is retired")]
    TaskRetired(TaskId),
    /// A durable request waits for the account's authoritative sync cooldown.
    #[error("sync account for task {0} is cooling down")]
    CoolingDown(TaskId),
    /// Another run (or approval) holds the task lock and `nowait` was set.
    #[error("sync task {0} is busy")]
    TaskBusy(TaskId),
    /// The account has no driver registered for its kind.
    #[error("no storage driver registered for {0}")]
    NoDriver(String),
    /// The local root cannot be opened as a directory.
    #[error("local root {0:?} cannot be opened: {1}")]
    LocalRootUnavailable(String, std::io::Error),
    /// The remote recheck was aborted before every entry could be verified.
    #[error("remote recheck aborted: {0}")]
    RecheckAborted(String),
    /// The task's driver lacks a capability the run needs (flat listing,
    /// ancestor chain).
    #[error("unsupported on this driver: {0}")]
    Unsupported(String),
    /// The `PATH_TRIGGER` target does not exist under the task root.
    #[error("remote path not found under the task root: {0}")]
    PathNotFound(String),
    /// A stored row contradicts the state table.
    #[error("inconsistent state: {0}")]
    Inconsistent(String),
    /// JSON (de)serialisation failure (checkpoint / stats).
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

/// Result alias for the engine.
pub type Result<T> = std::result::Result<T, AdapterError>;
