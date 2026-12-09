//! Test selections exercise the same fixed library admission as production.
#![allow(dead_code)]
use std::sync::Arc;
use uuid::Uuid;
use vane_core::ids::{FileId, SyncRunId, TaskId};
use vane_library::{Actions, Origin, Request, Scope, State, Target};
use vane_sync::{PathRequestAdmission, Result, SyncEngine, SyncError};

#[async_trait::async_trait]
pub trait FixedRequests {
    async fn reserve_fixed_path(
        &self,
        task: TaskId,
        id: SyncRunId,
        path: &str,
        directory: &FileId,
    ) -> Result<PathRequestAdmission>;
    async fn reserve_event_selection(
        &self,
        task: TaskId,
        batch: vane_sync::events::EventBatch,
    ) -> Result<Box<vane_sync::pipeline::ReservedRun>>;
    async fn reserve_single_event(
        &self,
        task: TaskId,
        event: vane_sync::events::EventRequest,
    ) -> Result<Box<vane_sync::pipeline::ReservedRun>> {
        self.reserve_event_selection(task, vane_sync::events::EventBatch::single(event))
            .await
    }
}
#[async_trait::async_trait]
impl FixedRequests for Arc<SyncEngine> {
    async fn reserve_fixed_path(
        &self,
        task: TaskId,
        id: SyncRunId,
        path: &str,
        directory: &FileId,
    ) -> Result<PathRequestAdmission> {
        let (binding, _) =
            vane_db::repos::library_requests::binding(&self.pool, task.as_uuid(), "a".repeat(64))
                .await
                .map_err(|_| SyncError::Inconsistent("test binding".into()))?;
        let request = Request::restore_scoped(
            id.as_uuid(),
            Origin::Webhook(Uuid::now_v7()),
            id.to_string(),
            Target {
                binding,
                relative_path: path.into(),
                directory_id: directory.to_string(),
            },
            State::Waiting,
            None,
            false,
            Scope::Subtree,
            Actions::Upsert,
        )
        .map_err(|_| SyncError::Inconsistent("test request".into()))?;
        self.try_reserve_library_request(&request).await
    }
    async fn reserve_event_selection(
        &self,
        task: TaskId,
        batch: vane_sync::events::EventBatch,
    ) -> Result<Box<vane_sync::pipeline::ReservedRun>> {
        let (binding, _) =
            vane_db::repos::library_requests::binding(&self.pool, task.as_uuid(), "a".repeat(64))
                .await
                .map_err(|_| SyncError::Inconsistent("test binding".into()))?;
        let members = batch
            .requests
            .into_iter()
            .enumerate()
            .map(|(i, event)| {
                vane_library::events::Member::new(
                    Uuid::now_v7(),
                    1,
                    (100_000 + i).to_string(),
                    event.directory_id,
                    event.recursive,
                    false,
                    false,
                )
            })
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| SyncError::RepairSelection(e.to_string()))?;
        let batch = vane_library::events::Batch::new(1, members)
            .map_err(|e| SyncError::RepairSelection(e.to_string()))?;
        let request = Request::restore_with_events(
            Uuid::now_v7(),
            Origin::EventBatch,
            batch.key(),
            Target {
                directory_id: binding.root_id.clone(),
                relative_path: String::new(),
                binding,
            },
            State::Waiting,
            None,
            false,
            Scope::Selection,
            Actions::Upsert,
            None,
            None,
            Some(batch),
        )
        .map_err(|_| SyncError::Inconsistent("test event request".into()))?;
        match self.try_reserve_library_request(&request).await? {
            PathRequestAdmission::Reserved(run) => Ok(run),
            PathRequestAdmission::Settled(_) => Err(SyncError::Inconsistent(
                "new test selection already settled".into(),
            )),
        }
    }
}

/// Explicit legacy-checkpoint fixture only. There is no production producer for
/// a new path-only run; fixed admission above covers current business behavior.
#[async_trait::async_trait]
pub trait LegacyPathFixture {
    async fn run_legacy_path_fixture(
        &self,
        task: TaskId,
        path: &str,
        options: vane_sync::RunOptions,
    ) -> Result<vane_sync::RunOutcome>;
}
#[async_trait::async_trait]
impl LegacyPathFixture for SyncEngine {
    async fn run_legacy_path_fixture(
        &self,
        task: TaskId,
        path: &str,
        options: vane_sync::RunOptions,
    ) -> Result<vane_sync::RunOutcome> {
        self.run_test_fixture(
            task,
            vane_sync::RunOptions {
                mode: vane_core::enums::SyncRunMode::PathTrigger,
                ..options
            },
            Some(path),
        )
        .await
    }
}
