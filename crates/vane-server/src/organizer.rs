//! Bounded, read-only inbox scans through the shared token and P1 quota services.
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use vane_core::{enums::AccountStatus, enums::QuotaClass, ids::FileId};
use vane_drivers::{FileEntry, ListPage, StorageDriver};
use vane_organizer::{InputEntry, MAX_DEPTH, MAX_ENTRIES};
use vane_sync::Channel;

use crate::{AccountInfo, App, OrchestrationError};

/// Admitted organizer work retains its bounded workload permit while waiting
/// for a shared account slot. Interactive directory browsing uses its own short wait.
pub(crate) const READ_ADMISSION_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub(crate) enum ScanError {
    #[error(transparent)]
    Upstream(#[from] OrchestrationError),
    #[error("organizer scan is incomplete or changed during pagination")]
    Incomplete,
    #[error("organizer scan exceeds its work limit")]
    WorkLimit,
}

#[async_trait::async_trait]
trait DirectoryReader: Send + Sync {
    async fn list(&self, id: &FileId, offset: u64) -> Result<ListPage, ScanError>;
}

struct P1Reader<'a> {
    app: &'a App,
    info: &'a AccountInfo,
    driver: Arc<dyn StorageDriver>,
    admission_timeout: Duration,
}

#[async_trait::async_trait]
impl DirectoryReader for P1Reader<'_> {
    async fn list(&self, id: &FileId, offset: u64) -> Result<ListPage, ScanError> {
        Ok(self
            .app
            .upstream
            .call(
                self.info,
                Channel::List,
                QuotaClass::Incremental,
                self.admission_timeout,
                Duration::from_secs(30),
                |creds| {
                    let driver = Arc::clone(&self.driver);
                    let id = id.clone();
                    async move { driver.list_dir(&creds, &id, offset, 200).await }
                },
            )
            .await?)
    }
}

struct Scan<R> {
    reader: R,
    pages: usize,
    entries: usize,
    ids: HashSet<String>,
}

impl<R: DirectoryReader> Scan<R> {
    async fn list(&mut self, id: &FileId) -> Result<Vec<FileEntry>, ScanError> {
        let mut offset = 0;
        let mut total = None;
        let mut result = Vec::new();
        loop {
            self.pages += 1;
            if self.pages > 512 {
                return Err(ScanError::WorkLimit);
            }
            let page = self.reader.list(id, offset).await?;
            // A preview can reserve destructive actions later, so unlike a display
            // browser it refuses filtered/missing rows and unstable pagination.
            let count = page.total_count.ok_or(ScanError::Incomplete)?;
            if total.is_some_and(|old| old != count) || page.entries.len() > 200 {
                return Err(ScanError::Incomplete);
            }
            total = Some(count);
            self.entries += page.entries.len();
            if self.entries > MAX_ENTRIES || count > MAX_ENTRIES as u64 {
                return Err(ScanError::WorkLimit);
            }
            for entry in &page.entries {
                if entry.parent_id != *id || !self.ids.insert(entry.file_id.to_string()) {
                    return Err(ScanError::Incomplete);
                }
            }
            let next = offset + page.entries.len() as u64;
            result.extend(page.entries);
            match page.next_offset {
                Some(n) if n == next && n > offset => {
                    offset = n;
                }
                Some(_) => return Err(ScanError::Incomplete),
                None if result.len() as u64 == count => return Ok(result),
                None => return Err(ScanError::Incomplete),
            }
        }
    }
}

pub(crate) async fn scan(
    app: &App,
    info: &AccountInfo,
    source: &FileId,
    target: &FileId,
) -> Result<(Vec<InputEntry>, Vec<String>), ScanError> {
    if info.status() != AccountStatus::Active {
        return Err(OrchestrationError::AccountUnavailable(info.id()).into());
    }
    let driver = app
        .drivers
        .get(info.driver_kind())
        .ok_or(ScanError::Incomplete)?;
    scan_with(
        P1Reader {
            app,
            info,
            driver,
            admission_timeout: READ_ADMISSION_TIMEOUT,
        },
        source,
        target,
    )
    .await
}

/// Complete unfiltered facts for the opt-in, disposable-directory probe.
#[cfg(feature = "organizer-probe")]
pub(crate) async fn list_complete(
    app: &App,
    info: &AccountInfo,
    id: &FileId,
) -> Result<Vec<FileEntry>, ScanError> {
    let driver = app
        .drivers
        .get(info.driver_kind())
        .ok_or(ScanError::Incomplete)?;
    Scan {
        reader: P1Reader {
            app,
            info,
            driver,
            admission_timeout: Duration::from_secs(30),
        },
        pages: 0,
        entries: 0,
        ids: HashSet::new(),
    }
    .list(id)
    .await
}

/// One shared pagination/entry/identity budget for an execution's entire world.
pub(crate) struct CompleteScan<'a>(Scan<P1Reader<'a>>);
impl<'a> CompleteScan<'a> {
    pub(crate) fn new(app: &'a App, info: &'a AccountInfo) -> Result<Self, ScanError> {
        if info.status() != AccountStatus::Active {
            return Err(ScanError::Incomplete);
        }
        let driver = app
            .drivers
            .get(info.driver_kind())
            .ok_or(ScanError::Incomplete)?;
        Ok(Self(Scan {
            reader: P1Reader {
                app,
                info,
                driver,
                admission_timeout: Duration::from_secs(30),
            },
            pages: 0,
            entries: 0,
            ids: HashSet::new(),
        }))
    }
    pub(crate) async fn list(&mut self, id: &FileId) -> Result<Vec<FileEntry>, ScanError> {
        self.0.list(id).await
    }
}

async fn scan_with(
    reader: impl DirectoryReader,
    source: &FileId,
    target: &FileId,
) -> Result<(Vec<InputEntry>, Vec<String>), ScanError> {
    let mut scan = Scan {
        reader,
        pages: 0,
        entries: 0,
        ids: HashSet::new(),
    };
    // The same work budget covers destination collision detection and inbox traversal.
    let target_names = scan
        .list(target)
        .await?
        .into_iter()
        .map(|e| e.name)
        .collect();
    let mut queue = VecDeque::from([(source.clone(), String::new(), 0usize)]);
    let mut inputs = Vec::new();
    while let Some((id, path, depth)) = queue.pop_front() {
        for entry in scan.list(&id).await? {
            if entry.file_id == *source || entry.file_id == *target {
                return Err(ScanError::Incomplete);
            }
            let relative = if path.is_empty() {
                entry.name.clone()
            } else {
                format!("{path}/{}", entry.name)
            };
            if entry.is_dir {
                if depth >= MAX_DEPTH {
                    return Err(ScanError::WorkLimit);
                }
                queue.push_back((entry.file_id.clone(), relative.clone(), depth + 1));
            }
            inputs.push(InputEntry {
                file_id: entry.file_id.to_string(),
                parent_id: entry.parent_id.to_string(),
                name: entry.name,
                relative_path: relative,
                is_dir: entry.is_dir,
                size_bytes: entry.size_bytes.to_string(),
                sha1: entry.sha1.map(|s| s.to_string()),
                mtime: entry
                    .mtime
                    .map(|t| t.format(&time::format_description::well_known::Rfc3339))
                    .transpose()
                    .map_err(|_| ScanError::Incomplete)?,
            });
        }
    }
    Ok((inputs, target_names))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, sync::Mutex};

    struct Reader(Mutex<BTreeMap<(String, u64), ListPage>>);
    #[async_trait::async_trait]
    impl DirectoryReader for Reader {
        async fn list(&self, id: &FileId, offset: u64) -> Result<ListPage, ScanError> {
            self.0
                .lock()
                .unwrap()
                .remove(&(id.to_string(), offset))
                .ok_or(ScanError::Incomplete)
        }
    }
    fn entry(id: &str, parent: &str, name: &str, dir: bool) -> FileEntry {
        FileEntry {
            file_id: FileId::new(id).unwrap(),
            parent_id: FileId::new(parent).unwrap(),
            name: name.into(),
            is_dir: dir,
            size_bytes: 9007199254740993,
            sha1: None,
            play_key: None,
            mtime: None,
            ext: None,
        }
    }
    fn page(entries: Vec<FileEntry>, count: u64, next: Option<u64>) -> ListPage {
        ListPage {
            entries,
            total_count: Some(count),
            next_offset: next,
        }
    }
    fn reader(pages: Vec<(&str, u64, ListPage)>) -> Reader {
        Reader(Mutex::new(
            pages
                .into_iter()
                .map(|(id, offset, p)| ((id.into(), offset), p))
                .collect(),
        ))
    }
    #[tokio::test]
    async fn complete_scan_binds_nested_topology_and_exact_large_byte_counts() {
        let input = reader(vec![
            ("20", 0, page(vec![], 0, None)),
            (
                "10",
                0,
                page(vec![entry("30", "10", "ABP-123", true)], 1, None),
            ),
            (
                "30",
                0,
                page(vec![entry("40", "30", "video.mp4", false)], 1, None),
            ),
        ]);
        let (entries, names) = scan_with(
            input,
            &FileId::new("10").unwrap(),
            &FileId::new("20").unwrap(),
        )
        .await
        .unwrap();
        assert!(names.is_empty());
        assert_eq!(entries[1].relative_path, "ABP-123/video.mp4");
        assert_eq!(entries[1].size_bytes, "9007199254740993");
    }
    #[tokio::test]
    async fn incomplete_duplicate_outside_and_unstable_pages_never_return_a_prefix() {
        for pages in [
            vec![(
                "10",
                0,
                page(vec![entry("30", "10", "video.mp4", false)], 2, None),
            )],
            vec![(
                "10",
                0,
                page(vec![entry("30", "999", "video.mp4", false)], 1, None),
            )],
            vec![(
                "10",
                0,
                page(vec![entry("30", "10", "video.mp4", false)], 2, Some(0)),
            )],
            vec![
                (
                    "10",
                    0,
                    page(vec![entry("30", "10", "video.mp4", false)], 2, Some(1)),
                ),
                (
                    "10",
                    1,
                    page(vec![entry("30", "10", "video.mp4", false)], 2, None),
                ),
            ],
            vec![
                (
                    "10",
                    0,
                    page(vec![entry("30", "10", "video.mp4", false)], 2, Some(1)),
                ),
                (
                    "10",
                    1,
                    page(vec![entry("31", "10", "video2.mp4", false)], 3, None),
                ),
            ],
        ] {
            let mut all = vec![("20", 0, page(vec![], 0, None))];
            all.extend(pages);
            assert!(matches!(
                scan_with(
                    reader(all),
                    &FileId::new("10").unwrap(),
                    &FileId::new("20").unwrap()
                )
                .await,
                Err(ScanError::Incomplete)
            ));
        }
    }
    #[tokio::test]
    async fn missing_counts_excessive_counts_and_depth_fail_closed() {
        let mut no_count = page(vec![], 0, None);
        no_count.total_count = None;
        assert!(matches!(
            scan_with(
                reader(vec![("20", 0, no_count)]),
                &FileId::new("10").unwrap(),
                &FileId::new("20").unwrap()
            )
            .await,
            Err(ScanError::Incomplete)
        ));
        assert!(matches!(
            scan_with(
                reader(vec![("20", 0, page(vec![], 10001, None))]),
                &FileId::new("10").unwrap(),
                &FileId::new("20").unwrap()
            )
            .await,
            Err(ScanError::WorkLimit)
        ));
        let mut pages = BTreeMap::from([(("20".into(), 0), page(vec![], 0, None))]);
        for i in 10..19 {
            pages.insert(
                (i.to_string(), 0),
                page(
                    vec![entry(&(i + 1).to_string(), &i.to_string(), "nested", true)],
                    1,
                    None,
                ),
            );
        }
        assert!(matches!(
            scan_with(
                Reader(Mutex::new(pages)),
                &FileId::new("10").unwrap(),
                &FileId::new("20").unwrap()
            )
            .await,
            Err(ScanError::WorkLimit)
        ));
    }
}
