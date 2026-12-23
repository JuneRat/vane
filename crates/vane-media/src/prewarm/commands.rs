//! Manual admission policy. The store qualifies and commits the request atomically.
use super::{PrewarmPolicy, Progress};
use async_trait::async_trait;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::ids::TaskId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrewarmSnapshot {
    task: TaskId,
    generation: Uuid,
    policy: PrewarmPolicy,
    progress: Progress,
    manual_requested: bool,
    auto_next_at: Option<OffsetDateTime>,
}
impl PrewarmSnapshot {
    pub fn new(
        task: TaskId,
        generation: Uuid,
        policy: PrewarmPolicy,
        progress: Progress,
        manual_requested: bool,
        auto_next_at: Option<OffsetDateTime>,
    ) -> Result<Self, CommandError> {
        if task.as_uuid().is_nil() || generation.is_nil() {
            return Err(CommandError::InvalidState);
        }
        Ok(Self {
            task,
            generation,
            policy,
            progress,
            manual_requested,
            auto_next_at,
        })
    }
    pub fn generation(&self) -> Uuid {
        self.generation
    }
    pub fn task(&self) -> TaskId {
        self.task
    }
    pub fn policy(&self) -> &PrewarmPolicy {
        &self.policy
    }
    pub fn progress(&self) -> &Progress {
        &self.progress
    }
    pub fn manual_requested(&self) -> bool {
        self.manual_requested
    }
    pub fn auto_next_at(&self) -> Option<OffsetDateTime> {
        self.auto_next_at
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("sync task not found")]
    MissingTask,
    #[error("enable the task before prewarming")]
    DisabledTask,
    #[error("account is not active")]
    InactiveAccount,
    #[error("bind an enabled media server before prewarming")]
    NoBinding,
    #[error("prewarm is already queued or running")]
    Busy,
    #[error("prewarm changed during admission; retry the request")]
    Changed,
    #[error("invalid stored prewarm state")]
    InvalidState,
    #[error("prewarm command storage unavailable")]
    Storage,
}

/// Checked intent, including the exact state from which its deadline was calculated.
#[derive(Clone)]
pub struct ManualRequest {
    task: TaskId,
    expected: Option<PrewarmSnapshot>,
    not_before: OffsetDateTime,
    cursor: Progress,
}
impl ManualRequest {
    pub fn new(
        task: TaskId,
        expected: Option<PrewarmSnapshot>,
        now: OffsetDateTime,
    ) -> Result<Self, CommandError> {
        if task.as_uuid().is_nil() || expected.as_ref().is_some_and(|s| s.task != task) {
            return Err(CommandError::InvalidState);
        }
        let (not_before, cursor) = match &expected {
            Some(s) => {
                if s.manual_requested || s.progress.manual_busy() {
                    return Err(CommandError::Busy);
                }
                let deadline = s
                    .progress
                    .manual_not_before(&s.policy, now)
                    .map_err(|_| CommandError::InvalidState)?;
                (
                    s.auto_next_at.map_or(deadline, |paced| paced.max(deadline)),
                    s.progress.manual_cursor(),
                )
            }
            None => (now, Progress::default()),
        };
        Ok(Self {
            task,
            expected,
            not_before,
            cursor,
        })
    }
    pub fn task(&self) -> TaskId {
        self.task
    }
    pub fn expected(&self) -> Option<&PrewarmSnapshot> {
        self.expected.as_ref()
    }
    pub fn not_before(&self) -> OffsetDateTime {
        self.not_before
    }
    pub fn cursor(&self) -> &Progress {
        &self.cursor
    }
}

#[async_trait]
pub trait PrewarmCommandStore: Send + Sync {
    async fn snapshot(&self, task: TaskId) -> Result<Option<PrewarmSnapshot>, CommandError>;
    /// Hold current task/account/enabled binding and prewarm state stable until
    /// commit. Reject changed snapshots, including an absent row created meanwhile.
    /// No external I/O may be performed inside this operation.
    async fn enqueue_manual(&self, request: &ManualRequest) -> Result<(), CommandError>;
}

pub struct PrewarmCommands<'a> {
    store: &'a dyn PrewarmCommandStore,
}
impl<'a> PrewarmCommands<'a> {
    pub fn new(store: &'a dyn PrewarmCommandStore) -> Self {
        Self { store }
    }
    pub async fn run_now(&self, task: TaskId, now: OffsetDateTime) -> Result<(), CommandError> {
        self.enqueue(task, now, false).await
    }
    pub async fn backfill(&self, task: TaskId, now: OffsetDateTime) -> Result<(), CommandError> {
        self.enqueue(task, now, true).await
    }
    async fn enqueue(
        &self,
        task: TaskId,
        now: OffsetDateTime,
        all: bool,
    ) -> Result<(), CommandError> {
        let expected = self.store.snapshot(task).await?;
        let mut request = ManualRequest::new(task, expected, now)?;
        if all {
            request.cursor = Progress::backfill();
        }
        self.store.enqueue_manual(&request).await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    struct Store {
        snapshot: Option<PrewarmSnapshot>,
        requests: Mutex<Vec<ManualRequest>>,
    }
    #[async_trait]
    impl PrewarmCommandStore for Store {
        async fn snapshot(&self, _: TaskId) -> Result<Option<PrewarmSnapshot>, CommandError> {
            Ok(self.snapshot.clone())
        }
        async fn enqueue_manual(&self, r: &ManualRequest) -> Result<(), CommandError> {
            self.requests.lock().unwrap().push(r.clone());
            Err(CommandError::NoBinding)
        }
    }
    #[tokio::test]
    async fn commands_preserve_disabled_policy_cursor_and_enforce_error_cooldown_and_pacing() {
        let now = OffsetDateTime::from_unix_timestamp(1796688000).unwrap();
        let task = TaskId::generate();
        let progress: Progress = serde_json::from_value(serde_json::json!({
            "status":"ERROR", "server_id":Uuid::now_v7(), "offset":7,
            "started_at": "2026-12-08T00:00:00Z", "finished_at":"2026-12-08T00:00:00Z"
        }))
        .unwrap();
        let paced = now + time::Duration::seconds(600);
        let snapshot = PrewarmSnapshot::new(
            task,
            Uuid::now_v7(),
            PrewarmPolicy::default(),
            progress,
            false,
            Some(paced),
        )
        .unwrap();
        let store = Store {
            snapshot: Some(snapshot.clone()),
            requests: Mutex::new(Vec::new()),
        };
        assert_eq!(
            PrewarmCommands::new(&store).run_now(task, now).await,
            Err(CommandError::NoBinding)
        );
        let requests = store.requests.lock().unwrap();
        let r = &requests[0];
        assert_eq!(r.not_before(), paced);
        assert_eq!(r.cursor().offset(), 7);
        assert_eq!(r.cursor().server_id(), snapshot.progress.server_id());
        assert_eq!(r.cursor().status(), super::super::Status::Idle);
        assert_eq!(r.cursor().failed(), 0);
        assert!(!r.expected().unwrap().policy.enabled());
        assert_eq!(
            ManualRequest::new(
                task,
                Some(PrewarmSnapshot {
                    auto_next_at: None,
                    ..snapshot
                }),
                now
            )
            .unwrap()
            .not_before(),
            now + time::Duration::seconds(300)
        );
    }
    #[tokio::test]
    async fn busy_or_foreign_snapshots_cannot_reach_the_store() {
        let task = TaskId::generate();
        let snapshot = PrewarmSnapshot::new(
            task,
            Uuid::now_v7(),
            PrewarmPolicy::default(),
            Progress::default(),
            true,
            None,
        )
        .unwrap();
        let store = Store {
            snapshot: Some(snapshot),
            requests: Mutex::new(Vec::new()),
        };
        let service = PrewarmCommands::new(&store);
        assert_eq!(
            service.run_now(task, OffsetDateTime::now_utc()).await,
            Err(CommandError::Busy)
        );
        assert_eq!(
            service
                .run_now(TaskId::generate(), OffsetDateTime::now_utc())
                .await,
            Err(CommandError::InvalidState)
        );
        assert!(store.requests.lock().unwrap().is_empty());
    }
}
