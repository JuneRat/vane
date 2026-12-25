//! Shared cloud reading adapters for organizer-owned complete observations.
use crate::{AccountInfo, App, OrchestrationError};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use vane_cloud::{driver::PathNode, traffic::read_count};
pub(crate) type Paths = BTreeMap<String, Vec<PathNode>>;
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

/// Per-execution request counters and path evidence from the current scan only.
#[derive(Default)]
pub(crate) struct Reads {
    pub source_reads: AtomicU64,
    pub target_reads: AtomicU64,
    pub child_reads: AtomicU64,
    pub trash_reads: AtomicU64,
    source: String,
    target: String,
    trash: Option<String>,
    fresh: Mutex<Fresh>,
}
#[derive(Default)]
struct Fresh {
    paths: Paths,
    conflict: bool,
}
impl Reads {
    pub fn new(b: &vane_organizer::PlanBinding) -> Self {
        Self {
            source: b.source_dir_id.clone(),
            target: b.target_dir_id.clone(),
            trash: b.trash_dir_id.clone(),
            ..Default::default()
        }
    }
    pub fn finish(&self) -> Result<Paths, crate::directory_path::DirectoryError> {
        let fresh = std::mem::take(&mut *self.fresh.lock().unwrap_or_else(|e| e.into_inner()));
        if fresh.conflict {
            return Err(crate::directory_path::DirectoryError::Invalid);
        }
        Ok(fresh.paths)
    }
    fn record(&self, id: &str, reads: u64, path: Vec<PathNode>) {
        let mut fresh = self.fresh.lock().unwrap_or_else(|e| e.into_inner());
        let count = if id == self.source {
            &self.source_reads
        } else if id == self.target {
            &self.target_reads
        } else if self.trash.as_deref() == Some(id) {
            &self.trash_reads
        } else {
            &self.child_reads
        };
        count.fetch_add(reads, Ordering::Relaxed);
        if path.len() > 128 || fresh.paths.get(id).is_some_and(|prev| prev != &path) {
            fresh.conflict = true;
        } else if !path.is_empty() {
            fresh.paths.insert(id.into(), path);
        }
    }
}

struct P1Reader<'a> {
    reads: Option<&'a Reads>,
    app: &'a App,
    info: &'a AccountInfo,
    driver: Arc<dyn StorageDriver>,
}
#[async_trait::async_trait]
impl DirectoryReader for P1Reader<'_> {
    type Error = OrchestrationError;
    async fn list(&self, id: &FileId, offset: u64, limit: u64) -> Result<ListPage, Self::Error> {
        let start = read_count();
        let result = self
            .app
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
                    async move { driver.list_dir_with_path(&creds, &id, offset, limit).await }
                },
            )
            .await;
        let reads_count = read_count().saturating_sub(start);
        if let Some(reads) = self.reads
            && result.is_err()
        {
            reads.record(id.as_str(), reads_count, Vec::new());
        }
        let (page, path) = result?;
        if let Some(reads) = self.reads {
            reads.record(id.as_str(), reads_count, path);
        }
        Ok(page)
    }
}

fn reader<'a>(app: &'a App, info: &'a AccountInfo) -> Result<P1Reader<'a>, ScanError> {
    let driver = app
        .drivers
        .get(info.driver_kind())
        .ok_or(ScanError::Incomplete)?;
    Ok(P1Reader {
        app,
        info,
        driver,
        reads: None,
    })
}

pub(crate) struct CompleteScan<'a>(vane_organizer::CompleteScan<P1Reader<'a>>);
impl<'a> CompleteScan<'a> {
    pub(crate) fn capture_baseline(&mut self) {
        self.0.capture_baseline();
    }
    pub(crate) fn into_baseline(self) -> Option<ExecutionWorld> {
        self.0.into_baseline()
    }
    pub(crate) async fn preview(
        &mut self,
        source: &FileId,
        target: &FileId,
        trash: Option<&FileId>,
        engine: &vane_organizer::OrganizerEngine,
        selected: Option<&[String]>,
    ) -> Result<(Vec<InputEntry>, Vec<String>, Vec<String>), ScanError> {
        if let Some(ids) = selected {
            self.0.select(ids)?;
        }
        self.0
            .preview_for_engine(source, target, trash, engine)
            .await
    }
    pub(crate) async fn inventory(
        &mut self,
        id: &FileId,
    ) -> Result<std::collections::BTreeSet<String>, ScanError> {
        self.0.inventory(id).await
    }
    pub(crate) async fn list_pages(
        &mut self,
        id: &FileId,
    ) -> Result<BTreeMap<u64, ListPage>, ScanError> {
        self.0.list_pages(id).await
    }
    pub(crate) fn with_reads(
        app: &'a App,
        info: &'a AccountInfo,
        reads: Option<&'a Reads>,
    ) -> Result<Self, ScanError> {
        if info.status() != AccountStatus::Active {
            return Err(ScanError::Incomplete);
        }
        let mut r = reader(app, info)?;
        r.reads = reads;
        Ok(Self(vane_organizer::CompleteScan::new(r)))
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
}

#[cfg(test)]
mod tests {
    use super::*;
    fn chain(ids: &[&str]) -> Vec<PathNode> {
        ids.iter()
            .map(|id| PathNode {
                cid: id.to_string(),
                name: format!("d{id}"),
            })
            .collect()
    }
    #[test]
    fn paths_are_scoped_to_one_observation() {
        let reads = Reads::default();
        reads.record("50", 1, chain(&["0", "20", "50"]));
        assert_eq!(reads.finish().unwrap()["50"], chain(&["0", "20", "50"]));
        assert!(reads.finish().unwrap().is_empty());
    }

    #[test]
    fn inconsistent_page_paths_stop_verification() {
        let pages = Reads {
            target: "20".into(),
            ..Default::default()
        };

        pages.record("20", 1, chain(&["0", "20"]));
        pages.record("20", 1, chain(&["0", "30", "20"]));
        assert!(pages.finish().is_err());
        assert_eq!(pages.target_reads.load(Ordering::Relaxed), 2);
    }
}
