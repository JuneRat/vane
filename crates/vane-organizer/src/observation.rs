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
    selection: Option<BTreeSet<String>>,
    protected: BTreeSet<String>,
    baseline: Option<ExecutionWorld>,
}

impl<R: DirectoryReader> CompleteScan<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            pages: 0,
            entries: 0,
            ids: HashSet::new(),
            selection: None,
            protected: BTreeSet::new(),
            baseline: None,
        }
    }
    /// Capture the execution facts from the same bounded pages as a confirmation
    /// preview. Only the admission caller holding the execution locks uses this.
    pub fn capture_baseline(&mut self) {
        self.baseline = Some(ExecutionWorld::new());
    }

    pub fn into_baseline(self) -> Option<ExecutionWorld> {
        self.baseline
    }

    /// Restrict recursion to explicitly selected direct children. A missing ID
    /// invalidates the entire preview instead of silently reducing its scope.
    pub fn select(&mut self, ids: &[String]) -> Result<(), ObservationError<R::Error>> {
        let selected: BTreeSet<_> = ids.iter().cloned().collect();
        if ids.is_empty()
            || ids.len() > 200
            || selected.len() != ids.len()
            || ids
                .iter()
                .any(|s| !crate::config::canonical_id(s) || s == "0")
        {
            return Err(ObservationError::Incomplete);
        }
        self.selection = Some(selected);
        Ok(())
    }

    pub async fn list(
        &mut self,
        id: &FileId,
    ) -> Result<Vec<FileEntry>, ObservationError<R::Error>> {
        Ok(self
            .list_pages(id)
            .await?
            .into_values()
            .flat_map(|page| page.entries)
            .collect())
    }

    pub async fn inventory(
        &mut self,
        id: &FileId,
    ) -> Result<BTreeSet<String>, ObservationError<R::Error>> {
        let pages = self.bounded_pages(id, super::MAX_PROTECTED).await?;
        Ok(pages
            .into_values()
            .flat_map(|p| p.entries)
            .map(|e| e.file_id.to_string())
            .collect())
    }

    /// Keep provider offsets for consumption by a checkpointed listing.
    pub async fn list_pages(
        &mut self,
        id: &FileId,
    ) -> Result<std::collections::BTreeMap<u64, ListPage>, ObservationError<R::Error>> {
        self.bounded_pages(id, MAX_ENTRIES).await
    }
    async fn bounded_pages(
        &mut self,
        id: &FileId,
        limit: usize,
    ) -> Result<std::collections::BTreeMap<u64, ListPage>, ObservationError<R::Error>> {
        let mut offset = 0;
        let mut total = None;
        let mut result = std::collections::BTreeMap::new();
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
            if self.entries > MAX_ENTRIES || count > limit as u64 {
                return Err(ObservationError::WorkLimit);
            }
            for entry in &page.entries {
                if entry.parent_id != *id || !self.ids.insert(entry.file_id.to_string()) {
                    return Err(ObservationError::Incomplete);
                }
                if let Some(world) = &mut self.baseline {
                    let (id, fact) = observed_execution_fact(entry.clone())
                        .map_err(|_| ObservationError::Incomplete)?;
                    world.insert(id, fact);
                }
            }
            let next = offset + page.entries.len() as u64;
            let next_offset = page.next_offset;
            result.insert(offset, page);
            match next_offset {
                Some(n) if n == next && n > offset => {
                    offset = n;
                }
                Some(_) => return Err(ObservationError::Incomplete),
                None if next == count => return Ok(result),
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
        let (entries, target_names, _) = self.preview_with_trash(source, target, None).await?;
        Ok((entries, target_names))
    }

    /// Observe destination, optional trash root, and inbox under one shared work budget.
    pub async fn preview_with_trash(
        &mut self,
        source: &FileId,
        target: &FileId,
        trash: Option<&FileId>,
    ) -> Result<(Vec<InputEntry>, Vec<String>, Vec<String>), ObservationError<R::Error>> {
        self.preview_for_rule(source, target, trash, false).await
    }

    /// Observe destination (selectively inspecting matched show directories when
    /// `merge_existing_folders` is enabled), optional trash root, and inbox under one work budget.
    pub async fn preview_for_engine(
        &mut self,
        source: &FileId,
        target: &FileId,
        trash: Option<&FileId>,
        engine: &crate::OrganizerEngine,
    ) -> Result<(Vec<InputEntry>, Vec<String>, Vec<String>), ObservationError<R::Error>> {
        if engine.config().rename_only {
            let mut selected = self.selection.take().ok_or(ObservationError::Incomplete)?;
            let mut entries = Vec::new();
            let mut occupied = Vec::new();
            for e in self.list(source).await? {
                if !selected.remove(e.file_id.as_str()) {
                    occupied.push(e.name);
                    continue;
                }
                if e.is_dir {
                    return Err(ObservationError::Incomplete);
                }
                let (file_id, f) =
                    observed_execution_fact(e).map_err(|_| ObservationError::Incomplete)?;
                entries.push(InputEntry {
                    file_id,
                    parent_id: f.parent_id,
                    relative_path: f.name.clone(),
                    name: f.name,
                    is_dir: f.is_dir,
                    size_bytes: f.size_bytes,
                    sha1: f.sha1,
                    mtime: f.mtime,
                });
            }
            if !selected.is_empty() {
                return Err(ObservationError::Incomplete);
            }
            return Ok((entries, occupied, vec![]));
        }
        if let Some(b) = &engine.config().inbox_baseline {
            self.protected.clone_from(&b.protected);
        }
        if !engine.config().merge_existing_folders {
            let seasons_append = engine.config().append_folder.is_some()
                && engine.config().layout == Some(crate::FolderLayout::Seasons);
            return self
                .preview_for_rule(source, target, trash, seasons_append)
                .await;
        }
        let target_entries = self.list(target).await?;
        let trash_names = match trash {
            Some(id) => self.list(id).await?.into_iter().map(|e| e.name).collect(),
            None => Vec::new(),
        };
        let inputs = self.list_inbox(source, target, trash).await?;
        let target_dir_names: Vec<String> = target_entries
            .iter()
            .filter(|e| e.is_dir)
            .map(|e| e.name.clone())
            .collect();
        let matched = engine.candidate_existing_folders(&inputs, &target_dir_names);
        let mut target_names = Vec::with_capacity(target_entries.len());
        for entry in target_entries {
            let show_name = entry.name;
            target_names.push(show_name.clone());
            if entry.is_dir && matched.contains(&show_name) {
                for child in self.list(&entry.file_id).await? {
                    if child.file_id == *source
                        || child.file_id == *target
                        || trash.is_some_and(|t| child.file_id == *t)
                    {
                        return Err(ObservationError::Incomplete);
                    }
                    let child_name = child.name;
                    target_names.push(format!("{show_name}/{child_name}"));
                    if child.is_dir && crate::config::is_season_dir(&child_name) {
                        for grandchild in self.list(&child.file_id).await? {
                            if grandchild.file_id == *source
                                || grandchild.file_id == *target
                                || trash.is_some_and(|t| grandchild.file_id == *t)
                            {
                                return Err(ObservationError::Incomplete);
                            }
                            target_names
                                .push(format!("{show_name}/{child_name}/{}", grandchild.name));
                        }
                    }
                }
            }
        }
        Ok((inputs, target_names, trash_names))
    }

    async fn list_inbox(
        &mut self,
        source: &FileId,
        target: &FileId,
        trash: Option<&FileId>,
    ) -> Result<Vec<InputEntry>, ObservationError<R::Error>> {
        let mut queue = VecDeque::from([(source.clone(), String::new(), 0usize)]);
        let mut inputs = Vec::new();
        let mut remaining = self.selection.take();
        while let Some((id, path, depth)) = queue.pop_front() {
            for entry in self.list(&id).await? {
                if self.protected.contains(entry.file_id.as_str()) {
                    if depth != 0 {
                        return Err(ObservationError::Incomplete);
                    }
                    if let Some(world) = &mut self.baseline {
                        world.remove(entry.file_id.as_str());
                    }
                    continue;
                }
                if depth == 0
                    && remaining
                        .as_mut()
                        .is_some_and(|s| !s.remove(entry.file_id.as_str()))
                {
                    continue;
                }
                if entry.file_id == *source
                    || entry.file_id == *target
                    || trash.is_some_and(|t| entry.file_id == *t)
                {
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
        if remaining.is_some_and(|s| !s.is_empty()) {
            return Err(ObservationError::Incomplete);
        }
        Ok(inputs)
    }

    /// Observe destination (including `Season XX` children when `seasons_append` is enabled),
    /// optional trash root, and inbox under one shared work budget.
    pub async fn preview_for_rule(
        &mut self,
        source: &FileId,
        target: &FileId,
        trash: Option<&FileId>,
        seasons_append: bool,
    ) -> Result<(Vec<InputEntry>, Vec<String>, Vec<String>), ObservationError<R::Error>> {
        // The same work budget covers destination/trash collision detection and inbox traversal.
        let target_entries = self.list(target).await?;
        let mut target_names = Vec::with_capacity(target_entries.len());
        for entry in target_entries {
            let name = entry.name;
            if seasons_append && entry.is_dir && crate::config::is_season_dir(&name) {
                let children = self.list(&entry.file_id).await?;
                target_names.push(name.clone());
                for child in children {
                    if child.file_id == *source
                        || child.file_id == *target
                        || trash.is_some_and(|t| child.file_id == *t)
                    {
                        return Err(ObservationError::Incomplete);
                    }
                    target_names.push(format!("{name}/{}", child.name));
                }
            } else {
                target_names.push(name);
            }
        }
        let trash_names = match trash {
            Some(id) => self.list(id).await?.into_iter().map(|e| e.name).collect(),
            None => Vec::new(),
        };
        let inputs = self.list_inbox(source, target, trash).await?;
        Ok((inputs, target_names, trash_names))
    }

    /// Follow known directories only after observing their exact identity at
    /// the expected parent. Existing archive and trash subtrees are not traversed.
    pub async fn world(
        &mut self,
        plan: &OrganizerPlan,
        journal: Option<&ExecutionJournal>,
        after: bool,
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
        if plan.snapshot().config.rename_only {
            let parent =
                FileId::new(&b.source_dir_id).map_err(|_| ObservationWorldError::BindingChanged)?;
            return Ok(self
                .list(&parent)
                .await?
                .into_iter()
                .map(observed_execution_fact)
                .collect::<Result<_, _>>()?);
        }
        let trash_root = (plan.snapshot().config.cleanup_mode
            == crate::CleanupMode::MoveToTrashDir)
            .then_some(b.trash_dir_id.as_deref())
            .flatten();
        if plan.snapshot().config.cleanup_mode == crate::CleanupMode::MoveToTrashDir
            && trash_root.is_none()
        {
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
        let selected = b.manual_source_path.as_ref().map(|_| {
            plan.snapshot()
                .entries
                .iter()
                .filter(|e| e.parent_id == b.source_dir_id)
                .map(|e| e.file_id.as_str())
                .collect::<BTreeSet<_>>()
        });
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
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum WorldScope {
            Recursive,
            TargetRoot,
            MatchedShow,
            LeafOnly,
        }
        let seasons_append = plan.snapshot().config.append_folder.is_some()
            && plan.snapshot().config.layout == Some(crate::FolderLayout::Seasons);
        let merge_existing = plan.snapshot().config.merge_existing_folders;
        let inspected_shows: BTreeSet<&str> = if merge_existing {
            plan.snapshot()
                .existing_target_names
                .iter()
                .filter_map(|name| name.split_once('/').map(|(show, _)| show))
                .collect()
        } else {
            BTreeSet::new()
        };
        let mut queue = VecDeque::from([
            (b.source_dir_id.clone(), WorldScope::Recursive),
            (b.target_dir_id.clone(), WorldScope::TargetRoot),
        ]);
        if let Some(trash) = trash_root {
            queue.push_back((trash.to_owned(), WorldScope::LeafOnly));
        }
        let mut actual = ExecutionWorld::new();
        while let Some((parent, scope)) = queue.pop_front() {
            let id = FileId::new(&parent).map_err(|_| ObservationWorldError::BindingChanged)?;
            let rows = self.list(&id).await?;
            for entry in rows {
                if parent == b.source_dir_id
                    && plan
                        .snapshot()
                        .config
                        .inbox_baseline
                        .as_ref()
                        .is_some_and(|b| b.protected.contains(entry.file_id.as_str()))
                {
                    continue;
                }
                if parent == b.source_dir_id
                    && selected
                        .as_ref()
                        .is_some_and(|s| !s.contains(entry.file_id.as_str()))
                {
                    continue;
                }
                let (id, f) = observed_execution_fact(entry)?;
                if id == b.source_dir_id || id == b.target_dir_id || trash_root == Some(id.as_str())
                {
                    return Err(ObservationError::Incomplete.into());
                }
                if f.is_dir {
                    let next = match scope {
                        WorldScope::Recursive => Some((WorldScope::Recursive, false)),
                        WorldScope::TargetRoot => {
                            if merge_existing && inspected_shows.contains(f.name.as_str()) {
                                Some((WorldScope::MatchedShow, true))
                            } else if seasons_append && crate::config::is_season_dir(&f.name) {
                                Some((WorldScope::LeafOnly, true))
                            } else if inbox_dirs.contains(id.as_str())
                                || owned_dirs.contains(id.as_str())
                            {
                                Some((WorldScope::Recursive, false))
                            } else {
                                None
                            }
                        }
                        WorldScope::MatchedShow => {
                            if owned_dirs.contains(id.as_str()) {
                                Some((WorldScope::LeafOnly, false))
                            } else if crate::config::is_season_dir(&f.name) {
                                Some((WorldScope::LeafOnly, true))
                            } else {
                                None
                            }
                        }
                        WorldScope::LeafOnly => {
                            if inbox_dirs.contains(id.as_str()) {
                                Some((WorldScope::Recursive, false))
                            } else {
                                None
                            }
                        }
                    };
                    if let Some((next_scope, baseline_discovered)) = next {
                        if journal.is_none() && baseline_discovered {
                            if !f.valid() {
                                return Err(OrganizerError::ExecutionFactsChanged.into());
                            }
                        } else {
                            let known = expected
                                .get(&id)
                                .ok_or(OrganizerError::ExecutionFactsChanged)?;
                            if !(known.is_dir && f.valid() && known.matches(&f, false)) {
                                return Err(OrganizerError::ExecutionFactsChanged.into());
                            }
                        }
                        queue.push_back((id.clone(), next_scope));
                    }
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

    #[tokio::test]
    async fn inventory_is_bounded_and_protected_subtrees_are_not_opened() {
        let source = FileId::new("10").unwrap();
        let target = FileId::new("20").unwrap();
        let mut huge = CompleteScan::new(reader(vec![("10", 0, page(vec![], 1001, Some(1)))]));
        assert!(matches!(
            huge.inventory(&source).await,
            Err(ScanError::WorkLimit)
        ));
        let mut scan = CompleteScan::new(reader(vec![
            (
                "10",
                0,
                page(
                    vec![
                        entry("30", "10", "old", true),
                        entry("31", "10", "old.mkv", false),
                        entry("32", "10", "new.mkv", false),
                    ],
                    3,
                    None,
                ),
            ),
            ("20", 0, page(vec![], 0, None)),
        ]));
        scan.capture_baseline();
        let engine = crate::OrganizerEngine::new(crate::OrganizerRuleConfig {
            auto_execute: true,
            inbox_baseline: Some(crate::InboxBaseline {
                downloading: Default::default(),
                revision: uuid::Uuid::now_v7(),
                protected: ["30".into(), "31".into()].into(),
            }),
            ..Default::default()
        })
        .unwrap();
        let (entries, _, _) = scan
            .preview_for_engine(&source, &target, None, &engine)
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].file_id, "32");
        assert_eq!(scan.into_baseline().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn manual_selection_requires_all_direct_children_and_skips_unrelated_subtrees() {
        let source = FileId::new("10").unwrap();
        let target = FileId::new("20").unwrap();
        let make = || {
            CompleteScan::new(reader(vec![
                (
                    "10",
                    0,
                    page(
                        vec![
                            entry("30", "10", "selected", true),
                            entry("31", "10", "private", true),
                        ],
                        3,
                        Some(2),
                    ),
                ),
                (
                    "10",
                    2,
                    page(vec![entry("32", "10", "film.mp4", false)], 3, None),
                ),
                (
                    "30",
                    0,
                    page(vec![entry("40", "30", "episode.mkv", false)], 1, None),
                ),
                ("20", 0, page(vec![], 0, None)),
            ]))
        };
        let mut scan = make();
        assert!(scan.select(&[]).is_err());
        assert!(scan.select(&["30".into(), "30".into()]).is_err());
        scan.select(&["30".into(), "32".into()]).unwrap();
        let (items, _) = scan.preview(&source, &target).await.unwrap();
        assert_eq!(
            items.iter().map(|e| e.file_id.as_str()).collect::<Vec<_>>(),
            ["30", "32", "40"]
        );
        let mut scan = make();
        scan.select(&["30".into(), "40".into()]).unwrap();
        assert!(matches!(
            scan.preview(&source, &target).await,
            Err(ObservationError::Incomplete)
        ));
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
                    manual_source_path: None,
                    manual_target_path: None,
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

    #[tokio::test]
    async fn world_with_move_to_trash_verifies_moved_source_dir_and_skips_unrelated_trash_trees() {
        let config = crate::OrganizerRuleConfig {
            cleanup_mode: crate::CleanupMode::MoveToTrashDir,
            ..Default::default()
        };
        let junk = InputEntry {
            file_id: "41".into(),
            parent_id: "30".into(),
            name: "readme.txt".into(),
            relative_path: "ABP-123/readme.txt".into(),
            is_dir: false,
            size_bytes: "12".into(),
            sha1: None,
            mtime: None,
        };
        let entries = vec![
            InputEntry {
                file_id: "30".into(),
                parent_id: "10".into(),
                name: "ABP-123".into(),
                relative_path: "ABP-123".into(),
                is_dir: true,
                size_bytes: "0".into(),
                sha1: None,
                mtime: None,
            },
            InputEntry {
                file_id: "40".into(),
                parent_id: "30".into(),
                name: "ABP-123.mp4".into(),
                relative_path: "ABP-123/ABP-123.mp4".into(),
                is_dir: false,
                size_bytes: "9007199254740993".into(),
                sha1: Some("a".repeat(40)),
                mtime: None,
            },
            junk,
        ];
        let plan = crate::OrganizerEngine::new(config)
            .unwrap()
            .plan_with_trash(
                entries,
                vec!["Existing".into()],
                vec!["OldTrash".into()],
                Some(crate::PlanBinding {
                    manual_source_path: None,
                    manual_target_path: None,
                    rule_id: uuid::Uuid::now_v7().to_string(),
                    rule_hash: "a".repeat(64),
                    account_id: uuid::Uuid::now_v7().to_string(),
                    source_dir_id: "10".into(),
                    target_dir_id: "20".into(),
                    trash_dir_id: Some("99".into()),
                }),
            )
            .unwrap();
        let mut junk_entry = entry("41", "30", "readme.txt", false);
        junk_entry.size_bytes = 12;
        let baseline = CompleteScan::new(reader(vec![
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
            (
                "99",
                0,
                page(vec![entry("91", "99", "OldTrash", true)], 1, None),
            ),
            (
                "30",
                0,
                page(vec![video("30"), junk_entry.clone()], 2, None),
            ),
            (
                "91",
                0,
                page(vec![entry("92", "91", "unrelated.txt", false)], 1, None),
            ),
        ]))
        .world(&plan, None, false)
        .await
        .unwrap();
        let mut journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            vec![plan.items()[0].item_id().to_owned()],
            baseline.clone(),
        )
        .unwrap();
        journal.start(&baseline).unwrap();
        // Step 0: mkdir "80"
        journal.dispatch().unwrap();
        journal.receipt(Some("80".into())).unwrap();
        let w = journal.expected(true).unwrap();
        journal.observe_after(&w).unwrap();
        // Step 1: move video "40" into "80"
        journal.dispatch().unwrap();
        journal.receipt(None).unwrap();
        let w = journal.expected(true).unwrap();
        journal.observe_after(&w).unwrap();
        // Step 2: move source dir "30" into trash "99"
        assert!(matches!(
            journal.current(),
            Some(crate::ExecutionCommand::MoveToTrash {
                file_id,
                trash_dir_id
            }) if file_id == "30" && trash_dir_id == "99"
        ));
        journal.dispatch().unwrap();
        journal.receipt(None).unwrap();
        let mut after_scan = CompleteScan::new(reader(vec![
            ("10", 0, page(vec![], 0, None)),
            (
                "20",
                0,
                page(
                    vec![
                        entry("90", "20", "Existing", true),
                        entry("80", "20", "ABP-123", true),
                    ],
                    2,
                    None,
                ),
            ),
            ("80", 0, page(vec![video("80")], 1, None)),
            (
                "99",
                0,
                page(
                    vec![
                        entry("91", "99", "OldTrash", true),
                        entry("30", "99", "ABP-123", true),
                    ],
                    2,
                    None,
                ),
            ),
            ("30", 0, page(vec![junk_entry], 1, None)),
            (
                "91",
                0,
                page(vec![entry("92", "91", "unrelated.txt", false)], 1, None),
            ),
        ]));
        let observed = after_scan.world(&plan, Some(&journal), true).await.unwrap();
        journal.observe_after(&observed).unwrap();
        assert_eq!(
            journal.snapshot().status,
            crate::enums::OrganizerExecutionStatus::Completed
        );
        // Existing unrelated trash directory "91" was never traversed.
        assert!(
            after_scan
                .reader
                .0
                .lock()
                .unwrap()
                .contains_key(&("91".into(), 0))
        );
    }

    #[tokio::test]
    async fn preview_for_rule_and_world_observe_existing_season_subdirectories_for_seasonal_append()
    {
        let mut s01e01 = entry("22", "21", "Show - S01E01.mkv", false);
        s01e01.sha1 = Some(vane_core::ids::Sha1Hex::new(&"e".repeat(40)).unwrap());
        let mut nfo = entry("23", "20", "tvshow.nfo", false);
        nfo.size_bytes = 512;
        nfo.sha1 = Some(vane_core::ids::Sha1Hex::new(&"f".repeat(40)).unwrap());
        let mut ep2 = entry("40", "10", "Show.2024.S01E02.1080p.mkv", false);
        ep2.sha1 = Some(vane_core::ids::Sha1Hex::new(&"a".repeat(40)).unwrap());
        let mut scan = CompleteScan::new(reader(vec![
            (
                "20",
                0,
                page(
                    vec![entry("21", "20", "Season 01", true), nfo.clone()],
                    2,
                    None,
                ),
            ),
            ("21", 0, page(vec![s01e01.clone()], 1, None)),
            ("10", 0, page(vec![ep2.clone()], 1, None)),
        ]));
        let (inputs, target_names, _) = scan
            .preview_for_rule(
                &FileId::new("10").unwrap(),
                &FileId::new("20").unwrap(),
                None,
                true,
            )
            .await
            .unwrap();
        assert_eq!(
            target_names,
            ["Season 01", "Season 01/Show - S01E01.mkv", "tvshow.nfo"]
        );
        let mut config: crate::OrganizerRuleConfig =
            serde_json::from_str(include_str!("../../../web/src/pages/storage/series.json"))
                .unwrap();
        config.append_folder = Some("Show (2024)".into());
        let plan = crate::OrganizerEngine::new(config)
            .unwrap()
            .plan(
                inputs,
                target_names,
                Some(crate::PlanBinding {
                    manual_source_path: None,
                    manual_target_path: None,
                    rule_id: uuid::Uuid::now_v7().to_string(),
                    rule_hash: "a".repeat(64),
                    account_id: uuid::Uuid::now_v7().to_string(),
                    source_dir_id: "10".into(),
                    target_dir_id: "20".into(),
                    trash_dir_id: None,
                }),
            )
            .unwrap();
        let mut baseline_scan = CompleteScan::new(reader(vec![
            ("10", 0, page(vec![ep2], 1, None)),
            (
                "20",
                0,
                page(vec![entry("21", "20", "Season 01", true), nfo], 2, None),
            ),
            ("21", 0, page(vec![s01e01], 1, None)),
        ]));
        let baseline = baseline_scan.world(&plan, None, false).await.unwrap();
        let journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            vec![plan.items()[0].item_id().to_owned()],
            baseline.clone(),
        )
        .unwrap();
        assert!(journal.check_before(&baseline).is_ok());
    }

    #[tokio::test]
    async fn preview_for_engine_selectively_inspects_only_matched_shows_and_skips_unrelated_library_dirs()
     {
        let mut s01e01 = entry("32", "31", "ShowA - S01E01.mkv", false);
        s01e01.sha1 = Some(vane_core::ids::Sha1Hex::new(&"e".repeat(40)).unwrap());
        let mut ep2 = entry("40", "10", "ShowA.2024.S01E02.1080p.mkv", false);
        ep2.sha1 = Some(vane_core::ids::Sha1Hex::new(&"a".repeat(40)).unwrap());
        let mut config: crate::OrganizerRuleConfig =
            serde_json::from_str(include_str!("../../../web/src/pages/storage/series.json"))
                .unwrap();
        config.merge_existing_folders = true;
        let engine = crate::OrganizerEngine::new(config).unwrap();

        let mut scan = CompleteScan::new(reader(vec![
            (
                "20",
                0,
                page(
                    vec![
                        entry("29", "20", "UnrelatedShow (2020)", true),
                        entry("30", "20", "ShowA (2024)", true),
                    ],
                    2,
                    None,
                ),
            ),
            ("10", 0, page(vec![ep2.clone()], 1, None)),
            (
                "30",
                0,
                page(vec![entry("31", "30", "Season 01", true)], 1, None),
            ),
            ("31", 0, page(vec![s01e01.clone()], 1, None)),
            (
                "29",
                0,
                page(vec![entry("99", "29", "never.mkv", false)], 1, None),
            ),
        ]));
        let (inputs, target_names, _) = scan
            .preview_for_engine(
                &FileId::new("10").unwrap(),
                &FileId::new("20").unwrap(),
                None,
                &engine,
            )
            .await
            .unwrap();
        assert!(
            scan.reader
                .0
                .lock()
                .unwrap()
                .contains_key(&("29".into(), 0))
        );
        assert_eq!(
            target_names,
            [
                "UnrelatedShow (2020)",
                "ShowA (2024)",
                "ShowA (2024)/Season 01",
                "ShowA (2024)/Season 01/ShowA - S01E01.mkv",
            ]
        );
        let plan = engine
            .plan(
                inputs,
                target_names,
                Some(crate::PlanBinding {
                    manual_source_path: None,
                    manual_target_path: None,
                    rule_id: uuid::Uuid::now_v7().to_string(),
                    rule_hash: "a".repeat(64),
                    account_id: uuid::Uuid::now_v7().to_string(),
                    source_dir_id: "10".into(),
                    target_dir_id: "20".into(),
                    trash_dir_id: None,
                }),
            )
            .unwrap();
        let mut baseline_scan = CompleteScan::new(reader(vec![
            ("10", 0, page(vec![ep2], 1, None)),
            (
                "20",
                0,
                page(
                    vec![
                        entry("29", "20", "UnrelatedShow (2020)", true),
                        entry("30", "20", "ShowA (2024)", true),
                    ],
                    2,
                    None,
                ),
            ),
            (
                "30",
                0,
                page(vec![entry("31", "30", "Season 01", true)], 1, None),
            ),
            ("31", 0, page(vec![s01e01], 1, None)),
            (
                "29",
                0,
                page(vec![entry("99", "29", "never.mkv", false)], 1, None),
            ),
        ]));
        let baseline = baseline_scan.world(&plan, None, false).await.unwrap();
        assert!(
            baseline_scan
                .reader
                .0
                .lock()
                .unwrap()
                .contains_key(&("29".into(), 0))
        );
        let journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            vec![plan.items()[0].item_id().to_owned()],
            baseline.clone(),
        )
        .unwrap();
        assert!(journal.check_before(&baseline).is_ok());
    }
}
