//! Checked work snapshots and durable execution ports, with no infrastructure handles.
use super::{ManagedVideoStore, PrewarmPolicy, PrewarmSnapshot, Progress};
use crate::{metadata::Source, refresh::BoundLibrary};
use async_trait::async_trait;
use std::time::Duration;
use time::OffsetDateTime;
use vane_core::{
    ids::{AccountId, MediaFileId, MediaServerId, PlayKey, TaskId},
    strm::PlayRef,
};
use vane_library::entity::{MediaFile, SyncTask};

#[derive(Debug, Clone)]
pub struct RunSnapshot {
    configuration: PrewarmSnapshot,
    automatic: bool,
    next_run_at: Option<OffsetDateTime>,
}
impl RunSnapshot {
    pub fn new(
        configuration: PrewarmSnapshot,
        automatic: bool,
        next_run_at: Option<OffsetDateTime>,
    ) -> Self {
        Self {
            configuration,
            automatic,
            next_run_at,
        }
    }
    pub fn task(&self) -> TaskId {
        self.configuration.task()
    }
    pub fn generation(&self) -> uuid::Uuid {
        self.configuration.generation()
    }
    pub fn policy(&self) -> &PrewarmPolicy {
        self.configuration.policy()
    }
    pub fn progress(&self) -> &Progress {
        self.configuration.progress()
    }
    pub fn next_run_at(&self) -> Option<OffsetDateTime> {
        self.next_run_at
    }
    pub fn enabled_for(&self, mode: WorkMode) -> bool {
        match mode {
            WorkMode::Scheduled => self.policy().enabled() || self.configuration.manual_requested(),
            WorkMode::Automatic => self.automatic,
        }
    }
    pub fn due(&self, mode: WorkMode, now: OffsetDateTime) -> bool {
        self.enabled_for(mode)
            && !self
                .configuration
                .auto_next_at()
                .is_some_and(|next| next > now)
            && (mode == WorkMode::Automatic || self.next_run_at.is_some_and(|next| next <= now))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkMode {
    Scheduled,
    Automatic,
}

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("prewarm work storage unavailable or invalid")]
pub struct WorkStoreError;

#[derive(Debug, Clone)]
pub struct Target {
    task: TaskId,
    file: MediaFileId,
    server: MediaServerId,
    offset: u32,
    attempts: u32,
    source_version: Option<i64>,
}
impl Target {
    pub fn new(
        task: TaskId,
        file: MediaFileId,
        server: MediaServerId,
        offset: u32,
        attempts: u32,
    ) -> Result<Self, WorkStoreError> {
        if task.as_uuid().is_nil()
            || file.as_uuid().is_nil()
            || server.as_uuid().is_nil()
            || offset > i32::MAX as u32
            || attempts > i32::MAX as u32
        {
            return Err(WorkStoreError);
        }
        Ok(Self {
            task,
            file,
            server,
            offset,
            attempts,
            source_version: None,
        })
    }
    pub fn task(&self) -> TaskId {
        self.task
    }
    pub fn with_source_version(mut self, version: Option<i64>) -> Result<Self, WorkStoreError> {
        if version.is_some_and(|v| v <= 0) {
            return Err(WorkStoreError);
        }
        self.source_version = version;
        Ok(self)
    }
    pub fn source_version(&self) -> Option<i64> {
        self.source_version
    }
    pub fn file(&self) -> MediaFileId {
        self.file
    }
    pub fn server(&self) -> MediaServerId {
        self.server
    }
    pub fn offset(&self) -> u32 {
        self.offset
    }
    pub fn attempts(&self) -> u32 {
        self.attempts
    }
    pub fn failed(&self) -> TargetDisposition {
        self.failed_at(self.offset)
    }
    pub(super) fn discovery_miss(&self) -> TargetDisposition {
        if self.source_version.is_some() && self.attempts == 0 {
            TargetDisposition::AwaitSource
        } else {
            self.failed_at(0)
        }
    }
    fn failed_at(&self, offset: u32) -> TargetDisposition {
        if self.attempts >= 5 {
            TargetDisposition::Failed
        } else {
            TargetDisposition::Defer {
                offset,
                failed: true,
            }
        }
    }
}
pub enum TargetDisposition {
    Finish,
    Warmed,
    /// A replacement may still be indexing during the early discovery pass.
    AwaitSource,
    Failed,
    Defer {
        offset: u32,
        failed: bool,
    },
}

#[async_trait]
pub trait PrewarmWorkStore: ManagedVideoStore {
    async fn candidates(
        &self,
        limit: usize,
        excluded: &[TaskId],
    ) -> Result<Vec<TaskId>, WorkStoreError>;
    async fn mode(&self, run: &RunSnapshot) -> Result<Option<WorkMode>, WorkStoreError>;
    async fn load(&self, task: TaskId) -> Result<Option<RunSnapshot>, WorkStoreError>;
    async fn task(&self, task: TaskId) -> Result<Option<SyncTask>, WorkStoreError>;
    async fn binding(
        &self,
        task: TaskId,
        server: MediaServerId,
    ) -> Result<Option<BoundLibrary>, WorkStoreError>;
    /// Due targets sharing the first target's server and discovery cursor.
    async fn page_targets(
        &self,
        first: &Target,
    ) -> Result<Vec<(Target, MediaFile)>, WorkStoreError>;
    async fn skip_complete(
        &self,
        run: &RunSnapshot,
        first: &Target,
        videos: &[super::ManagedVideo],
    ) -> Result<(), WorkStoreError>;
    async fn advance_page(
        &self,
        run: &RunSnapshot,
        first: &Target,
        files: &[MediaFileId],
        offset: u32,
    ) -> Result<(), WorkStoreError>;
    async fn next_target(&self, task: TaskId) -> Result<Option<Target>, WorkStoreError>;
    async fn save(
        &self,
        run: &RunSnapshot,
        next: OffsetDateTime,
        progress: &Progress,
    ) -> Result<bool, WorkStoreError>;
    async fn pace(
        &self,
        run: &RunSnapshot,
        next: OffsetDateTime,
        mode: WorkMode,
    ) -> Result<bool, WorkStoreError>;
    async fn settle(
        &self,
        run: &RunSnapshot,
        target: &Target,
        disposition: TargetDisposition,
    ) -> Result<bool, WorkStoreError>;
    /// Fence the refresh wait by generation; defer only current, due waiting intents.
    async fn defer_refresh(&self, run: &RunSnapshot) -> Result<bool, WorkStoreError>;
}

#[derive(Debug, Clone, Copy)]
pub enum ResourceState {
    Ready,
    Inactive,
    Wait(Duration),
}
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("prewarm resource context unavailable")]
pub struct EnvironmentError;
#[async_trait]
pub trait PrewarmEnvironment: Send + Sync {
    /// Refresh current account facts into the shared governor; do not consume
    /// playback quota or claim a half-open probe merely to check eligibility.
    async fn resources(
        &self,
        account: AccountId,
        play_key: Option<&PlayKey>,
    ) -> Result<ResourceState, EnvironmentError>;
    fn playing(&self, server: MediaServerId, item: &str, source: &PlayRef) -> bool;
    fn play_ref(&self, source: &Source) -> Option<PlayRef>;
    fn schedule_refresh(&self, task: TaskId);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    #[test]
    fn early_lookup_only_applies_to_first_replacement_discovery() {
        let target = |attempts, version| {
            Target::new(
                TaskId::generate(),
                MediaFileId::generate(),
                MediaServerId::generate(),
                100,
                attempts,
            )
            .unwrap()
            .with_source_version(version)
            .unwrap()
        };
        let changed = target(0, Some(2));
        assert!(matches!(
            changed.discovery_miss(),
            TargetDisposition::AwaitSource
        ));
        assert!(matches!(
            changed.failed(),
            TargetDisposition::Defer {
                offset: 100,
                failed: true
            }
        ));
        for other in [target(0, None), target(1, Some(2))] {
            assert!(matches!(
                other.discovery_miss(),
                TargetDisposition::Defer {
                    offset: 0,
                    failed: true
                }
            ));
        }
        assert!(matches!(
            target(5, Some(2)).discovery_miss(),
            TargetDisposition::Failed
        ));
    }

    #[test]
    fn restored_target_ids_and_integer_bounds_cannot_wrap_or_bypass_construction() {
        let task = TaskId::generate();
        let file = MediaFileId::generate();
        let server = MediaServerId::generate();
        assert!(Target::new(TaskId::from_uuid(uuid::Uuid::nil()), file, server, 0, 0).is_err());
        assert!(
            Target::new(
                task,
                MediaFileId::from_uuid(uuid::Uuid::nil()),
                server,
                0,
                0
            )
            .is_err()
        );
        assert!(
            Target::new(
                task,
                file,
                MediaServerId::from_uuid(uuid::Uuid::nil()),
                0,
                0
            )
            .is_err()
        );
        assert!(Target::new(task, file, server, u32::MAX, 0).is_err());
        assert!(Target::new(task, file, server, 0, u32::MAX).is_err());
        let target = Target::new(task, file, server, 100, 6).unwrap();
        assert_eq!(target.offset(), 100);
        assert!(matches!(target.failed(), TargetDisposition::Failed));
    }
}
