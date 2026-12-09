//! Bounded, credential-free execution observations.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Stage {
    #[default]
    Listing,
    Reconciling,
    Materializing,
    Deleting,
    Finalizing,
    Paused,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ActivityKind {
    Listing,
    Quota,
    RefreshingCredentials,
    RetryBackoff,
    File,
    Download,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IssueCode {
    FileCategoryChanged,
    ListingFailed,
    DepthLimit,
    FileOperationFailed,
    DownloadFailed,
    CreateConflict,
    MoveConflict,
    UnsupportedRename,
    MissingPlayKey,
    RepairStale,
    RepairRemoteMissing,
    RepairRemoteChanged,
    RepairLocalOccupied,
    RepairNotMissing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Activity {
    pub kind: ActivityKind,
    pub path: Option<String>,
    pub file_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issue {
    pub code: IssueCode,
    pub path: Option<String>,
    pub file_id: Option<String>,
    pub at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RunProgress {
    pub stage: Stage,
    pub updated_at: Option<String>,
    /// Count within the current materialization phase, not a guessed scan total.
    pub processed_files: u64,
    pub total_files: Option<u64>,
    pub activities: Vec<Activity>,
    pub issues: Vec<Issue>,
    pub dropped_issues: u64,
}
