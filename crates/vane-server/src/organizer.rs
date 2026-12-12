//! Shared cloud reading adapters for organizer-owned complete observations.
use crate::{AccountInfo, App, OrchestrationError};
use std::{sync::Arc, time::Duration};
use vane_cloud::driver::{FileEntry, ListPage, StorageDriver};
use vane_cloud::enums::AccountStatus;
use vane_core::{enums::QuotaClass, ids::FileId};
use vane_library_adapter::Channel;
use vane_organizer::{
    DirectoryReader, ExecutionJournal, ExecutionWorld, InputEntry, ObservationWorldError,
    OrganizerPlan,
};

pub(crate) const READ_ADMISSION_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) type ScanError = vane_organizer::ObservationError<OrchestrationError>;

struct P1Reader<'a> {
    app: &'a App,
    info: &'a AccountInfo,
    driver: Arc<dyn StorageDriver>,
}
#[async_trait::async_trait]
impl DirectoryReader for P1Reader<'_> {
    type Error = OrchestrationError;
    async fn list(&self, id: &FileId, offset: u64, limit: u64) -> Result<ListPage, Self::Error> {
        self.app
            .upstream
            .call(
                self.info,
                Channel::List,
                QuotaClass::Incremental,
                READ_ADMISSION_TIMEOUT,
                Duration::from_secs(30),
                |creds| {
                    let driver = Arc::clone(&self.driver);
                    let id = id.clone();
                    async move { driver.list_dir(&creds, &id, offset, limit).await }
                },
            )
            .await
    }
}

fn reader<'a>(app: &'a App, info: &'a AccountInfo) -> Result<P1Reader<'a>, ScanError> {
    let driver = app
        .drivers
        .get(info.driver_kind())
        .ok_or(ScanError::Incomplete)?;
    Ok(P1Reader { app, info, driver })
}

pub(crate) async fn scan(
    app: &App,
    info: &AccountInfo,
    source: &FileId,
    target: &FileId,
) -> Result<(Vec<InputEntry>, Vec<String>), ScanError> {
    if info.status() != AccountStatus::Active {
        return Err(ScanError::Upstream(OrchestrationError::AccountUnavailable(
            info.id(),
        )));
    }
    vane_organizer::CompleteScan::new(reader(app, info)?)
        .preview(source, target)
        .await
}

#[cfg(feature = "organizer-probe")]
pub(crate) async fn list_complete(
    app: &App,
    info: &AccountInfo,
    id: &FileId,
) -> Result<Vec<FileEntry>, ScanError> {
    vane_organizer::CompleteScan::new(reader(app, info)?)
        .list(id)
        .await
}

pub(crate) struct CompleteScan<'a>(vane_organizer::CompleteScan<P1Reader<'a>>);
impl<'a> CompleteScan<'a> {
    pub(crate) fn new(app: &'a App, info: &'a AccountInfo) -> Result<Self, ScanError> {
        if info.status() != AccountStatus::Active {
            return Err(ScanError::Incomplete);
        }
        Ok(Self(vane_organizer::CompleteScan::new(reader(app, info)?)))
    }
    pub(crate) async fn list(&mut self, id: &FileId) -> Result<Vec<FileEntry>, ScanError> {
        self.0.list(id).await
    }
    pub(crate) async fn world(
        &mut self,
        plan: &OrganizerPlan,
        journal: Option<&ExecutionJournal>,
        after: bool,
    ) -> Result<ExecutionWorld, ObservationWorldError<OrchestrationError>> {
        self.0.world(plan, journal, after).await
    }
    pub(crate) async fn review_world(
        &mut self,
        plan: &OrganizerPlan,
        subject: &vane_organizer::ReviewSubject,
    ) -> Result<ExecutionWorld, ObservationWorldError<OrchestrationError>> {
        self.0.review_world(plan, subject).await
    }
}
