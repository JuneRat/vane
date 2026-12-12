#![allow(dead_code)]
//! Test selections exercise the same fixed library admission as production.
use std::sync::Arc;
use uuid::Uuid;
use vane_core::ids::{FileId, SyncRunId, TaskId};
use vane_library::{Actions, Origin, Request, Scope, State, Target};
use vane_library_adapter::{AdapterError, LibraryRuntime, PathRequestAdmission, Result};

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
        batch: vane_library::events::EventBatch,
    ) -> Result<Box<vane_library_adapter::pipeline::ReservedRun>>;
    async fn reserve_single_event(
        &self,
        task: TaskId,
        event: vane_library::events::EventRequest,
    ) -> Result<Box<vane_library_adapter::pipeline::ReservedRun>> {
        self.reserve_event_selection(task, vane_library::events::EventBatch::single(event))
            .await
    }
}
#[async_trait::async_trait]
impl FixedRequests for Arc<LibraryRuntime> {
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
                .map_err(|_| AdapterError::Inconsistent("test binding".into()))?;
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
        .map_err(|_| AdapterError::Inconsistent("test request".into()))?;
        self.try_reserve_library_request(&request).await
    }
    async fn reserve_event_selection(
        &self,
        task: TaskId,
        batch: vane_library::events::EventBatch,
    ) -> Result<Box<vane_library_adapter::pipeline::ReservedRun>> {
        let (binding, _) =
            vane_db::repos::library_requests::binding(&self.pool, task.as_uuid(), "a".repeat(64))
                .await
                .map_err(|_| AdapterError::Inconsistent("test binding".into()))?;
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
            .map_err(|e| AdapterError::RepairSelection(e.to_string()))?;
        let batch = vane_library::events::Batch::new(1, members)
            .map_err(|e| AdapterError::RepairSelection(e.to_string()))?;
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
        .map_err(|_| AdapterError::Inconsistent("test event request".into()))?;
        match self.try_reserve_library_request(&request).await? {
            PathRequestAdmission::Reserved(run) => Ok(run),
            PathRequestAdmission::Settled(_) => Err(AdapterError::Inconsistent(
                "new test selection already settled".into(),
            )),
        }
    }
}

/// Lower-level fixed-scope fixture. Production admissions use the request helpers above.
#[async_trait::async_trait]
pub trait FixedPathFixture {
    async fn run_fixed_path_fixture(
        &self,
        task: TaskId,
        path: &str,
        directory: &str,
        options: vane_library_adapter::RunOptions,
    ) -> Result<vane_library_adapter::RunOutcome>;
}
#[async_trait::async_trait]
impl FixedPathFixture for LibraryRuntime {
    async fn run_fixed_path_fixture(
        &self,
        task: TaskId,
        path: &str,
        directory: &str,
        options: vane_library_adapter::RunOptions,
    ) -> Result<vane_library_adapter::RunOutcome> {
        vane_core::path::validate_relative_path(path)?;
        vane_db::repos::cloud_dirs::upsert_many(
            &self.pool,
            task,
            0,
            &[vane_db::rows::CloudDirRecord {
                dir_id: directory.into(),
                parent_dir_id: None,
                remote_rel_path: path.into(),
                remote_mtime: None,
            }],
        )
        .await?;
        self.run_test_fixture(
            task,
            vane_library_adapter::RunOptions {
                mode: vane_library::enums::SyncRunMode::PathTrigger,
                ..options
            },
            Some(path),
        )
        .await
    }
}
