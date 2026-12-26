//! Convert the admitted journal to the current provider's checked write request.
use crate::organizer_execution::ExecutionError;
use std::sync::Arc;
use vane_cloud::credentials::Credentials;
use vane_core::ids::FileId;
use vane_drivers::{
    DriverError, Open115Driver,
    drive115::openapi::organizer_write::{OrganizerWrite, WriteReceipt},
};
use vane_organizer::{ExecutionCommand, ExecutionJournal};

pub(crate) struct OrganizerAdapter<'a>(pub(in crate::providers) &'a Arc<Open115Driver>);

#[derive(Clone)]
pub(crate) struct PreparedWrite {
    driver: Arc<Open115Driver>,
    request: OrganizerWrite,
}

impl OrganizerAdapter<'_> {
    pub fn create_directory(self, parent: FileId, name: String) -> PreparedWrite {
        let request = if parent.as_str() == "0" {
            OrganizerWrite::CreateRootDirectory { name }
        } else {
            OrganizerWrite::CreateDirectory { parent, name }
        };
        PreparedWrite {
            driver: self.0.clone(),
            request,
        }
    }

    pub fn prepare(self, journal: &ExecutionJournal) -> Result<PreparedWrite, ExecutionError> {
        Ok(PreparedWrite {
            driver: self.0.clone(),
            request: request(journal)?,
        })
    }
}

impl PreparedWrite {
    pub async fn send<F, Fut>(
        &self,
        creds: &Credentials,
        check: F,
    ) -> Result<WriteReceipt, DriverError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(), DriverError>>,
    {
        self.driver
            .organizer_write_checked(creds, &self.request, check)
            .await
    }
}

fn request(j: &ExecutionJournal) -> Result<OrganizerWrite, ExecutionError> {
    let file = |id: &str| FileId::new(id).map_err(|_| ExecutionError::BindingChanged);
    let batch = j.in_flight();
    if batch.len() > 1 {
        let ids = batch
            .iter()
            .map(|cmd| match cmd {
                ExecutionCommand::MoveFile { file_id, .. }
                | ExecutionCommand::Recycle { file_id, .. } => file(file_id),
                _ => Err(ExecutionError::BindingChanged),
            })
            .collect::<Result<Vec<_>, ExecutionError>>()?;
        return match &batch[0] {
            ExecutionCommand::MoveFile {
                directory_step,
                target_dir_id,
                ..
            } => Ok(OrganizerWrite::MoveBatch {
                ids,
                parent: file(j.move_parent_for(*directory_step, target_dir_id.as_deref())?)?,
            }),
            ExecutionCommand::Recycle { parent_id, .. } => Ok(OrganizerWrite::RecycleBatch {
                ids,
                parent: file(parent_id)?,
            }),
            _ => Err(ExecutionError::BindingChanged),
        };
    }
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
        ExecutionCommand::Recycle { file_id, parent_id } => OrganizerWrite::Recycle {
            id: file(file_id)?,
            parent: file(parent_id)?,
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
