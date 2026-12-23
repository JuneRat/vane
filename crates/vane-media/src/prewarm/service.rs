//! Resumable prewarm use cases. The caller owns the task execution session.
use super::{
    Attempt, EnvironmentError, Failure, ManagedVideo, Ownership, PrewarmEnvironment,
    PrewarmWorkStore, Progress, ProgressError, ResourceState, RunSnapshot, TargetDisposition,
    VideoStoreError, WorkMode, WorkStoreError,
};
use crate::{
    control::{ControlError, MediaControl, VideoQuery},
    metadata::Item,
    refresh::{BoundLibrary, MediaRegistry, RegistryError},
};
use time::OffsetDateTime;
use vane_core::ids::{PlayKey, TaskId};
use vane_library::{entity::SyncTask, enums::FileStatus};

#[derive(Debug, thiserror::Error)]
pub enum PrewarmError {
    #[error("prewarm storage unavailable or invalid")]
    Storage,
    #[error("prewarm media server request failed")]
    Transport,
    #[error("prewarm media server returned HTTP {0}")]
    Http(u16),
    #[error("invalid prewarm media server response")]
    Protocol,
    #[error("media tracks remain incomplete after probing")]
    Incomplete,
    #[error("invalid prewarm cron_expr")]
    Schedule,
}
impl PrewarmError {
    fn failure(&self) -> Failure {
        match self {
            Self::Storage => Failure::Database,
            Self::Transport => Failure::Transport,
            Self::Http(status) => Failure::Http(*status),
            Self::Protocol => Failure::Protocol,
            Self::Incomplete => Failure::Incomplete,
            Self::Schedule => Failure::Schedule,
        }
    }
}
impl From<ControlError> for PrewarmError {
    fn from(error: ControlError) -> Self {
        match error {
            ControlError::Transport => Self::Transport,
            ControlError::Http(status) => Self::Http(status),
            ControlError::Protocol | ControlError::InvalidRequest => Self::Protocol,
        }
    }
}
impl From<ProgressError> for PrewarmError {
    fn from(error: ProgressError) -> Self {
        match error {
            ProgressError::InvalidTransition => Self::Protocol,
            ProgressError::Schedule(_) => Self::Schedule,
        }
    }
}
impl From<WorkStoreError> for PrewarmError {
    fn from(_: WorkStoreError) -> Self {
        Self::Storage
    }
}
impl From<VideoStoreError> for PrewarmError {
    fn from(_: VideoStoreError) -> Self {
        Self::Storage
    }
}
impl From<RegistryError> for PrewarmError {
    fn from(_: RegistryError) -> Self {
        Self::Storage
    }
}
impl From<EnvironmentError> for PrewarmError {
    fn from(_: EnvironmentError) -> Self {
        Self::Storage
    }
}

#[derive(Clone, Copy)]
enum Outcome {
    End,
    Skipped,
    Warmed { more: bool },
    Wait,
}

// Only inventory UUIDs and fixed labels. Never log paths, media IDs or upstream bodies.
#[derive(Default)]
struct Inspection {
    file: Option<vane_core::ids::MediaFileId>,
}
impl Inspection {
    fn report(
        &self,
        task: TaskId,
        binding: &BoundLibrary,
        result: Result<Outcome, &PrewarmError>,
        retry: bool,
    ) {
        let server = binding.server().id();
        let file = self.file.map(|id| id.to_string());
        match result {
            Ok(Outcome::Warmed { .. }) => tracing::info!(%task,%server,file,"prewarm confirmed"),
            Ok(Outcome::Skipped) if file.is_some() => {
                tracing::info!(%task,%server,file,"prewarm skipped")
            }
            Ok(Outcome::Wait) => tracing::info!(%task,%server,file,"prewarm waiting"),
            Ok(Outcome::End | Outcome::Skipped) => (),
            Err(error) => {
                let cause = match error {
                    PrewarmError::Incomplete => "incomplete",
                    PrewarmError::Http(_) => "http",
                    PrewarmError::Protocol => "protocol",
                    PrewarmError::Storage => "storage",
                    PrewarmError::Transport => "transport",
                    PrewarmError::Schedule => "schedule",
                };
                let status = if let PrewarmError::Http(code) = error {
                    Some(*code)
                } else {
                    None
                };
                if retry {
                    tracing::warn!(%task,%server,file,cause,status,"prewarm retry");
                } else {
                    tracing::warn!(%task,%server,file,cause,status,"prewarm failed");
                }
            }
        }
    }
}

pub struct PrewarmService<'a> {
    store: &'a dyn PrewarmWorkStore,
    registry: &'a dyn MediaRegistry,
    environment: &'a dyn PrewarmEnvironment,
    control: &'a dyn MediaControl,
}
impl<'a> PrewarmService<'a> {
    pub fn new(
        store: &'a dyn PrewarmWorkStore,
        registry: &'a dyn MediaRegistry,
        environment: &'a dyn PrewarmEnvironment,
        control: &'a dyn MediaControl,
    ) -> Self {
        Self {
            store,
            registry,
            environment,
            control,
        }
    }

    /// Choose the earliest eligible durable intent after taking the task session.
    pub async fn step(&self, task: TaskId) -> Result<(), PrewarmError> {
        let Some(run) = self.store.load(task).await? else {
            return Ok(());
        };
        if run.task() != task {
            return Err(PrewarmError::Protocol);
        }
        match self.store.mode(&run).await? {
            Some(WorkMode::Scheduled) => self.scheduled(task).await,
            Some(WorkMode::Automatic) => {
                if let Some(task) = self.store.task(task).await?
                    && task.enabled()
                    && matches!(
                        self.environment.resources(task.account_id(), None).await?,
                        ResourceState::Ready
                    )
                    && self.store.defer_refresh(&run).await?
                {
                    self.environment.schedule_refresh(task.id());
                }
                self.automatic(task).await
            }
            None => Ok(()),
        }
    }

    pub async fn scheduled(&self, task_id: TaskId) -> Result<(), PrewarmError> {
        let now = OffsetDateTime::now_utc();
        let Some(run) = self.store.load(task_id).await? else {
            return Ok(());
        };
        if run.task() != task_id {
            return Err(PrewarmError::Protocol);
        }
        if !run.due(WorkMode::Scheduled, now) {
            return Ok(());
        }
        let Some(task) = self.store.task(task_id).await? else {
            return Ok(());
        };
        if !task.enabled() {
            return Ok(());
        }
        let policy = run.policy();
        let mut progress = run.progress().clone();
        progress.begin(policy, now)?;
        match self.environment.resources(task.account_id(), None).await? {
            ResourceState::Inactive => return Ok(()),
            ResourceState::Wait(delay) => {
                progress.wait_for_resources()?;
                let next = now
                    .checked_add(time::Duration::seconds(delay.as_secs().clamp(5, 300) as i64))
                    .ok_or(PrewarmError::Protocol)?;
                self.store.save(&run, next, &progress).await?;
                return Ok(());
            }
            ResourceState::Ready => {}
        }
        let preferred = match progress.server_id() {
            Some(id) => {
                self.store
                    .binding(task_id, vane_core::ids::MediaServerId::from_uuid(id))
                    .await?
            }
            None => None,
        };
        let binding = match preferred.filter(|b| b.server().enabled()) {
            Some(binding) => Some(binding),
            None => self.first_binding(task_id, None).await?,
        };
        let Some(binding) = binding else {
            let next = progress.advance(policy, Attempt::NoBindings, OffsetDateTime::now_utc())?;
            self.store.save(&run, next, &progress).await?;
            return Ok(());
        };
        progress.select_server(binding.server().id().as_uuid())?;
        let mut inspection = Inspection::default();
        let result = self
            .inspect_item(&task, &binding, &run, &mut progress, &mut inspection)
            .await;
        let result = result.as_ref().copied();
        let attempt = match result {
            Ok(Outcome::End) => Attempt::End {
                next_server: self
                    .first_binding(task_id, Some(binding.server().id()))
                    .await?
                    .map(|b| b.server().id().as_uuid()),
            },
            Ok(Outcome::Skipped) => Attempt::Skipped,
            Ok(Outcome::Warmed { more }) => Attempt::Warmed { more },
            Ok(Outcome::Wait) => Attempt::Wait,
            Err(error) => Attempt::Failed(error.failure()),
        };
        let next = progress.advance(policy, attempt, OffsetDateTime::now_utc())?;
        if self.store.save(&run, next, &progress).await? {
            inspection.report(task_id, &binding, result, progress.retries() > 0);
        }
        Ok(())
    }

    pub async fn automatic(&self, task_id: TaskId) -> Result<(), PrewarmError> {
        let Some(run) = self.store.load(task_id).await? else {
            return Ok(());
        };
        if run.task() != task_id {
            return Err(PrewarmError::Protocol);
        }
        if !run.due(WorkMode::Automatic, OffsetDateTime::now_utc()) {
            return Ok(());
        }
        let Some(target) = self.store.next_target(task_id).await? else {
            return Ok(());
        };
        if target.task() != task_id {
            return Err(PrewarmError::Protocol);
        }
        let Some(task) = self.store.task(task_id).await? else {
            return Ok(());
        };
        if !task.enabled() {
            return Ok(());
        }
        let Some(file) = self.store.file(target.file()).await? else {
            return Ok(());
        };
        let Some(expected_video) = ManagedVideo::for_task(&task, &file) else {
            let disposition = if matches!(file.status(), FileStatus::Writing | FileStatus::Moving) {
                TargetDisposition::Defer {
                    offset: target.offset(),
                    failed: false,
                }
            } else {
                TargetDisposition::Finish
            };
            self.store.settle(&run, &target, disposition).await?;
            return Ok(());
        };
        let Some(binding) = self.store.binding(task_id, target.server()).await? else {
            self.store
                .settle(&run, &target, TargetDisposition::Finish)
                .await?;
            return Ok(());
        };
        if !binding.server().enabled() {
            return Ok(());
        }
        let mut inspection = Inspection {
            file: Some(target.file()),
        };
        match self.environment.resources(task.account_id(), None).await? {
            ResourceState::Inactive => return Ok(()),
            ResourceState::Wait(delay) => {
                let next = OffsetDateTime::now_utc()
                    .checked_add(time::Duration::seconds(delay.as_secs().clamp(5, 300) as i64))
                    .ok_or(PrewarmError::Protocol)?;
                if self.store.pace(&run, next, WorkMode::Automatic).await? {
                    inspection.report(task_id, &binding, Ok(Outcome::Wait), false);
                }
                return Ok(());
            }
            ResourceState::Ready => {}
        }
        if !self
            .current(&task, &binding, &run, WorkMode::Automatic, None)
            .await?
        {
            return Ok(());
        }
        let limit = run.policy().max_items().min(100) as u16;
        let query = VideoQuery::new(binding.library(), target.offset(), limit)?;
        let result = async {
            let permit = self.control.admit(binding.server().id()).await?;
            if !self
                .current(&task, &binding, &run, WorkMode::Automatic, None)
                .await?
            {
                return Ok(Some(Outcome::Wait));
            }
            let page = self
                .control
                .videos(&permit, binding.server(), &query)
                .await?;
            drop(permit);
            if page.items().len() > usize::from(limit) {
                return Err(PrewarmError::Protocol);
            }
            let count = page.items().len();
            let root = task.local_root().as_str().trim_end_matches('/');
            let matched = page.into_items().into_iter().find(|item| {
                item.path().is_some_and(|path| {
                    let host = binding
                        .server()
                        .map_item_path_to_host(path)
                        .unwrap_or_else(|| path.into());
                    host.strip_prefix(root)
                        .and_then(|rel| rel.strip_prefix('/'))
                        == file.local_rel_path()
                })
            });
            if let Some(item) = matched {
                let mut progress = Progress::default();
                progress.begin(run.policy(), OffsetDateTime::now_utc())?;
                return self
                    .inspect_loaded_item(
                        &task,
                        &binding,
                        &run,
                        &mut progress,
                        item,
                        WorkMode::Automatic,
                        Some(&expected_video),
                        &mut inspection,
                    )
                    .await
                    .map(Some);
            }
            let disposition = if count < usize::from(limit) {
                target.failed_at(0)
            } else {
                TargetDisposition::Defer {
                    offset: target
                        .offset()
                        .saturating_add(count as u32)
                        .min(i32::MAX as u32),
                    failed: false,
                }
            };
            let exhausted = matches!(disposition, TargetDisposition::Failed);
            if self.store.settle(&run, &target, disposition).await? && count < usize::from(limit) {
                if exhausted {
                    tracing::warn!(task=%task_id,server=%target.server(),file=%target.file(),"prewarm not found");
                } else {
                    tracing::info!(task=%task_id,server=%target.server(),file=%target.file(),"prewarm discovery pending");
                }
            }
            Ok(None)
        }
        .await;
        match result {
            Ok(Some(
                outcome @ (Outcome::Skipped | Outcome::End | Outcome::Warmed { more: false }),
            )) => {
                let disposition = if matches!(outcome, Outcome::Warmed { .. }) {
                    TargetDisposition::Warmed
                } else {
                    TargetDisposition::Finish
                };
                if self.store.settle(&run, &target, disposition).await? {
                    inspection.report(task_id, &binding, Ok(outcome), false);
                }
            }
            Ok(Some(outcome @ (Outcome::Warmed { more: true } | Outcome::Wait))) => {
                if self
                    .store
                    .settle(
                        &run,
                        &target,
                        TargetDisposition::Defer {
                            offset: target.offset(),
                            failed: false,
                        },
                    )
                    .await?
                {
                    inspection.report(task_id, &binding, Ok(outcome), false);
                }
            }
            Ok(None) => {}
            Err(error) => {
                let disposition = target.failed();
                let retry = !matches!(disposition, TargetDisposition::Failed);
                if self.store.settle(&run, &target, disposition).await? {
                    inspection.report(task_id, &binding, Err(&error), retry);
                }
                return Err(error);
            }
        }
        let next = Self::deadline(&run, false)?;
        self.store.pace(&run, next, WorkMode::Automatic).await?;
        Ok(())
    }

    async fn first_binding(
        &self,
        task: TaskId,
        mut after: Option<vane_core::ids::MediaServerId>,
    ) -> Result<Option<BoundLibrary>, PrewarmError> {
        loop {
            let page = self.registry.bindings(task, after).await?;
            if page
                .next()
                .is_some_and(|next| after.is_some_and(|old| next.as_uuid() <= old.as_uuid()))
                || page
                    .items()
                    .iter()
                    .any(|b| after.is_some_and(|old| b.server().id().as_uuid() <= old.as_uuid()))
            {
                return Err(PrewarmError::Protocol);
            }
            if let Some(binding) = page.items().first() {
                return Ok(Some(binding.clone()));
            }
            match page.next() {
                Some(next) => after = Some(next),
                None => return Ok(None),
            }
        }
    }

    async fn current(
        &self,
        task: &SyncTask,
        binding: &BoundLibrary,
        run: &RunSnapshot,
        mode: WorkMode,
        play_key: Option<&PlayKey>,
    ) -> Result<bool, PrewarmError> {
        if !self.store.load(task.id()).await?.is_some_and(|current| {
            current.generation() == run.generation() && current.enabled_for(mode)
        }) {
            return Ok(false);
        }
        if !self.store.task(task.id()).await?.is_some_and(|current| {
            current.enabled()
                && current.account_id() == task.account_id()
                && current.local_root() == task.local_root()
                && current.remote_root_id() == task.remote_root_id()
                && current.sync_options() == task.sync_options()
        }) {
            return Ok(false);
        }
        if !self.registry.current(task.id(), binding).await? {
            return Ok(false);
        }
        Ok(matches!(
            self.environment
                .resources(task.account_id(), play_key)
                .await?,
            ResourceState::Ready
        ))
    }

    async fn inspect_item(
        &self,
        task: &SyncTask,
        binding: &BoundLibrary,
        run: &RunSnapshot,
        progress: &mut Progress,
        inspection: &mut Inspection,
    ) -> Result<Outcome, PrewarmError> {
        let query = VideoQuery::new(binding.library(), progress.offset(), 1)?;
        let permit = self.control.admit(binding.server().id()).await?;
        if !self
            .current(task, binding, run, WorkMode::Scheduled, None)
            .await?
        {
            return Ok(Outcome::Wait);
        }
        let page = self
            .control
            .videos(&permit, binding.server(), &query)
            .await?;
        drop(permit);
        if page.items().len() > 1 {
            return Err(PrewarmError::Protocol);
        }
        let Some(item) = page.into_items().into_iter().next() else {
            return Ok(Outcome::End);
        };
        self.inspect_loaded_item(
            task,
            binding,
            run,
            progress,
            item,
            WorkMode::Scheduled,
            None,
            inspection,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn inspect_loaded_item(
        &self,
        task: &SyncTask,
        binding: &BoundLibrary,
        run: &RunSnapshot,
        progress: &mut Progress,
        item: Item,
        mode: WorkMode,
        expected: Option<&ManagedVideo>,
        inspection: &mut Inspection,
    ) -> Result<Outcome, PrewarmError> {
        if !crate::control::valid_library_id(item.id()) {
            return Err(PrewarmError::Protocol);
        }
        let Some(path) = item.path() else {
            return Ok(Outcome::Skipped);
        };
        let host = binding
            .server()
            .map_item_path_to_host(path)
            .unwrap_or_else(|| path.into());
        let root = task.local_root().as_str().trim_end_matches('/');
        let Some(rel) = host
            .strip_prefix(root)
            .and_then(|rel| rel.strip_prefix('/'))
        else {
            return Ok(Outcome::Skipped);
        };
        if vane_core::path::validate_relative_path(rel).is_err() {
            return Ok(Outcome::Skipped);
        }
        let references: Option<Vec<_>> = item
            .sources()
            .iter()
            .map(|source| self.environment.play_ref(source))
            .collect();
        let Some(references) = references else {
            return Ok(Outcome::Skipped);
        };
        let Some(ownership) = Ownership::load(self.store, task, rel, &references).await? else {
            return Ok(Outcome::Skipped);
        };
        let ownership = match expected {
            Some(expected) => {
                let Some(ownership) = ownership.require_item(expected) else {
                    return Ok(Outcome::Skipped);
                };
                ownership
            }
            None => ownership,
        };
        inspection.file = ownership.unique_item();
        let mut candidates = Vec::new();
        for (source, reference) in item.sources().iter().zip(&references) {
            if source.complete() {
                continue;
            }
            if let Some(id) = source
                .id()
                .filter(|id| crate::control::valid_library_id(id))
            {
                candidates.push((id, reference.clone()));
            }
        }
        let Some((source_id, reference)) = candidates.first() else {
            return Ok(Outcome::Skipped);
        };
        if !matches!(
            self.environment
                .resources(task.account_id(), Some(&reference.play_key))
                .await?,
            ResourceState::Ready
        ) {
            return Ok(Outcome::Wait);
        }
        let permit = self.control.admit(binding.server().id()).await?;
        if !self
            .current(task, binding, run, mode, Some(&reference.play_key))
            .await?
        {
            return Ok(Outcome::Wait);
        }
        if !ownership.current(self.store, task).await? {
            return Ok(Outcome::Skipped);
        }
        progress.probing()?;
        let deadline = Self::deadline(run, true)?;
        if !self.store.pace(run, deadline, mode).await? {
            return Ok(Outcome::Wait);
        }
        if mode == WorkMode::Scheduled && !self.store.save(run, deadline, progress).await? {
            return Ok(Outcome::Wait);
        }
        tracing::info!(task=%task.id(),server=%binding.server().id(),file=inspection.file.map(|id|id.to_string()),"prewarm probing");
        self.control
            .probe(&permit, binding.server(), item.id(), source_id)
            .await?;
        if !self
            .current(task, binding, run, mode, Some(&reference.play_key))
            .await?
            || !ownership.current(self.store, task).await?
        {
            return Ok(Outcome::Wait);
        }
        let checked = self
            .control
            .item(&permit, binding.server(), item.id())
            .await?;
        drop(permit);
        let confirmed = checked
            .items()
            .iter()
            .filter(|i| i.id() == item.id())
            .flat_map(|i| i.sources())
            .any(|source| {
                source.id() == Some(source_id)
                    && self.environment.play_ref(source).as_ref() == Some(reference)
                    && source.complete()
            });
        if !confirmed {
            return Err(PrewarmError::Incomplete);
        }
        if !ownership.current(self.store, task).await? {
            return Ok(Outcome::Skipped);
        }
        Ok(Outcome::Warmed {
            more: candidates.len() > 1,
        })
    }

    fn deadline(run: &RunSnapshot, probing: bool) -> Result<OffsetDateTime, PrewarmError> {
        let interval = run.policy().interval_secs();
        let delay = if probing { interval.max(60) } else { interval };
        OffsetDateTime::now_utc()
            .checked_add(time::Duration::seconds(i64::from(delay)))
            .ok_or(PrewarmError::Protocol)
    }
}
