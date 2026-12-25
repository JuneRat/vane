//! Exact managed-video evidence retained while waiting for media admission.
use async_trait::async_trait;
use vane_core::{
    enums::DriverKind,
    ids::{AccountId, FileId, MediaFileId, PlayKey, TaskId},
    strm::PlayRef,
};
use vane_library::{
    entity::{MediaFile, SyncTask},
    enums::{FileCategory, FileStatus},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedVideo {
    id: MediaFileId,
    task: TaskId,
    account: AccountId,
    driver: DriverKind,
    remote_id: FileId,
    play_key: PlayKey,
    local_path: String,
    remote_path: String,
    size: u64,
    version: u64,
}
impl ManagedVideo {
    pub fn for_task(task: &SyncTask, file: &MediaFile) -> Option<Self> {
        if file.task_id() != task.id()
            || file.account_id() != task.account_id()
            || file.status() != FileStatus::Active
            || file.category() != FileCategory::Video
            || !task.sync_options().includes_file(
                file.remote_rel_path(),
                file.category(),
                file.size_bytes(),
            )
        {
            return None;
        }
        Some(Self {
            id: file.id(),
            task: file.task_id(),
            account: file.account_id(),
            driver: file.driver_kind(),
            remote_id: file.file_id().clone(),
            play_key: file.play_key()?.clone(),
            local_path: file.local_rel_path()?.into(),
            remote_path: file.remote_rel_path().into(),
            size: file.size_bytes(),
            version: file.row_version(),
        })
    }
    pub fn id(&self) -> MediaFileId {
        self.id
    }
    pub fn version(&self) -> u64 {
        self.version
    }
    pub fn local_path(&self) -> &str {
        &self.local_path
    }
    pub fn matches_ref(&self, reference: &PlayRef) -> bool {
        self.driver == reference.driver
            && self.play_key == reference.play_key
            && vane_core::strm::ext_from_remote_name(&self.remote_path).as_ref()
                == Some(&reference.ext)
    }
}

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("managed video registry unavailable")]
pub struct VideoStoreError;

#[async_trait]
pub trait ManagedVideoStore: Send + Sync {
    async fn at_path(
        &self,
        task: &SyncTask,
        path: &str,
    ) -> Result<Vec<ManagedVideo>, VideoStoreError>;
    async fn by_ref(
        &self,
        task: &SyncTask,
        reference: &PlayRef,
    ) -> Result<Vec<ManagedVideo>, VideoStoreError>;
    /// Revalidate active Video eligibility and the exact identity/version/path.
    async fn current(&self, task: &SyncTask, video: &ManagedVideo)
    -> Result<bool, VideoStoreError>;
}

pub struct Ownership {
    item: Vec<ManagedVideo>,
    sources: Vec<Vec<ManagedVideo>>,
}
impl Ownership {
    pub(super) fn unique_item(&self) -> Option<MediaFileId> {
        match self.item.as_slice() {
            [video] => Some(video.id()),
            _ => None,
        }
    }
    /// Automatic work must still refer to the exact queued file, including its
    /// version before discovery, rather than any replacement at the same path.
    pub fn require_item(mut self, expected: &ManagedVideo) -> Option<Self> {
        if !self.item.contains(expected) {
            return None;
        }
        self.item = vec![expected.clone()];
        Some(self)
    }

    pub async fn load<S: ManagedVideoStore + ?Sized>(
        store: &S,
        task: &SyncTask,
        path: &str,
        references: &[PlayRef],
    ) -> Result<Option<Self>, VideoStoreError> {
        let item: Vec<_> = store
            .at_path(task, path)
            .await?
            .into_iter()
            .filter(|video| {
                video.task == task.id()
                    && video.account == task.account_id()
                    && video.local_path() == path
            })
            .collect();
        if item.is_empty() {
            return Ok(None);
        }
        let mut sources = Vec::new();
        for reference in references {
            let videos: Vec<_> = store
                .by_ref(task, reference)
                .await?
                .into_iter()
                .filter(|video| {
                    video.task == task.id()
                        && video.account == task.account_id()
                        && video.matches_ref(reference)
                })
                .collect();
            if videos.is_empty() {
                return Ok(None);
            }
            sources.push(videos);
        }
        Ok(Some(Self { item, sources }))
    }
    pub async fn current<S: ManagedVideoStore + ?Sized>(
        &self,
        store: &S,
        task: &SyncTask,
    ) -> Result<bool, VideoStoreError> {
        for group in std::iter::once(&self.item).chain(self.sources.iter()) {
            let mut matched = false;
            for video in group {
                if store.current(task, video).await? {
                    matched = true;
                    break;
                }
            }
            if !matched {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
