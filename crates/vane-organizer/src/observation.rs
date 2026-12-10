//! Complete organizer observations and recovery-world construction.
//! Infrastructure supplies pages; this domain owns completeness and traversal.
use crate::{
    ExecutionFact, ExecutionJournal, ExecutionWorld, InputEntry, MAX_DEPTH, MAX_ENTRIES,
    OrganizerError, OrganizerPlan,
};
use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    error::Error,
};
use vane_cloud::driver::{FileEntry, ListPage};
use vane_core::ids::FileId;

pub const OBSERVATION_PAGE_SIZE: u64 = 200;
const MAX_OBSERVATION_PAGES: usize = 512;

/// Account-scoped reading through shared cloud resources. No database, HTTP
/// client, credentials or quota state are passed into the organizer domain.
#[async_trait::async_trait]
pub trait DirectoryReader: Send + Sync {
    type Error: Error + Send + Sync + 'static;
    async fn list(&self, id: &FileId, offset: u64, limit: u64) -> Result<ListPage, Self::Error>;
}

#[derive(Debug, thiserror::Error)]
pub enum ObservationError<E: Error + 'static> {
    #[error(transparent)]
    Upstream(E),
    #[error("organizer scan is incomplete or changed during pagination")]
    Incomplete,
    #[error("organizer scan exceeds its work limit")]
    WorkLimit,
}

#[derive(Debug, thiserror::Error)]
pub enum ObservationWorldError<E: Error + 'static> {
    #[error("organizer observation binding changed")]
    BindingChanged,
    #[error(transparent)]
    Scan(#[from] ObservationError<E>),
    #[error(transparent)]
    Domain(#[from] OrganizerError),
}

/// One pagination, identity and entry budget for an entire observation.
/// Fields cannot be restored or reset by an infrastructure adapter.
pub struct CompleteScan<R> {
    reader: R,
    pages: usize,
    entries: usize,
    ids: HashSet<String>,
}

impl<R: DirectoryReader> CompleteScan<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            pages: 0,
            entries: 0,
            ids: HashSet::new(),
        }
    }
    pub async fn list(
        &mut self,
        id: &FileId,
    ) -> Result<Vec<FileEntry>, ObservationError<R::Error>> {
        let mut offset = 0;
        let mut total = None;
        let mut result = Vec::new();
        loop {
            self.pages += 1;
            if self.pages > MAX_OBSERVATION_PAGES {
                return Err(ObservationError::WorkLimit);
            }
            let page = self
                .reader
                .list(id, offset, OBSERVATION_PAGE_SIZE)
                .await
                .map_err(ObservationError::Upstream)?;
            // A preview can reserve destructive actions later, so unlike a display
            // browser it refuses filtered/missing rows and unstable pagination.
            let count = page.total_count.ok_or(ObservationError::Incomplete)?;
            if total.is_some_and(|old| old != count)
                || page.entries.len() > OBSERVATION_PAGE_SIZE as usize
            {
                return Err(ObservationError::Incomplete);
            }
            total = Some(count);
            self.entries += page.entries.len();
            if self.entries > MAX_ENTRIES || count > MAX_ENTRIES as u64 {
                return Err(ObservationError::WorkLimit);
            }
            for entry in &page.entries {
                if entry.parent_id != *id || !self.ids.insert(entry.file_id.to_string()) {
                    return Err(ObservationError::Incomplete);
                }
            }
            let next = offset + page.entries.len() as u64;
            result.extend(page.entries);
            match page.next_offset {
                Some(n) if n == next && n > offset => {
                    offset = n;
                }
                Some(_) => return Err(ObservationError::Incomplete),
                None if result.len() as u64 == count => return Ok(result),
                None => return Err(ObservationError::Incomplete),
            }
        }
    }
    /// Observe the destination and inbox as one complete, bounded preview.
    pub async fn preview(
        &mut self,
        source: &FileId,
        target: &FileId,
    ) -> Result<(Vec<InputEntry>, Vec<String>), ObservationError<R::Error>> {
        // The same work budget covers destination collision detection and inbox traversal.
        let target_names = self
            .list(target)
            .await?
            .into_iter()
            .map(|e| e.name)
            .collect();
        let mut queue = VecDeque::from([(source.clone(), String::new(), 0usize)]);
        let mut inputs = Vec::new();
        while let Some((id, path, depth)) = queue.pop_front() {
            for entry in self.list(&id).await? {
                if entry.file_id == *source || entry.file_id == *target {
                    return Err(ObservationError::Incomplete);
                }
                let relative = if path.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{path}/{}", entry.name)
                };
                if entry.is_dir {
                    if depth >= MAX_DEPTH {
                        return Err(ObservationError::WorkLimit);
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
                        .map_err(|_| ObservationError::Incomplete)?,
                });
            }
        }
        Ok((inputs, target_names))
    }

    /// Follow known directories only after observing their exact identity at
    /// the expected parent. Existing archive subtrees are not traversed.
    pub async fn world(
        &mut self,
        plan: &OrganizerPlan,
        journal: Option<&ExecutionJournal>,
        after: bool,
    ) -> Result<ExecutionWorld, ObservationWorldError<R::Error>> {
        self.world_with(plan, journal, after, None).await
    }

    pub async fn review_world(
        &mut self,
        plan: &OrganizerPlan,
        subject: &crate::ReviewSubject,
    ) -> Result<ExecutionWorld, ObservationWorldError<R::Error>> {
        self.world_with(
            plan,
            Some(subject.journal()),
            subject.after(),
            Some(subject),
        )
        .await
    }

    async fn world_with(
        &mut self,
        plan: &OrganizerPlan,
        journal: Option<&ExecutionJournal>,
        after: bool,
        review_subject: Option<&crate::ReviewSubject>,
    ) -> Result<ExecutionWorld, ObservationWorldError<R::Error>> {
        let b = plan
            .snapshot()
            .binding
            .as_ref()
            .ok_or(ObservationWorldError::BindingChanged)?;
        if journal.is_some_and(|j| {
            j.snapshot().plan_hash != plan.hash() || j.snapshot().rule_id != b.rule_id
        }) {
            return Err(ObservationWorldError::BindingChanged);
        }
        let expected = match journal {
            Some(j) => j.expected(after)?,
            None => plan
                .snapshot()
                .entries
                .iter()
                .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
                .collect(),
        };
        let inbox_dirs: BTreeSet<_> = plan
            .snapshot()
            .entries
            .iter()
            .filter(|e| e.is_dir)
            .map(|e| e.file_id.as_str())
            .collect();
        let owned_dirs: BTreeSet<_> = journal
            .into_iter()
            .flat_map(|j| {
                j.snapshot()
                    .steps
                    .iter()
                    .filter_map(|s| s.created_id.as_deref())
            })
            .collect();
        let mut queue = VecDeque::from([b.source_dir_id.clone(), b.target_dir_id.clone()]);
        let mut actual = ExecutionWorld::new();
        while let Some(parent) = queue.pop_front() {
            let id = FileId::new(&parent).map_err(|_| ObservationWorldError::BindingChanged)?;
            let rows = self.list(&id).await?;
            for entry in rows {
                let (id, f) = observed_execution_fact(entry)?;
                if id == b.source_dir_id || id == b.target_dir_id {
                    return Err(ObservationError::Incomplete.into());
                }
                if f.is_dir
                    && (parent != b.target_dir_id
                        || inbox_dirs.contains(id.as_str())
                        || owned_dirs.contains(id.as_str()))
                {
                    let known = expected
                        .get(&id)
                        .ok_or(OrganizerError::ExecutionFactsChanged)?;
                    let matches = match review_subject {
                        Some(subject) => subject.directory_matches(&id, known, &f),
                        None => known.is_dir && f.valid() && known.matches(&f, false),
                    };
                    if !matches {
                        return Err(OrganizerError::ExecutionFactsChanged.into());
                    }
                    queue.push_back(id.clone());
                }
                if actual.insert(id, f).is_some() {
                    return Err(ObservationError::Incomplete.into());
                }
            }
        }
        Ok(actual)
    }
}

pub fn observed_execution_fact(e: FileEntry) -> Result<(String, ExecutionFact), OrganizerError> {
    Ok((
        e.file_id.to_string(),
        ExecutionFact {
            parent_id: e.parent_id.to_string(),
            name: e.name,
            is_dir: e.is_dir,
            size_bytes: e.size_bytes.to_string(),
            sha1: e.sha1.map(|s| s.to_string()),
            mtime: e
                .mtime
                .map(|t| t.format(&time::format_description::well_known::Rfc3339))
                .transpose()
                .map_err(|_| OrganizerError::Encoding)?,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, sync::Mutex};

    #[derive(Debug, thiserror::Error)]
    #[error("offline directory unavailable")]
    struct ReadError;
    type ScanError = ObservationError<ReadError>;
    async fn scan_with(
        reader: impl DirectoryReader<Error = ReadError>,
        source: &FileId,
        target: &FileId,
    ) -> Result<(Vec<InputEntry>, Vec<String>), ScanError> {
        CompleteScan::new(reader).preview(source, target).await
    }
    struct Reader(Mutex<BTreeMap<(String, u64), ListPage>>);
    #[async_trait::async_trait]
    impl DirectoryReader for Reader {
        type Error = ReadError;
        async fn list(&self, id: &FileId, offset: u64, _limit: u64) -> Result<ListPage, ReadError> {
            self.0
                .lock()
                .unwrap()
                .remove(&(id.to_string(), offset))
                .ok_or(ReadError)
        }
    }
    fn entry(id: &str, parent: &str, name: &str, dir: bool) -> FileEntry {
        FileEntry {
            file_id: FileId::new(id).unwrap(),
            parent_id: FileId::new(parent).unwrap(),
            name: name.into(),
            is_dir: dir,
            size_bytes: if dir { 0 } else { 9007199254740993 },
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

    fn world_plan(nested: bool) -> OrganizerPlan {
        let parent = if nested { "30" } else { "10" };
        let mut inputs = Vec::new();
        if nested {
            inputs.push(InputEntry {
                file_id: "30".into(),
                parent_id: "10".into(),
                name: "ABP-123".into(),
                relative_path: "ABP-123".into(),
                is_dir: true,
                size_bytes: "0".into(),
                sha1: None,
                mtime: None,
            });
        }
        inputs.push(InputEntry {
            file_id: "40".into(),
            parent_id: parent.into(),
            name: "ABP-123.mp4".into(),
            relative_path: if nested {
                "ABP-123/ABP-123.mp4".into()
            } else {
                "ABP-123.mp4".into()
            },
            is_dir: false,
            size_bytes: "9007199254740993".into(),
            sha1: Some("a".repeat(40)),
            mtime: None,
        });
        crate::OrganizerEngine::new(Default::default())
            .unwrap()
            .plan(
                inputs,
                vec!["Existing".into()],
                Some(crate::PlanBinding {
                    rule_id: uuid::Uuid::now_v7().to_string(),
                    rule_hash: "a".repeat(64),
                    account_id: uuid::Uuid::now_v7().to_string(),
                    source_dir_id: "10".into(),
                    target_dir_id: "20".into(),
                    trash_dir_id: None,
                }),
            )
            .unwrap()
    }

    fn video(parent: &str) -> FileEntry {
        let mut file = entry("40", parent, "ABP-123.mp4", false);
        file.sha1 = Some(vane_core::ids::Sha1Hex::new(&"a".repeat(40)).unwrap());
        file
    }

    #[tokio::test]
    async fn page_budget_covers_the_whole_world_even_with_empty_directories() {
        let pages = (1000..=1512)
            .map(|i| ((i.to_string(), 0), page(vec![], 0, None)))
            .collect();
        let mut scan = CompleteScan::new(Reader(Mutex::new(pages)));
        for i in 1000..1512 {
            assert!(
                scan.list(&FileId::new(&i.to_string()).unwrap())
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(matches!(
            scan.list(&FileId::new("1512").unwrap()).await,
            Err(ObservationError::WorkLimit)
        ));
        assert!(
            scan.reader
                .0
                .lock()
                .unwrap()
                .contains_key(&("1512".into(), 0)),
            "work limit must precede the next read"
        );
    }

    #[tokio::test]
    async fn unavailable_pages_retain_the_readers_typed_error() {
        let result = CompleteScan::new(reader(vec![]))
            .list(&FileId::new("10").unwrap())
            .await;
        assert!(matches!(result, Err(ObservationError::Upstream(ReadError))));
    }

    #[tokio::test]
    async fn world_reads_known_nested_directories_and_never_follows_existing_archives() {
        let plan = world_plan(true);
        let mut scan = CompleteScan::new(reader(vec![
            (
                "10",
                0,
                page(vec![entry("30", "10", "ABP-123", true)], 1, None),
            ),
            (
                "20",
                0,
                page(vec![entry("90", "20", "Existing", true)], 1, None),
            ),
            ("30", 0, page(vec![video("30")], 1, None)),
            (
                "90",
                0,
                page(vec![entry("99", "90", "unrelated.mp4", false)], 1, None),
            ),
        ]));
        let world = scan.world(&plan, None, false).await.unwrap();
        assert_eq!(world.len(), 3);
        assert_eq!(world["40"].size_bytes, "9007199254740993");
        assert!(
            scan.reader
                .0
                .lock()
                .unwrap()
                .contains_key(&("90".into(), 0))
        );

        let mut changed = CompleteScan::new(reader(vec![
            (
                "10",
                0,
                page(vec![entry("30", "10", "replaced", true)], 1, None),
            ),
            ("30", 0, page(vec![video("30")], 1, None)),
        ]));
        assert!(matches!(
            changed.world(&plan, None, false).await,
            Err(ObservationWorldError::Domain(
                OrganizerError::ExecutionFactsChanged
            ))
        ));
        assert!(
            changed
                .reader
                .0
                .lock()
                .unwrap()
                .contains_key(&("30".into(), 0)),
            "changed identity cannot authorize child reading"
        );
    }

    #[tokio::test]
    async fn a_journal_from_another_plan_cannot_authorize_any_observation() {
        let plan = world_plan(false);
        let baseline = CompleteScan::new(reader(vec![
            ("10", 0, page(vec![video("10")], 1, None)),
            (
                "20",
                0,
                page(vec![entry("90", "20", "Existing", true)], 1, None),
            ),
        ]))
        .world(&plan, None, false)
        .await
        .unwrap();
        let selected = plan
            .items()
            .iter()
            .filter(|i| i.status() == crate::ItemStatus::Ready)
            .map(|i| i.item_id().to_owned())
            .collect();
        let journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            selected,
            baseline,
        )
        .unwrap();
        let foreign = world_plan(false);
        let mut scan = CompleteScan::new(reader(vec![]));
        assert!(matches!(
            scan.world(&foreign, Some(&journal), false).await,
            Err(ObservationWorldError::BindingChanged)
        ));
        assert_eq!(scan.pages, 0, "a foreign journal must fail before reading");
    }

    #[tokio::test]
    async fn persisted_directory_receipt_authorizes_only_its_exact_after_identity() {
        let plan = world_plan(false);
        let baseline = CompleteScan::new(reader(vec![
            ("10", 0, page(vec![video("10")], 1, None)),
            (
                "20",
                0,
                page(vec![entry("90", "20", "Existing", true)], 1, None),
            ),
        ]))
        .world(&plan, None, false)
        .await
        .unwrap();
        let selected = plan
            .items()
            .iter()
            .filter(|item| item.status() == crate::ItemStatus::Ready)
            .map(|item| item.item_id().to_owned())
            .collect();
        let mut journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            selected,
            baseline.clone(),
        )
        .unwrap();
        journal.start(&baseline).unwrap();
        let name = match journal.current().unwrap() {
            crate::ExecutionCommand::CreateDirectory { name, .. } => name.clone(),
            _ => panic!("fixture must begin with mkdir"),
        };
        journal.dispatch().unwrap();
        journal.receipt(Some("80".into())).unwrap();
        for changed in [false, true] {
            let mut scan = CompleteScan::new(reader(vec![
                ("10", 0, page(vec![video("10")], 1, None)),
                (
                    "20",
                    0,
                    page(
                        vec![
                            entry("90", "20", "Existing", true),
                            entry("80", "20", if changed { "wrong" } else { &name }, true),
                        ],
                        2,
                        None,
                    ),
                ),
                ("80", 0, page(vec![], 0, None)),
            ]));
            let result = scan.world(&plan, Some(&journal), true).await;
            if changed {
                assert!(matches!(
                    result,
                    Err(ObservationWorldError::Domain(
                        OrganizerError::ExecutionFactsChanged
                    ))
                ));
                assert!(
                    scan.reader
                        .0
                        .lock()
                        .unwrap()
                        .contains_key(&("80".into(), 0))
                );
            } else {
                assert_eq!(result.unwrap(), journal.expected(true).unwrap());
                assert!(
                    !scan
                        .reader
                        .0
                        .lock()
                        .unwrap()
                        .contains_key(&("80".into(), 0))
                );
            }
        }
    }

    fn unknown_directory(plan: &OrganizerPlan, receipt: bool) -> ExecutionJournal {
        let baseline = plan
            .snapshot()
            .entries
            .iter()
            .map(|entry| (entry.file_id.clone(), ExecutionFact::from_input(entry)))
            .chain([(
                String::from("90"),
                ExecutionFact {
                    parent_id: "20".into(),
                    name: "Existing".into(),
                    is_dir: true,
                    size_bytes: "0".into(),
                    sha1: None,
                    mtime: None,
                },
            )])
            .collect();
        let selected = plan
            .items()
            .iter()
            .filter(|i| i.status() == crate::ItemStatus::Ready)
            .map(|i| i.item_id().into())
            .collect();
        let mut journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            plan,
            selected,
            baseline,
        )
        .unwrap();
        journal.start(&journal.expected(false).unwrap()).unwrap();
        journal.dispatch().unwrap();
        if receipt {
            journal.receipt(Some("80".into())).unwrap();
        }
        journal
    }

    #[tokio::test]
    async fn contents_scan_reads_identified_candidate_and_original_files_without_expanding_scope() {
        for receipt in [false, true] {
            let plan = world_plan(true);
            let journal = unknown_directory(&plan, receipt);
            let directory = (!receipt).then_some("80");
            let subject = crate::ExecutionReview::qualify_options(
                &journal,
                crate::ReviewOptions {
                    mode: crate::ReviewMode::CurrentDirectoryContents,
                    directory,
                },
            )
            .unwrap();
            let expected = subject.journal().expected(true).unwrap();
            let candidate = entry("80", "20", &expected["80"].name, true);
            let mut child = video("80");
            child.mtime = Some(time::OffsetDateTime::UNIX_EPOCH);
            let mut scan = CompleteScan::new(reader(vec![
                (
                    "10",
                    0,
                    page(vec![entry("30", "10", "ABP-123", true)], 1, None),
                ),
                ("30", 0, page(vec![], 0, None)),
                (
                    "20",
                    0,
                    page(
                        vec![entry("90", "20", "Existing", true), candidate],
                        2,
                        None,
                    ),
                ),
                ("80", 0, page(vec![child], 1, None)),
                (
                    "90",
                    0,
                    page(vec![entry("99", "90", "foreign.mp4", false)], 1, None),
                ),
            ]));
            let world = scan.review_world(&plan, &subject).await.unwrap();
            let at = time::OffsetDateTime::UNIX_EPOCH;
            let review = crate::ExecutionReview::observe_current_directory_contents(
                &journal,
                crate::enums::OrganizerExecutionEnvironment::Open115,
                4,
                crate::ObservedWorld::new(world, at, at).unwrap(),
                directory,
            )
            .unwrap();
            assert_eq!(review.snapshot().files.as_ref().unwrap()[0].id, "40");
            let unread = scan.reader.0.lock().unwrap();
            assert!(unread.contains_key(&("90".into(), 0)));
            assert!(!unread.contains_key(&("80".into(), 0)));
        }
    }

    #[tokio::test]
    async fn contents_scan_rejects_wrong_candidate_nested_children_and_incomplete_pages() {
        let plan = world_plan(false);
        let journal = unknown_directory(&plan, false);
        let subject = crate::ExecutionReview::qualify_options(
            &journal,
            crate::ReviewOptions {
                mode: crate::ReviewMode::CurrentDirectoryContents,
                directory: Some("80"),
            },
        )
        .unwrap();
        let name = subject.journal().expected(true).unwrap()["80"].name.clone();
        for change in 0..4 {
            let candidate = entry(
                "80",
                "20",
                if change == 0 { "Changed" } else { &name },
                true,
            );
            let children = if change == 1 {
                vec![entry("99", "80", "nested", true)]
            } else {
                vec![video("80")]
            };
            let mut scan = CompleteScan::new(reader(vec![
                ("10", 0, page(vec![], 0, None)),
                (
                    "20",
                    0,
                    page(
                        vec![entry("90", "20", "Existing", true), candidate],
                        2,
                        None,
                    ),
                ),
                (
                    "80",
                    0,
                    page(
                        children,
                        if change == 2 { 2 } else { 1 },
                        if change == 2 { Some(1) } else { None },
                    ),
                ),
                (
                    "99",
                    0,
                    page(vec![entry("98", "99", "foreign.mp4", false)], 1, None),
                ),
            ]));
            if change == 3 {
                let rows = scan
                    .reader
                    .0
                    .lock()
                    .unwrap()
                    .get_mut(&("80".into(), 0))
                    .unwrap()
                    .entries
                    .clone();
                let mut foreign = rows[0].clone();
                foreign.file_id = FileId::new("99").unwrap();
                scan.reader
                    .0
                    .lock()
                    .unwrap()
                    .insert(("80".into(), 0), page(vec![foreign], 1, None));
                let world = scan.review_world(&plan, &subject).await.unwrap();
                let at = time::OffsetDateTime::UNIX_EPOCH;
                assert!(
                    crate::ExecutionReview::observe_current_directory_contents(
                        &journal,
                        crate::enums::OrganizerExecutionEnvironment::Open115,
                        4,
                        crate::ObservedWorld::new(world, at, at).unwrap(),
                        Some("80")
                    )
                    .is_err()
                );
            } else {
                assert!(scan.review_world(&plan, &subject).await.is_err());
            }
            let unread = scan.reader.0.lock().unwrap();
            assert!(unread.contains_key(&("99".into(), 0)));
            if change == 0 {
                assert!(unread.contains_key(&("80".into(), 0)));
            }
        }
    }

    #[tokio::test]
    async fn current_directory_scan_checks_parent_before_reading_candidate_and_skips_existing_archives()
     {
        for receipt in [false, true] {
            let plan = world_plan(false);
            let journal = unknown_directory(&plan, receipt);
            let options = crate::ReviewOptions {
                mode: crate::ReviewMode::CurrentDirectory,
                directory: (!receipt).then_some("80"),
            };
            let subject = crate::ExecutionReview::qualify_options(&journal, options).unwrap();
            let mut scan = CompleteScan::new(reader(vec![
                ("10", 0, page(vec![video("10")], 1, None)),
                (
                    "20",
                    0,
                    page(
                        vec![
                            entry("90", "20", "Existing", true),
                            entry("80", "20", "Reviewed name", true),
                        ],
                        2,
                        None,
                    ),
                ),
                ("80", 0, page(vec![], 0, None)),
                (
                    "90",
                    0,
                    page(vec![entry("99", "90", "foreign.mp4", false)], 1, None),
                ),
            ]));
            let world = scan.review_world(&plan, &subject).await.unwrap();
            let at = time::OffsetDateTime::UNIX_EPOCH;
            assert!(
                crate::ExecutionReview::observe_current_directory(
                    &journal,
                    crate::enums::OrganizerExecutionEnvironment::Open115,
                    4,
                    crate::ObservedWorld::new(world, at, at).unwrap(),
                    options.directory
                )
                .is_ok()
            );
            let unread = scan.reader.0.lock().unwrap();
            assert!(unread.contains_key(&("90".into(), 0)));
            assert!(!unread.contains_key(&("80".into(), 0)));
        }
    }

    #[tokio::test]
    async fn current_directory_scan_never_follows_wrong_identity_or_cross_root_candidates() {
        let plan = world_plan(false);
        let journal = unknown_directory(&plan, false);
        let options = crate::ReviewOptions {
            mode: crate::ReviewMode::CurrentDirectory,
            directory: Some("80"),
        };
        assert!(
            crate::ExecutionReview::qualify_options(
                &journal,
                crate::ReviewOptions {
                    directory: Some("90"),
                    ..options
                }
            )
            .is_err()
        );
        let subject = crate::ExecutionReview::qualify_options(&journal, options).unwrap();
        for change in 0..7 {
            let mut candidate = entry("80", "20", "Reviewed name", true);
            match change {
                0 => candidate.parent_id = FileId::new("10").unwrap(),
                1 => candidate.name = "../invalid".into(),
                2 => candidate.size_bytes = 1,
                3 => candidate.sha1 = Some(vane_core::ids::Sha1Hex::new(&"b".repeat(40)).unwrap()),
                4 => candidate.is_dir = false,
                _ => {}
            }
            let mut inbox = vec![video("10")];
            let mut target = vec![entry("90", "20", "Existing", true)];
            if change == 0 {
                inbox.push(candidate);
            } else if change != 5 {
                target.push(candidate);
            }
            let children = if change == 6 {
                vec![entry("99", "80", "foreign.mp4", false)]
            } else {
                vec![]
            };
            let mut scan = CompleteScan::new(reader(vec![
                ("10", 0, page(inbox.clone(), inbox.len() as u64, None)),
                ("20", 0, page(target.clone(), target.len() as u64, None)),
                ("80", 0, page(children.clone(), children.len() as u64, None)),
                ("90", 0, page(vec![], 0, None)),
            ]));
            let result = scan.review_world(&plan, &subject).await;
            if let Ok(world) = result {
                let at = time::OffsetDateTime::UNIX_EPOCH;
                assert!(
                    crate::ExecutionReview::observe_current_directory(
                        &journal,
                        crate::enums::OrganizerExecutionEnvironment::Open115,
                        4,
                        crate::ObservedWorld::new(world, at, at).unwrap(),
                        Some("80")
                    )
                    .is_err()
                );
            }
            let unread = scan.reader.0.lock().unwrap();
            assert!(unread.contains_key(&("90".into(), 0)));
            assert_eq!(
                unread.contains_key(&("80".into(), 0)),
                change != 6,
                "{change}"
            );
        }
    }
    fn world_reader(world: &ExecutionWorld) -> Reader {
        let mut rows: BTreeMap<String, Vec<FileEntry>> = BTreeMap::from([
            ("10".into(), vec![]),
            ("20".into(), vec![]),
            ("90".into(), vec![]),
        ]);
        for (id, f) in world {
            if f.is_dir {
                rows.entry(id.clone()).or_default();
            }
            let mut e = entry(id, &f.parent_id, &f.name, f.is_dir);
            e.size_bytes = f.size_bytes.parse().unwrap();
            e.sha1 = f
                .sha1
                .as_ref()
                .map(|s| vane_core::ids::Sha1Hex::new(s).unwrap());
            rows.entry(f.parent_id.clone()).or_default().push(e);
        }
        Reader(Mutex::new(
            rows.into_iter()
                .map(|(id, rows)| ((id, 0), page(rows.clone(), rows.len() as u64, None)))
                .collect(),
        ))
    }

    #[tokio::test]
    async fn directory_location_scan_uses_original_parents_and_verified_identity_before_candidate_reads()
     {
        let original = world_plan(true);
        let mut entries = original.snapshot().entries.clone();
        let mut extra = entries.iter().find(|e| !e.is_dir).unwrap().clone();
        extra.file_id = "41".into();
        extra.parent_id = "10".into();
        extra.name = "XYZ-456.mp4".into();
        extra.relative_path = extra.name.clone();
        entries.push(extra);
        let plan = crate::OrganizerEngine::new(original.snapshot().config.clone())
            .unwrap()
            .plan(
                entries,
                vec!["Existing".into()],
                original.snapshot().binding.clone(),
            )
            .unwrap();
        for prefix in [false, true] {
            for receipt in [false, true] {
                let mut journal = unknown_directory(&plan, if prefix { true } else { receipt });
                let candidate = if prefix {
                    journal
                        .observe_after(&journal.expected(true).unwrap())
                        .unwrap();
                    while !matches!(
                        journal.current(),
                        Some(crate::ExecutionCommand::CreateDirectory { .. })
                    ) {
                        journal.dispatch().unwrap();
                        journal.receipt(None).unwrap();
                        journal
                            .observe_after(&journal.expected(true).unwrap())
                            .unwrap();
                    }
                    journal.dispatch().unwrap();
                    if receipt {
                        journal.receipt(Some("81".into())).unwrap();
                    }
                    "81"
                } else {
                    "80"
                };
                let options = crate::ReviewOptions {
                    mode: crate::ReviewMode::CurrentDirectoryLocation,
                    directory: (!receipt).then_some(candidate),
                };
                let subject = crate::ExecutionReview::qualify_options(&journal, options).unwrap();
                for parent in ["10", "20", "30", "80", "90", "999"] {
                    let mut world = subject.journal().expected(true).unwrap();
                    let f = world.get_mut(candidate).unwrap();
                    f.parent_id = parent.into();
                    f.name = "Current empty directory".into();
                    let mut scan = CompleteScan::new(world_reader(&world));
                    let observed = scan.review_world(&plan, &subject).await;
                    let allowed =
                        matches!(parent, "10" | "20" | "30") || (prefix && parent == "80");
                    let checked = observed.ok().and_then(|w| {
                        let at = time::OffsetDateTime::UNIX_EPOCH;
                        crate::ExecutionReview::observe_current_directory_location(
                            &journal,
                            crate::enums::OrganizerExecutionEnvironment::Open115,
                            4,
                            crate::ObservedWorld::new(w, at, at).unwrap(),
                            options.directory,
                        )
                        .ok()
                    });
                    assert_eq!(checked.is_some(), allowed, "{prefix}/{receipt}/{parent}");
                    let unread = scan.reader.0.lock().unwrap();
                    assert!(
                        unread.contains_key(&("90".into(), 0)),
                        "existing archive remains unread"
                    );
                    assert_eq!(
                        !unread.contains_key(&(candidate.into(), 0)),
                        allowed,
                        "candidate must first be found within the authorized parent scope"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn directory_location_scan_rejects_changed_parent_identity_and_incomplete_empty_candidates()
     {
        let plan = world_plan(true);
        let journal = unknown_directory(&plan, false);
        let options = crate::ReviewOptions {
            mode: crate::ReviewMode::CurrentDirectoryLocation,
            directory: Some("80"),
        };
        let subject = crate::ExecutionReview::qualify_options(&journal, options).unwrap();
        let mut world = subject.journal().expected(true).unwrap();
        world.get_mut("80").unwrap().parent_id = "30".into();
        for change in 0..7 {
            let mut bad = world.clone();
            match change {
                0 => bad.get_mut("30").unwrap().name = "replacement".into(),
                1 => bad.get_mut("80").unwrap().is_dir = false,
                2 => bad.get_mut("80").unwrap().size_bytes = "1".into(),
                3 => bad.get_mut("80").unwrap().sha1 = Some("b".repeat(40)),
                4 => {
                    let mut extra = bad["40"].clone();
                    extra.parent_id = "80".into();
                    bad.insert("99".into(), extra);
                }
                _ => {}
            }
            let mut scan = CompleteScan::new(world_reader(&bad));
            scan.reader
                .0
                .lock()
                .unwrap()
                .entry(("80".into(), 0))
                .or_insert_with(|| page(vec![], 0, None));
            if change == 5 {
                scan.reader
                    .0
                    .lock()
                    .unwrap()
                    .insert(("80".into(), 0), page(vec![], 1, None));
            }
            if change == 6 {
                scan.pages = MAX_OBSERVATION_PAGES - 3;
            }
            let observed = scan.review_world(&plan, &subject).await;
            if let Ok(world) = observed {
                let at = time::OffsetDateTime::UNIX_EPOCH;
                assert!(
                    crate::ExecutionReview::observe_current_directory_location(
                        &journal,
                        crate::enums::OrganizerExecutionEnvironment::Open115,
                        4,
                        crate::ObservedWorld::new(world, at, at).unwrap(),
                        options.directory
                    )
                    .is_err()
                );
            }
            assert!(
                scan.reader
                    .0
                    .lock()
                    .unwrap()
                    .contains_key(&("90".into(), 0))
            );
            if [0, 1, 2, 3, 6].contains(&change) {
                assert!(
                    scan.reader
                        .0
                        .lock()
                        .unwrap()
                        .contains_key(&("80".into(), 0)),
                    "{change}"
                );
            }
        }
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
