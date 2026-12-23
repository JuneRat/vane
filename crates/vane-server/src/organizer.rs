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

/// Private to one serial execution. Replay pages through the original
/// pagination, identity and work-budget checks even on a cache hit.
#[derive(Default)]
pub(crate) struct Pages {
    pages: std::sync::Mutex<std::collections::BTreeMap<(String, u64), ListPage>>,
    pub hits: AtomicU64,
    pub paths_supported: std::sync::atomic::AtomicBool,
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
    child: Option<String>,
    paths: Paths,
    conflict: bool,
}
impl Pages {
    pub fn new(b: &vane_organizer::PlanBinding) -> Self {
        Self {
            source: b.source_dir_id.clone(),
            target: b.target_dir_id.clone(),
            trash: b.trash_dir_id.clone(),
            ..Default::default()
        }
    }
    pub fn begin(&self, child: Option<&str>) {
        *self.fresh.lock().unwrap_or_else(|e| e.into_inner()) = Fresh {
            child: child.map(str::to_owned),
            ..Default::default()
        };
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
        if id == self.target {
            self.paths_supported
                .store(!path.is_empty(), Ordering::Relaxed);
        }
        if path.is_empty() {
            fresh.paths.remove(id);
            return;
        }
        if id != self.source
            && id != self.target
            && self.trash.as_deref() != Some(id)
            && fresh.child.as_deref() != Some(id)
        {
            return;
        }
        if path.len() > 128 || fresh.paths.get(id).is_some_and(|prev| prev != &path) {
            fresh.conflict = true;
        } else {
            fresh.paths.insert(id.into(), path);
        }
    }
    /// Never use a cached page as evidence of a current ancestor chain.
    /// Missing child evidence requests a cold scan. Contradictions stop execution.
    pub fn finish(
        &self,
        witness: Option<(&str, &str)>,
    ) -> Result<Option<Paths>, crate::directory_path::DirectoryError> {
        use crate::directory_path::DirectoryError::Invalid;
        let Fresh {
            mut paths,
            conflict,
            ..
        } = std::mem::take(&mut *self.fresh.lock().unwrap_or_else(|e| e.into_inner()));
        if conflict {
            return Err(Invalid);
        }
        if let Some((id, name)) = witness {
            let Some(mut chain) = paths.remove(id) else {
                return Ok(None);
            };
            let child = chain.pop().ok_or(Invalid)?;
            if child.cid != id
                || child.name != name
                || chain.last().is_none_or(|parent| parent.cid != self.target)
                || chain.iter().any(|p| p.cid == id)
            {
                return Err(Invalid);
            }
            paths.insert(self.target.clone(), chain);
        }
        Ok(Some(paths))
    }

    pub fn retain(&self, dirs: &std::collections::BTreeSet<String>) -> bool {
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        pages.retain(|(id, _), _| dirs.contains(id));
        !pages.is_empty()
    }
}

struct P1Reader<'a> {
    cache: Option<&'a Pages>,
    app: &'a App,
    info: &'a AccountInfo,
    driver: Arc<dyn StorageDriver>,
}
#[async_trait::async_trait]
impl DirectoryReader for P1Reader<'_> {
    type Error = OrchestrationError;
    async fn list(&self, id: &FileId, offset: u64, limit: u64) -> Result<ListPage, Self::Error> {
        let key = (id.to_string(), offset);
        if let Some(cache) = self.cache
            && let Some(page) = cache
                .pages
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .cloned()
        {
            cache
                .hits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(page);
        }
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
        let reads = read_count().saturating_sub(start);
        if let Some(cache) = self.cache
            && result.is_err()
        {
            cache.record(id.as_str(), reads, Vec::new());
        }
        let (page, path) = result?;
        if let Some(cache) = self.cache {
            cache.record(id.as_str(), reads, path);
            cache
                .pages
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, page.clone());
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
        cache: None,
    })
}

pub(crate) async fn scan(
    app: &App,
    info: &AccountInfo,
    source: &FileId,
    target: &FileId,
    trash: Option<&FileId>,
    engine: &vane_organizer::OrganizerEngine,
    selected: Option<&[String]>,
) -> Result<(Vec<InputEntry>, Vec<String>, Vec<String>), ScanError> {
    if info.status() != AccountStatus::Active {
        return Err(ScanError::Upstream(OrchestrationError::AccountUnavailable(
            info.id(),
        )));
    }
    let mut scan = vane_organizer::CompleteScan::new(reader(app, info)?);
    if let Some(ids) = selected {
        scan.select(ids)?;
    }
    scan.preview_for_engine(source, target, trash, engine).await
}

pub(crate) struct CompleteScan<'a>(vane_organizer::CompleteScan<P1Reader<'a>>);
impl<'a> CompleteScan<'a> {
    pub(crate) fn new(app: &'a App, info: &'a AccountInfo) -> Result<Self, ScanError> {
        Self::with_cache(app, info, None)
    }
    pub(crate) fn with_cache(
        app: &'a App,
        info: &'a AccountInfo,
        cache: Option<&'a Pages>,
    ) -> Result<Self, ScanError> {
        if info.status() != AccountStatus::Active {
            return Err(ScanError::Incomplete);
        }
        let mut r = reader(app, info)?;
        r.cache = cache;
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
    fn fresh_paths_prove_the_immediate_parent_only_for_this_observation() {
        let pages = Pages {
            target: "20".into(),
            source: "10".into(),
            trash: Some("30".into()),
            ..Default::default()
        };
        let expected = Some(("50", "d50"));
        pages.begin(Some("50"));
        pages.record("10", 2, chain(&["0", "10"]));
        pages.record("50", 1, chain(&["0", "20", "50"]));
        pages.record("30", 1, chain(&["0", "30"]));
        let paths = pages.finish(expected).unwrap().unwrap();
        assert_eq!(paths["20"], chain(&["0", "20"]));
        assert_eq!(paths["10"], chain(&["0", "10"]));
        assert_eq!(pages.source_reads.load(Ordering::Relaxed), 2);
        assert_eq!(pages.child_reads.load(Ordering::Relaxed), 1);
        assert_eq!(pages.trash_reads.load(Ordering::Relaxed), 1);
        pages.begin(Some("50"));
        assert!(pages.finish(expected).unwrap().is_none());
        for ids in [&["0", "99", "50"], &["0", "20", "51"], &["50", "20", "50"]] {
            pages.begin(Some("50"));
            pages.record("50", 1, chain(ids));
            assert!(pages.finish(expected).is_err());
        }
        pages.begin(Some("50"));
        pages.record("50", 1, chain(&["0", "20", "50"]));
        assert!(pages.finish(Some(("50", "renamed"))).is_err());
    }

    #[test]
    fn inconsistent_page_paths_stop_verification() {
        let pages = Pages {
            target: "20".into(),
            ..Default::default()
        };
        pages.begin(None);
        pages.record("20", 1, chain(&["0", "20"]));
        pages.record("20", 1, chain(&["0", "30", "20"]));
        assert!(pages.finish(None).is_err());
        assert_eq!(pages.target_reads.load(Ordering::Relaxed), 2);
    }
}
