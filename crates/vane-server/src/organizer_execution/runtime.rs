//! PostgreSQL and shared-cloud adapters for organizer execution.
use super::{AccountInfo, App, ExecutionError, Result, binding, live, world};
use crate::OrchestrationError;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use vane_core::{enums::QuotaClass, ids::FileId};
use vane_db::{DbError, repos::organizer_executions as repo};
use vane_drivers::{DriverError, ErrorKind, open115::organizer_write::OrganizerWrite};
use vane_library_adapter::Channel;
use vane_organizer::{
    ExecutionCommand, ExecutionJournal, ExecutionObservationError, ExecutionObserver, ExecutionRun,
    ExecutionStore, ExecutionWriteOutcome, ExecutionWriter, OrganizerError,
    enums::OrganizerExecutionEnvironment as Environment,
};

pub(super) struct Runtime<'a> {
    pub(super) app: &'a App,
    #[cfg(feature = "test-hooks")]
    pub(super) admission_gate: Option<&'a (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
}

#[async_trait::async_trait]
impl ExecutionStore for Runtime<'_> {
    type Error = DbError;
    async fn checkpoint(&self, execution: &ExecutionRun) -> std::result::Result<i64, DbError> {
        repo::checkpoint(
            &self.app.pool,
            execution.plan(),
            execution.journal(),
            execution.revision(),
            &crate::library::revision(self.app),
        )
        .await
    }
    async fn cancelled(&self, id: uuid::Uuid) -> std::result::Result<bool, DbError> {
        repo::cancel_requested(&self.app.pool, id).await
    }
    async fn admitted(&self, execution: &ExecutionRun) -> bool {
        execution.environment() == Environment::Offline || live(self.app).await.is_ok()
    }
}
#[async_trait::async_trait]
impl ExecutionObserver for Runtime<'_> {
    type Context = AccountInfo;
    async fn observe(
        &self,
        execution: &ExecutionRun,
        after: bool,
    ) -> std::result::Result<(AccountInfo, vane_organizer::ExecutionWorld), ExecutionObservationError>
    {
        let info = binding(self.app, execution.plan())
            .await
            .map_err(|_| ExecutionObservationError::BindingChanged)?;
        let actual = world(
            self.app,
            &info,
            execution.plan(),
            Some(execution.journal()),
            after,
        )
        .await
        .map_err(|error| match error {
            ExecutionError::Domain(OrganizerError::ExecutionFactsChanged) => {
                ExecutionObservationError::FactsChanged
            }
            _ => ExecutionObservationError::ReadFailed,
        })?;
        binding(self.app, execution.plan())
            .await
            .map_err(|_| ExecutionObservationError::BindingChanged)?;
        Ok((info, actual))
    }
}
fn request(j: &ExecutionJournal) -> Result<OrganizerWrite> {
    let file = |id: &str| FileId::new(id).map_err(|_| ExecutionError::BindingChanged);
    Ok(match j.current().ok_or(ExecutionError::NotFound)? {
        ExecutionCommand::CreateDirectory {
            parent_id,
            parent_step,
            name,
        } => OrganizerWrite::CreateDirectory {
            parent: file(match parent_step {
                Some(i) => j.directory_id(*i)?,
                None => parent_id,
            })?,
            name: name.clone(),
        },
        ExecutionCommand::MoveFile {
            file_id,
            directory_step,
            target_dir_id,
        } => OrganizerWrite::MoveFile {
            id: file(file_id)?,
            parent: file(j.move_parent_for(*directory_step, target_dir_id.as_deref())?)?,
        },
        ExecutionCommand::RenameFile { file_id, name, .. } => OrganizerWrite::RenameFile {
            id: file(file_id)?,
            name: name.clone(),
        },
        ExecutionCommand::MoveToTrash {
            file_id,
            trash_dir_id,
        } => OrganizerWrite::MoveFile {
            id: file(file_id)?,
            parent: file(trash_dir_id)?,
        },
    })
}
#[async_trait::async_trait]
impl ExecutionWriter<AccountInfo> for Runtime<'_> {
    async fn write(
        &self,
        info: &AccountInfo,
        execution: &ExecutionRun,
        cancel: &AtomicBool,
    ) -> ExecutionWriteOutcome {
        let Ok(request) = request(execution.journal()) else {
            return ExecutionWriteOutcome::Unknown;
        };
        let app = self.app;
        let driver = Arc::clone(&app.open115);
        let id = execution.id();
        let environment = execution.environment();
        let locally_declined = AtomicBool::new(false);
        let declined = &locally_declined;
        #[cfg(feature = "test-hooks")]
        let admission_gate = self.admission_gate;
        let result = app
            .upstream
            .mutate(
                info,
                Channel::List,
                QuotaClass::Incremental,
                Duration::from_secs(30),
                Duration::from_secs(30),
                move |creds| {
                    let driver = Arc::clone(&driver);
                    let request = request.clone();
                    async move {
                        driver
                            .organizer_write_checked(&creds, &request, || async {
                                #[cfg(feature = "test-hooks")]
                                if let Some((entered, resume)) = admission_gate {
                                    entered.notify_one();
                                    resume.notified().await;
                                }
                                let cancelled =
                                    repo::cancel_requested(&app.pool, id).await.map_err(|_| {
                                        DriverError::Transport(
                                            "organizer admission check failed".into(),
                                        )
                                    })?;
                                if cancelled
                                    || cancel.load(Ordering::Acquire)
                                    || (environment == Environment::Open115
                                        && live(app).await.is_err())
                                {
                                    declined.store(true, Ordering::Release);
                                    return Err(DriverError::Transport(
                                        "organizer dispatch declined locally".into(),
                                    ));
                                }
                                Ok(())
                            })
                            .await
                    }
                },
            )
            .await;
        match result {
            Err(OrchestrationError::AdmissionDenied) => ExecutionWriteOutcome::NotSent,
            Err(_) if locally_declined.load(Ordering::Acquire) => ExecutionWriteOutcome::NotSent,
            Ok(receipt) => ExecutionWriteOutcome::Receipt {
                created_id: receipt.created_id.map(|id| id.to_string()),
            },
            Err(OrchestrationError::Driver(DriverError::Upstream {
                kind: ErrorKind::RateLimited,
                ..
            })) => ExecutionWriteOutcome::RateLimited,
            Err(OrchestrationError::Driver(DriverError::Upstream {
                kind: ErrorKind::Permanent | ErrorKind::AuthExpired | ErrorKind::AppMisconfigured,
                ..
            })) => ExecutionWriteOutcome::Refused,
            Err(_) => ExecutionWriteOutcome::Unknown,
        }
    }
}
