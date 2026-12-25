use std::collections::{BTreeMap, BTreeSet, HashSet};

use unicode_normalization::UnicodeNormalization;

use super::{
    CleanupMode, FolderLayout, InputEntry, InputItem, ItemStatus, NamingInput, OrganizerError,
    OrganizerPlan, OrganizerPreview, OrganizerRuleConfig, PipelineTarget, PlanBinding, PlanItem,
    PlanSnapshot, PlannedFile,
    config::valid_name,
    model::digest,
    pipeline::{CompiledPipeline, TraceCollector},
};

/// Validated, compiled naming rules. Uses the configured Vane video whitelist.
#[derive(Debug, Clone)]
pub struct OrganizerEngine {
    config: OrganizerRuleConfig,
    folder: CompiledPipeline,
    filename: CompiledPipeline,
    video_extensions: Vec<String>,
}

struct Parsed {
    code: String,
    stem: String,
}

impl OrganizerEngine {
    pub fn new(config: OrganizerRuleConfig) -> Result<Self, OrganizerError> {
        Self::with_video_extensions(
            config,
            &vane_core::config::DEFAULT_VIDEO_EXTS
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<Vec<_>>(),
        )
    }

    pub fn with_video_extensions(
        config: OrganizerRuleConfig,
        extensions: &[String],
    ) -> Result<Self, OrganizerError> {
        config.validate_addons()?;
        if config.rename_only
            && (config.auto_execute
                || config.cleanup_mode != CleanupMode::Keep
                || config.append_folder.is_some()
                || config.merge_existing_folders
                || config.inbox_baseline.is_some())
        {
            return Err(OrganizerError::InvalidRule(
                "原地改名不允许自动执行、归档或清理",
            ));
        }
        if let Some(b) = &config.inbox_baseline
            && (b.protected.len() > super::MAX_PROTECTED
                || b.downloading.len() > super::MAX_ENTRIES
                || b.protected
                    .iter()
                    .chain(&b.downloading)
                    .any(|id| !super::config::canonical_id(id) || id == "0"))
        {
            return Err(OrganizerError::InvalidRule("存量保护清单无效"));
        }
        if config.auto_execute
            && !matches!(
                config.cleanup_mode,
                CleanupMode::Keep | CleanupMode::MoveToTrashDir
            )
        {
            return Err(OrganizerError::InvalidRule(
                "自动归档须使用 KEEP 或 MOVE_TO_TRASH_DIR",
            ));
        }
        if config.isolated_sources.len() > 1024
            || config
                .isolated_sources
                .iter()
                .any(|id| id == "0" || !super::config::canonical_id(id))
        {
            return Err(OrganizerError::InvalidRule(
                "invalid isolated source IDs or more than 1024 entries",
            ));
        }
        if let Some(folder) = &config.append_folder
            && (!valid_name(folder)
                || !matches!(config.layout, None | Some(FolderLayout::Seasons))
                || !matches!(
                    config.cleanup_mode,
                    CleanupMode::Keep | CleanupMode::MoveToTrashDir
                ))
        {
            return Err(OrganizerError::InvalidRule(
                "append requires a flat or seasonal work folder and KEEP or MOVE_TO_TRASH_DIR",
            ));
        }
        if config.merge_existing_folders
            && (config.layout != Some(FolderLayout::Seasons)
                || config.append_folder.is_some()
                || !matches!(
                    config.cleanup_mode,
                    CleanupMode::Keep | CleanupMode::MoveToTrashDir
                ))
        {
            return Err(OrganizerError::InvalidRule(
                "merge_existing_folders requires SEASONS layout, no append_folder, and KEEP or MOVE_TO_TRASH_DIR",
            ));
        }
        if config.layout == Some(FolderLayout::Preserve)
            && (config.naming_profile.is_some() || config.ai_fallback_enabled)
        {
            return Err(OrganizerError::InvalidRule(
                "preserved paths require local naming",
            ));
        }
        if let Some(profile) = &config.naming_profile {
            profile.validate()?;
        }
        if config.auto_execute && config.ai_fallback_enabled && config.ai_provider_version.is_none()
        {
            return Err(OrganizerError::InvalidRule(
                "自动命名需要明确选择 AI 服务版本",
            ));
        }
        if config.ai_fallback_enabled && config.naming_profile.is_none() {
            return Err(OrganizerError::InvalidRule(
                "AI fallback requires a naming profile",
            ));
        }
        if config.min_video_bytes > 1024 * 1024 * 1024 * 1024 {
            return Err(OrganizerError::InvalidRule(
                "minimum video size exceeds 1 TiB",
            ));
        }
        if config.version != 2 {
            return Err(OrganizerError::InvalidRule(
                "unsupported naming configuration version",
            ));
        }
        if !matches!(
            config.folder_pipeline.input,
            NamingInput::VideoStem | NamingInput::DirectoryName
        ) {
            return Err(OrganizerError::InvalidRule(
                "folder input must be VIDEO_STEM or DIRECTORY_NAME",
            ));
        }
        if extensions.is_empty() || extensions.len() > 64 {
            return Err(OrganizerError::InvalidRule(
                "video extensions must contain 1..64 entries",
            ));
        }
        let folder = CompiledPipeline::new(&config.folder_pipeline, PipelineTarget::Folder)?;
        let filename = CompiledPipeline::new(&config.filename_pipeline, PipelineTarget::Filename)?;
        let mut video_extensions = Vec::new();
        for ext in extensions {
            let ext = ext.to_ascii_lowercase();
            if vane_core::ids::Ext::new(&ext).is_err() {
                return Err(OrganizerError::InvalidRule("invalid video extension"));
            }
            video_extensions.push(ext);
        }
        video_extensions.sort();
        video_extensions.dedup();
        Ok(Self {
            config,
            folder,
            filename,
            video_extensions,
        })
    }

    pub fn config(&self) -> &OrganizerRuleConfig {
        &self.config
    }

    /// Identify existing top-level series directories under `target_dir_id` that are referenced
    /// by the current inbox entries, so observations stay O(inbox size) instead of scanning the
    /// whole library root.
    pub fn candidate_existing_folders(
        &self,
        entries: &[InputEntry],
        target_dir_names: &[String],
    ) -> BTreeSet<String> {
        let mut matched = BTreeSet::new();
        if !self.config.merge_existing_folders {
            return matched;
        }
        let exact: BTreeSet<&str> = target_dir_names.iter().map(String::as_str).collect();
        let mut by_base: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for name in target_dir_names {
            by_base
                .entry(strip_year_suffix(name))
                .or_default()
                .push(name.as_str());
        }
        let mut directory_members: BTreeMap<&str, Vec<&InputEntry>> = BTreeMap::new();
        let mut root_video_stems: HashSet<(&str, &str)> = HashSet::new();
        for entry in entries {
            if let Some((root, _)) = entry.relative_path.split_once('/') {
                directory_members.entry(root).or_default().push(entry);
            } else if !entry.is_dir && self.video(entry) {
                root_video_stems.insert((&entry.parent_id, stem(&entry.name)));
            }
        }
        let mut traces = TraceCollector::new(false);
        for root in entries.iter().filter(|e| !e.relative_path.contains('/')) {
            if self.config.isolated_sources.contains(&root.file_id) {
                continue;
            }
            let parent = root.is_dir.then_some(root.name.as_str());
            if root.is_dir {
                let members = directory_members
                    .get(root.relative_path.as_str())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let videos: Vec<_> = members
                    .iter()
                    .copied()
                    .filter(|e| self.main_video(e))
                    .collect();
                if !videos.is_empty() {
                    for video in videos {
                        if let Ok(parsed) = self.parse(video, parent, &mut traces)
                            && exact.contains(parsed.code.as_str())
                        {
                            matched.insert(parsed.code);
                        }
                    }
                } else if !members.iter().any(|e| self.video(e)) {
                    for sub in members
                        .iter()
                        .copied()
                        .filter(|e| !e.is_dir && is_subtitle(&e.name))
                    {
                        let (base, _) = split_subtitle_lang(stem(&sub.name));
                        if let Ok(parsed) = self.parse_stem(sub, base, parent, &mut traces) {
                            if exact.contains(parsed.code.as_str()) {
                                matched.insert(parsed.code);
                            } else if let Some(candidates) = by_base.get(parsed.code.as_str())
                                && candidates.len() == 1
                            {
                                matched.insert(candidates[0].to_owned());
                            }
                        }
                    }
                }
            } else if self.main_video(root) {
                if let Ok(parsed) = self.parse(root, None, &mut traces)
                    && exact.contains(parsed.code.as_str())
                {
                    matched.insert(parsed.code);
                }
            } else if is_subtitle(&root.name) {
                let sub_stem = stem(&root.name);
                let (base, _) = split_subtitle_lang(sub_stem);
                if !root_video_stems.contains(&(root.parent_id.as_str(), sub_stem))
                    && !root_video_stems.contains(&(root.parent_id.as_str(), base))
                    && let Ok(parsed) = self.parse_stem(root, base, None, &mut traces)
                {
                    if exact.contains(parsed.code.as_str()) {
                        matched.insert(parsed.code);
                    } else if let Some(candidates) = by_base.get(parsed.code.as_str())
                        && candidates.len() == 1
                    {
                        matched.insert(candidates[0].to_owned());
                    }
                }
            }
        }
        matched
    }

    pub fn plan(
        &self,
        entries: Vec<InputEntry>,
        existing_target_names: Vec<String>,
        binding: Option<PlanBinding>,
    ) -> Result<OrganizerPlan, OrganizerError> {
        self.plan_with_trash(entries, existing_target_names, Vec::new(), binding)
    }

    pub fn plan_with_trash(
        &self,
        entries: Vec<InputEntry>,
        existing_target_names: Vec<String>,
        existing_trash_names: Vec<String>,
        binding: Option<PlanBinding>,
    ) -> Result<OrganizerPlan, OrganizerError> {
        self.build_plan(
            entries,
            existing_target_names,
            existing_trash_names,
            binding,
            false,
            Vec::new(),
            BTreeMap::new(),
        )
        .map(|preview| preview.plan)
    }

    pub fn plan_from_snapshot(
        &self,
        snapshot: PlanSnapshot,
    ) -> Result<OrganizerPlan, OrganizerError> {
        self.build_plan(
            snapshot.entries,
            snapshot.existing_target_names,
            snapshot.existing_trash_names,
            snapshot.binding,
            false,
            snapshot.naming_candidates,
            snapshot.naming_issues,
        )
        .map(|preview| preview.plan)
    }

    pub fn plan_with_candidates(
        &self,
        entries: Vec<InputEntry>,
        existing_target_names: Vec<String>,
        binding: Option<PlanBinding>,
        candidates: Vec<super::NamingCandidate>,
        issues: BTreeMap<String, super::NamingIssue>,
    ) -> Result<OrganizerPlan, OrganizerError> {
        self.build_plan(
            entries,
            existing_target_names,
            Vec::new(),
            binding,
            false,
            candidates,
            issues,
        )
        .map(|p| p.plan)
    }

    /// Display-only rows. Apply manual cleanup protection without changing
    /// the snapshot or hash semantics of unbound sample plans.
    pub fn live_preview(
        &self,
        entries: Vec<InputEntry>,
        edits: Vec<super::NamingCandidate>,
    ) -> Result<(Vec<PlanItem>, Vec<super::NamingGroup>), OrganizerError> {
        let plan = self.plan_with_candidates(entries, vec![], None, edits, BTreeMap::new())?;
        let groups = plan.naming_groups();
        let mut items = plan.items;
        if self.config.cleanup_mode == CleanupMode::Delete {
            for item in items.iter_mut().filter(|item| item.remove_source_dir) {
                self.protect_leftovers(item);
            }
        }
        Ok((items, groups))
    }

    /// Bounded local sample evaluation with step diagnostics. No upstream access.
    pub fn preview(
        &self,
        entries: Vec<InputEntry>,
        existing_target_names: Vec<String>,
    ) -> Result<OrganizerPreview, OrganizerError> {
        if entries.len() > 256 || existing_target_names.len() > 256 {
            return Err(OrganizerError::WorkLimit);
        }
        self.build_plan(
            entries,
            existing_target_names,
            Vec::new(),
            None,
            true,
            Vec::new(),
            BTreeMap::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_plan(
        &self,
        entries: Vec<InputEntry>,
        existing_target_names: Vec<String>,
        existing_trash_names: Vec<String>,
        binding: Option<PlanBinding>,
        with_trace: bool,
        naming_candidates: Vec<super::NamingCandidate>,
        naming_issues: BTreeMap<String, super::NamingIssue>,
    ) -> Result<OrganizerPreview, OrganizerError> {
        let mut traces = TraceCollector::new(with_trace);
        let mut snapshot = PlanSnapshot {
            config: self.config.clone(),
            video_extensions: self.video_extensions.clone(),
            binding,
            entries,
            existing_target_names,
            existing_trash_names,
            naming_candidates,
            naming_issues,
        };
        snapshot.normalize()?;
        if self.config.layout == Some(FolderLayout::Preserve)
            && !snapshot.naming_candidates.is_empty()
        {
            return Err(OrganizerError::InvalidSnapshot(
                "preserved paths reject naming overrides",
            ));
        }
        let mut candidate_ids = HashSet::new();
        for candidate in &snapshot.naming_candidates {
            if !candidate_ids.insert(&candidate.file_id)
                || !snapshot
                    .entries
                    .iter()
                    .any(|e| e.file_id == candidate.file_id && self.main_video(e))
            {
                return Err(OrganizerError::InvalidSnapshot(
                    "invalid candidate identity",
                ));
            }
            let source = snapshot
                .entries
                .iter()
                .find(|e| e.file_id == candidate.file_id)
                .ok_or(OrganizerError::InvalidSnapshot("candidate source missing"))?;
            let root = source
                .relative_path
                .split('/')
                .next()
                .ok_or(OrganizerError::InvalidSnapshot("candidate root missing"))?;
            let allowed: Vec<_> = snapshot
                .entries
                .iter()
                .filter(|e| {
                    e.relative_path == root
                        || (e.relative_path.starts_with(&format!("{root}/")) && self.main_video(e))
                })
                .cloned()
                .collect();
            candidate.validate(&allowed, self.config.naming_profile.as_ref())?;
        }
        if snapshot.naming_issues.len() > super::MAX_ENTRIES
            || snapshot.naming_issues.iter().any(|(id, issue)| {
                !snapshot
                    .entries
                    .iter()
                    .any(|e| e.file_id == *id && !e.relative_path.contains('/'))
                    || issue.code.len() > 64
                    || issue.code.is_empty()
                    || !issue
                        .code
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b == b'_')
                    || issue
                        .http_status
                        .is_some_and(|status| !(100..600).contains(&status))
            })
        {
            return Err(OrganizerError::InvalidSnapshot("invalid naming issues"));
        }
        snapshot
            .naming_candidates
            .sort_by(|a, b| a.file_id.cmp(&b.file_id));
        let hash = digest(&snapshot)?;
        let mut directory_members: BTreeMap<&str, Vec<&InputEntry>> = BTreeMap::new();
        let mut root_companions: BTreeMap<(&str, &str), Vec<&InputEntry>> = BTreeMap::new();
        let mut root_video_stems: HashSet<(&str, &str)> = HashSet::new();
        let mut shared_stems = HashSet::new();
        for entry in &snapshot.entries {
            if let Some((root, _)) = entry.relative_path.split_once('/') {
                directory_members.entry(root).or_default().push(entry);
            } else if !entry.is_dir && self.video(entry) {
                let key = (entry.parent_id.as_str(), stem(&entry.name));
                if !root_video_stems.insert(key) {
                    shared_stems.insert(key);
                }
            } else if !entry.is_dir && self.follow_metadata(&entry.name) {
                root_companions
                    .entry((&entry.parent_id, stem(&entry.name)))
                    .or_default()
                    .push(entry);
            } else if !entry.is_dir && !self.config.keep_subtitles && is_subtitle(&entry.name) {
                let sub_stem = stem(&entry.name);
                root_companions
                    .entry((&entry.parent_id, sub_stem))
                    .or_default()
                    .push(entry);
                let (base, lang) = split_subtitle_lang(sub_stem);
                if !lang.is_empty() {
                    root_companions
                        .entry((&entry.parent_id, base))
                        .or_default()
                        .push(entry);
                }
            }
        }
        let occupied: BTreeSet<_> = snapshot
            .existing_target_names
            .iter()
            .map(|n| collision_key(n))
            .collect();
        let top_level_names: BTreeSet<&str> = if self.config.merge_existing_folders {
            snapshot
                .existing_target_names
                .iter()
                .map(|n| n.split_once('/').map_or(n.as_str(), |(show, _)| show))
                .collect()
        } else {
            BTreeSet::new()
        };
        let top_level_occupied: BTreeSet<String> =
            top_level_names.iter().map(|n| collision_key(n)).collect();
        let mut top_level_by_base: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for name in &top_level_names {
            top_level_by_base
                .entry(strip_year_suffix(name))
                .or_default()
                .push(*name);
        }
        let allow_standalone_subtitles =
            self.config.append_folder.is_some() || self.config.merge_existing_folders;
        let waiting: BTreeSet<_> = snapshot
            .entries
            .iter()
            .filter(|e| {
                self.config.inbox_baseline.as_ref().is_some_and(|b| {
                    b.downloading.contains(&e.file_id)
                        || matches!(
                            extension(&e.name).to_ascii_lowercase().as_str(),
                            "part" | "tmp" | "aria2" | "!qb" | "download" | "crdownload"
                        )
                })
            })
            .filter_map(|e| e.relative_path.split('/').next())
            .collect();
        let mut items = Vec::new();
        for root in snapshot
            .entries
            .iter()
            .filter(|e| !e.relative_path.contains('/'))
        {
            let standalone_subtitle = !root.is_dir
                && !self.video(root)
                && !self.config.keep_subtitles
                && allow_standalone_subtitles
                && is_subtitle(&root.name)
                && {
                    let sub_stem = stem(&root.name);
                    let (base, _) = split_subtitle_lang(sub_stem);
                    !root_video_stems.contains(&(root.parent_id.as_str(), sub_stem))
                        && !root_video_stems.contains(&(root.parent_id.as_str(), base))
                };
            if !root.is_dir && !self.video(root) && !standalone_subtitle {
                continue;
            }
            let members: Vec<_> = if root.is_dir {
                directory_members
                    .remove(root.relative_path.as_str())
                    .unwrap_or_default()
            } else if standalone_subtitle {
                vec![root]
            } else {
                // Bare videos may only claim subtitles matching their exact original stem.
                let mut members = vec![root];
                if let Some(subtitles) =
                    root_companions.get(&(root.parent_id.as_str(), stem(&root.name)))
                {
                    members.extend(subtitles.iter().copied().filter(|e| {
                        e.file_id != root.file_id
                            && !(self.follow_metadata(&e.name)
                                && shared_stems
                                    .contains(&(root.parent_id.as_str(), stem(&root.name))))
                    }));
                }
                members
            };
            let mut item = PlanItem {
                item_id: digest(&(root.file_id.as_str(), hash.as_str()))?,
                source: InputItem {
                    source_id: root.file_id.clone(),
                    source_name: root.name.clone(),
                    is_dir: root.is_dir,
                },
                status: ItemStatus::Ready,
                folder_name: None,
                files: Vec::new(),
                cleanup: Vec::new(),
                remove_source_dir: false,
            };
            if self.config.isolated_sources.contains(&root.file_id) {
                item.skip(ItemStatus::SkipIsolated);
                items.push(item);
                continue;
            }
            if self.config.rename_only && root.is_dir {
                // Only the folder itself was selected. Never inspect or rewrite its contents.
                match self
                    .folder
                    .run(
                        &root.name,
                        (&root.file_id, &root.name),
                        PipelineTarget::Folder,
                        NamingInput::DirectoryName,
                        &mut traces,
                    )
                    .map(|name| self.config.decorate(&name, true))
                {
                    Ok(name) if !valid_name(&name) => item.skip(ItemStatus::SkipInvalidName),
                    Ok(name) if name == root.name => item.skip(ItemStatus::SkipUnchanged),
                    Ok(name) if occupied.contains(&collision_key(&name)) => {
                        item.skip(ItemStatus::SkipTargetExists)
                    }
                    Ok(name) => item.folder_name = Some(name),
                    Err(status) => item.skip(status),
                }
                items.push(item);
                continue;
            }
            if let Err(status) = self.evaluate(
                root,
                &members,
                &mut item,
                &mut traces,
                &snapshot.naming_candidates,
                &top_level_names,
                &top_level_by_base,
            ) {
                item.skip(status);
            }
            if self.config.cleanup_mode == CleanupMode::Delete
                && snapshot
                    .binding
                    .as_ref()
                    .is_some_and(|b| b.manual_source_path.is_some())
                && item.remove_source_dir
            {
                self.protect_leftovers(&mut item);
            }
            if self.config.cleanup_mode == CleanupMode::MoveToTrashDir
                && item.remove_source_dir
                && (self.config.preserve_sidecars
                    || self.config.keep_subtitles
                    || self.config.follow_images
                    || self.config.follow_nfo)
            {
                self.protect_leftovers(&mut item);
                // Trash moves a whole directory. Never imply a partial move is possible.
                if !item.remove_source_dir {
                    item.cleanup.clear();
                }
            }
            if self.config.rename_only {
                item.folder_name = None;
                for file in &mut item.files {
                    file.directories.clear();
                }
                if item.status == ItemStatus::Ready {
                    if item
                        .files
                        .iter()
                        .any(|f| occupied.contains(&collision_key(&f.target_name)))
                    {
                        item.skip(ItemStatus::SkipTargetExists);
                    } else if item.files.iter().all(|f| f.source.name == f.target_name) {
                        item.skip(ItemStatus::SkipUnchanged);
                    }
                }
            } else if let Some(folder) = &self.config.append_folder {
                if item.status == ItemStatus::Ready
                    && !self.append_allowed(
                        &item,
                        folder,
                        &snapshot.existing_target_names,
                        &occupied,
                    )
                {
                    item.skip(ItemStatus::SkipTargetExists);
                }
            } else if self.config.merge_existing_folders {
                if item.status == ItemStatus::Ready
                    && let Some(folder) = item.folder_name.as_deref()
                {
                    if top_level_occupied.contains(&collision_key(folder)) {
                        let prefix = format!("{folder}/");
                        let scoped: Vec<String> = snapshot
                            .existing_target_names
                            .iter()
                            .filter_map(|n| n.strip_prefix(&prefix).map(str::to_owned))
                            .collect();
                        if !top_level_names.contains(folder)
                            || !self.append_allowed_seasons(&item, folder, &scoped)
                        {
                            item.skip(ItemStatus::SkipTargetExists);
                        }
                    } else if item.files.iter().all(|f| f.subtitle) {
                        item.skip(ItemStatus::SkipTargetExists);
                    }
                }
            } else if item.status == ItemStatus::Ready
                && item
                    .folder_name
                    .as_ref()
                    .is_some_and(|folder| occupied.contains(&collision_key(folder)))
            {
                item.skip(ItemStatus::SkipTargetExists);
            }
            items.push(item);
        }
        // Reserve all planned folders and source files before presenting any action.
        let mut folders: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        let mut folder_casings: BTreeMap<String, BTreeMap<String, Vec<usize>>> = BTreeMap::new();
        let mut append_names: BTreeMap<(String, String, String), BTreeSet<usize>> = BTreeMap::new();
        let mut append_video_stems: BTreeMap<(String, String, String), BTreeSet<usize>> =
            BTreeMap::new();
        let mut files: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
        for (i, item) in items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.status == ItemStatus::Ready)
        {
            if self.config.rename_only {
                if let Some(name) = item.folder_name() {
                    append_names
                        .entry((String::new(), String::new(), collision_key(name)))
                        .or_default()
                        .insert(i);
                }
                for f in &item.files {
                    append_names
                        .entry((String::new(), String::new(), collision_key(&f.target_name)))
                        .or_default()
                        .insert(i);
                }
            } else if self.config.append_folder.is_none() && !self.config.merge_existing_folders {
                if let Some(name) = &item.folder_name {
                    folders.entry(collision_key(name)).or_default().insert(i);
                }
            } else {
                let folder_name = item.folder_name.as_deref().unwrap_or("");
                let folder_key = collision_key(folder_name);
                folder_casings
                    .entry(folder_key.clone())
                    .or_default()
                    .entry(folder_name.to_owned())
                    .or_default()
                    .push(i);
                for file in &item.files {
                    let dir = collision_key(&file.directories.join("/"));
                    append_names
                        .entry((
                            folder_key.clone(),
                            dir.clone(),
                            collision_key(&file.source.name),
                        ))
                        .or_default()
                        .insert(i);
                    append_names
                        .entry((
                            folder_key.clone(),
                            dir.clone(),
                            collision_key(&file.target_name),
                        ))
                        .or_default()
                        .insert(i);
                    if !file.companion() {
                        append_video_stems
                            .entry((
                                folder_key.clone(),
                                dir,
                                collision_key(stem(&file.target_name)),
                            ))
                            .or_default()
                            .insert(i);
                    }
                }
            }
            for file in &item.files {
                files.entry(&file.source.file_id).or_default().insert(i);
            }
        }
        let mut conflicting: BTreeSet<_> = folders
            .values()
            .chain(append_names.values())
            .chain(append_video_stems.values())
            .chain(files.values())
            .filter(|ids| ids.len() > 1)
            .flat_map(|ids| ids.iter().copied())
            .collect();
        for casings in folder_casings.values() {
            if casings.len() > 1 {
                conflicting.extend(casings.values().flat_map(|ids| ids.iter().copied()));
            }
        }
        for i in conflicting {
            items[i].skip(ItemStatus::SkipPlanConflict);
        }
        // Reserve names and shared subtitles before withholding incomplete sources.
        for item in &mut items {
            if waiting.contains(item.source.source_name.as_str())
                || item
                    .files
                    .iter()
                    .any(|f| waiting.contains(f.source.relative_path.as_str()))
            {
                item.skip(ItemStatus::SkipDownloading);
            }
        }
        if traces.exceeded {
            return Err(OrganizerError::WorkLimit);
        }
        let plan_hash = digest(&("organizer-plan-v2", &snapshot, &items))?;
        Ok(OrganizerPreview {
            plan: OrganizerPlan {
                plan_hash,
                items,
                snapshot,
            },
            traces: traces.traces,
        })
    }

    fn append_allowed(
        &self,
        item: &PlanItem,
        folder: &str,
        existing: &[String],
        occupied: &BTreeSet<String>,
    ) -> bool {
        if item.folder_name() != Some(folder) {
            return false;
        }
        if self.config.layout == Some(FolderLayout::Seasons) {
            return self.append_allowed_seasons(item, folder, existing);
        }
        let video = |name: &str| {
            self.video_extensions
                .iter()
                .any(|ext| extension(name).eq_ignore_ascii_case(ext))
        };
        let belongs = |name: &str| {
            stem(name) == folder
                || stem(name)
                    .strip_prefix(folder)
                    .is_some_and(|suffix| suffix.starts_with(" - ") && suffix.len() > 3)
        };
        let mut stems = BTreeSet::new();
        for name in existing.iter().filter(|name| video(name)) {
            if !belongs(name) || !stems.insert(collision_key(stem(name))) {
                return false;
            }
        }
        let mut valid_subtitle_stems = stems.clone();
        for file in item.files().iter().filter(|file| !file.companion()) {
            valid_subtitle_stems.insert(collision_key(stem(file.target_name())));
        }
        !stems.is_empty()
            && item.files().iter().all(|file| {
                if !file.directories().is_empty() {
                    return false;
                }
                let target = file.target_name();
                !occupied.contains(&collision_key(&file.source().name))
                    && !occupied.contains(&collision_key(target))
                    && if file.companion() {
                        let sub_stem = stem(target);
                        let (base, _) = split_subtitle_lang(sub_stem);
                        valid_subtitle_stems.contains(&collision_key(sub_stem))
                            || valid_subtitle_stems.contains(&collision_key(base))
                    } else {
                        belongs(target) && !stems.contains(&collision_key(stem(target)))
                    }
            })
    }

    fn append_allowed_seasons(&self, item: &PlanItem, folder: &str, existing: &[String]) -> bool {
        if item.folder_name() != Some(folder) {
            return false;
        }
        let video = |name: &str| {
            self.video_extensions
                .iter()
                .any(|ext| extension(name).eq_ignore_ascii_case(ext))
        };
        let title_base = strip_year_suffix(folder);
        let belongs_season = |season_dir: &str, name: &str| {
            parse_season_episode(stem(name)).is_some_and(|(title, season)| {
                format!("Season {season}") == season_dir && (title == folder || title == title_base)
            })
        };
        let mut existing_season_dirs = BTreeSet::new();
        let mut top_level_non_season = BTreeSet::new();
        let mut existing_season_entries = BTreeSet::new();
        let mut existing_videos = BTreeSet::new();
        for entry in existing {
            if let Some((dir, child)) = entry.split_once('/') {
                if !super::config::is_season_dir(dir) {
                    return false;
                }
                existing_season_dirs.insert(dir);
                let season_key = collision_key(dir);
                existing_season_entries.insert((season_key.clone(), collision_key(child)));
                if video(child)
                    && (!belongs_season(dir, child)
                        || !existing_videos.insert((season_key, collision_key(stem(child)))))
                {
                    return false;
                }
            } else if super::config::is_season_dir(entry) {
                existing_season_dirs.insert(entry.as_str());
            } else {
                if video(entry) {
                    return false;
                }
                top_level_non_season.insert(collision_key(entry));
            }
        }
        if existing_videos.is_empty()
            || existing_season_dirs
                .iter()
                .any(|dir| top_level_non_season.contains(&collision_key(dir)))
        {
            return false;
        }
        let mut valid_subtitle_videos = existing_videos.clone();
        for file in item.files().iter().filter(|file| !file.companion()) {
            if let [season] = file.directories() {
                valid_subtitle_videos.insert((
                    collision_key(season),
                    collision_key(stem(file.target_name())),
                ));
            }
        }
        item.files().iter().all(|file| {
            let [season] = file.directories() else {
                return false;
            };
            if !super::config::is_season_dir(season) {
                return false;
            }
            let season_key = collision_key(season);
            if !existing_season_dirs.contains(season.as_str())
                && top_level_non_season.contains(&season_key)
            {
                return false;
            }
            let target = file.target_name();
            if existing_season_entries
                .contains(&(season_key.clone(), collision_key(&file.source().name)))
                || existing_season_entries.contains(&(season_key.clone(), collision_key(target)))
            {
                return false;
            }
            if file.companion() {
                let sub_stem = stem(target);
                let (base, _) = split_subtitle_lang(sub_stem);
                valid_subtitle_videos.contains(&(season_key.clone(), collision_key(sub_stem)))
                    || valid_subtitle_videos.contains(&(season_key, collision_key(base)))
            } else {
                belongs_season(season, target)
                    && !existing_videos.contains(&(season_key, collision_key(stem(target))))
            }
        })
    }

    // Unknown formats and retained sidecars also protect every containing directory.
    fn protect_leftovers(&self, item: &mut PlanItem) {
        if item.cleanup.iter().any(|e| self.video(e)) {
            item.cleanup.clear();
            item.remove_source_dir = false;
            return;
        }
        let mut protected = HashSet::new();
        for entry in item.cleanup.iter().filter(|e| !e.is_dir) {
            let ext = extension(&entry.name).to_ascii_lowercase();
            if matches!(
                ext.as_str(),
                "txt" | "url" | "html" | "htm" | "lnk" | "torrent"
            ) || entry.name.eq_ignore_ascii_case("thumbs.db")
                || entry.name == ".DS_Store"
                || (!self.config.preserve_sidecars
                    && !self.config.keep_subtitles
                    && !self.config.follow_images
                    && !self.config.follow_nfo
                    && matches!(
                        ext.as_str(),
                        "jpg"
                            | "jpeg"
                            | "png"
                            | "webp"
                            | "gif"
                            | "bmp"
                            | "nfo"
                            | "srt"
                            | "ass"
                            | "ssa"
                            | "vtt"
                            | "sub"
                            | "idx"
                            | "sup"
                            | "smi"
                    ))
            {
                continue;
            }
            let mut path = entry.relative_path.as_str();
            protected.insert(path.to_owned());
            while let Some((parent, _)) = path.rsplit_once('/') {
                protected.insert(parent.to_owned());
                path = parent;
            }
        }
        item.remove_source_dir = protected.is_empty();
        item.cleanup
            .retain(|e| !protected.contains(&e.relative_path));
    }

    fn video(&self, entry: &InputEntry) -> bool {
        !entry.is_dir
            && self
                .video_extensions
                .iter()
                .any(|e| e.eq_ignore_ascii_case(extension(&entry.name)))
    }

    fn follow_metadata(&self, name: &str) -> bool {
        !self.config.rename_only && follows_metadata(&self.config, name)
    }

    fn main_video(&self, entry: &InputEntry) -> bool {
        self.video(entry)
            && entry
                .size_bytes
                .parse::<u64>()
                .is_ok_and(|n| n >= self.config.min_video_bytes)
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate(
        &self,
        root: &InputEntry,
        members: &[&InputEntry],
        item: &mut PlanItem,
        traces: &mut TraceCollector,
        candidates: &[super::NamingCandidate],
        top_level_names: &BTreeSet<&str>,
        top_level_by_base: &BTreeMap<&str, Vec<&str>>,
    ) -> Result<(), ItemStatus> {
        let videos: Vec<_> = members
            .iter()
            .copied()
            .filter(|e| self.main_video(e))
            .collect();
        if videos.is_empty() {
            return self.evaluate_standalone_subtitles(
                root,
                members,
                item,
                traces,
                top_level_names,
                top_level_by_base,
            );
        }
        let parent = if root.is_dir {
            Some(root.name.as_str())
        } else {
            None
        };
        let mut parsed = videos
            .iter()
            .map(|e| {
                let parsed = if let Some(c) = candidates.iter().find(|c| c.file_id == e.file_id) {
                    Ok(Parsed {
                        code: c.folder_name.clone(),
                        stem: c.file_stem.clone(),
                    })
                } else {
                    self.parse(e, parent, traces)
                };
                let parsed = parsed?;
                if self
                    .config
                    .naming_profile
                    .as_ref()
                    .is_some_and(|p| !p.accepts(&parsed.code, &parsed.stem))
                {
                    return Err(ItemStatus::SkipNamingRequired);
                }
                Ok(parsed)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let code = &parsed[0].code;
        if parsed.iter().any(|p| p.code != *code) {
            return Err(ItemStatus::SkipAmbiguousFolder);
        }
        let folder = self.config.decorate(code, true);
        if !valid_name(&folder) {
            return Err(ItemStatus::SkipInvalidName);
        }
        item.folder_name = Some(folder);
        let paths = videos
            .iter()
            .zip(&parsed)
            .map(|(video, name)| match self.config.layout {
                None => Ok(Vec::new()),
                Some(FolderLayout::Seasons) => {
                    let (_, season) =
                        parse_season_episode(&name.stem).ok_or(ItemStatus::SkipUnmatched)?;
                    Ok(vec![format!("Season {season}")])
                }
                Some(FolderLayout::Preserve) => {
                    let mut parts = video.relative_path.split('/');
                    parts.next();
                    parts.next_back();
                    parts
                        .map(|s| {
                            if valid_name(s) {
                                Ok(s.to_owned())
                            } else {
                                Err(ItemStatus::SkipInvalidName)
                            }
                        })
                        .collect()
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        for name in &mut parsed {
            name.stem = self.config.decorate(&name.stem, false);
        }
        let multi = videos.len() > 1;
        if multi
            && parsed
                .iter()
                .zip(&paths)
                .map(|(p, path)| (collision_key(&path.join("/")), collision_key(&p.stem)))
                .collect::<HashSet<_>>()
                .len()
                != videos.len()
        {
            return Err(ItemStatus::SkipFilenameConflict);
        }
        let subtitles: Vec<_> = members
            .iter()
            .copied()
            .filter(|e| !self.config.keep_subtitles && !e.is_dir && is_subtitle(&e.name))
            .collect();
        let mut metadata = BTreeMap::<_, Vec<_>>::new();
        if self.config.follow_nfo || self.config.follow_images {
            for file in members
                .iter()
                .copied()
                .filter(|e| !e.is_dir && self.follow_metadata(&e.name))
            {
                metadata
                    .entry((file.parent_id.as_str(), stem(&file.name)))
                    .or_default()
                    .push(file);
            }
            let mut owners = HashSet::new();
            for file in members.iter().filter(|e| self.video(e)) {
                let key = (file.parent_id.as_str(), stem(&file.name));
                if !owners.insert(key) {
                    metadata.remove(&key);
                }
            }
        }
        let mut claimed = HashSet::new();
        for ((video, parsed), path) in videos.iter().zip(&parsed).zip(&paths) {
            let video_stem = &parsed.stem;
            let target_name = format!("{video_stem}.{}", extension(&video.name));
            if !valid_name(&target_name) {
                return Err(ItemStatus::SkipInvalidName);
            }
            item.files.push(PlannedFile {
                source: (*video).clone(),
                directories: path.clone(),
                target_name,
                subtitle: false,
                metadata: false,
            });
            claimed.insert(video.file_id.as_str());
            for file in metadata
                .remove(&(video.parent_id.as_str(), stem(&video.name)))
                .unwrap_or_default()
            {
                let target_name = format!("{video_stem}.{}", extension(&file.name));
                if !valid_name(&target_name) {
                    return Err(ItemStatus::SkipInvalidName);
                }
                claimed.insert(file.file_id.as_str());
                item.files.push(PlannedFile {
                    source: file.clone(),
                    directories: path.clone(),
                    target_name,
                    subtitle: false,
                    metadata: true,
                });
            }
            let exact: Vec<_> = subtitles
                .iter()
                .filter_map(|sub| {
                    (sub.parent_id == video.parent_id)
                        .then(|| subtitle_language(&sub.name, stem(&video.name)))
                        .flatten()
                        .map(|lang| (*sub, lang))
                })
                .collect();
            // A unique unmatched subtitle is safe only if no smaller video claims it.
            let bound = if exact.is_empty()
                && root.is_dir
                && !multi
                && self.config.layout != Some(FolderLayout::Preserve)
                && subtitles.len() == 1
                && !members.iter().any(|e| {
                    self.video(e)
                        && e.file_id != video.file_id
                        && subtitle_language(&subtitles[0].name, stem(&e.name)).is_some()
                }) {
                vec![(subtitles[0], unique_language(&subtitles[0].name))]
            } else {
                exact
            };
            for (sub, lang) in bound {
                if !claimed.insert(sub.file_id.as_str()) {
                    return Err(ItemStatus::SkipAmbiguousSubtitles);
                }
                let target_name = format!("{video_stem}{lang}.{}", extension(&sub.name));
                if !valid_name(&target_name) {
                    return Err(ItemStatus::SkipInvalidName);
                }
                item.files.push(PlannedFile {
                    source: sub.clone(),
                    directories: path.clone(),
                    target_name,
                    subtitle: true,
                    metadata: false,
                });
            }
        }
        let mut names = HashSet::new();
        if item.files.iter().any(|f| {
            !names.insert((
                collision_key(&f.directories.join("/")),
                collision_key(&f.target_name),
            ))
        }) {
            return Err(ItemStatus::SkipAmbiguousSubtitles);
        }
        let mut components = BTreeMap::new();
        for f in &item.files {
            let mut prefix = String::new();
            for component in &f.directories {
                prefix.push('/');
                prefix.push_str(&collision_key(component));
                if components
                    .insert(prefix.clone(), component)
                    .is_some_and(|previous| previous != component)
                {
                    return Err(ItemStatus::SkipFilenameConflict);
                }
            }
        }
        for f in &item.files {
            for name in [&f.source.name, &f.target_name] {
                let path = format!(
                    "/{}",
                    f.directories
                        .iter()
                        .chain([name])
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("/")
                );
                if components.contains_key(&collision_key(&path)) {
                    return Err(ItemStatus::SkipFilenameConflict);
                }
            }
        }
        if root.is_dir && self.config.cleanup_mode != CleanupMode::Keep {
            item.cleanup = members
                .iter()
                .filter(|e| !claimed.contains(e.file_id.as_str()))
                .map(|e| (*e).clone())
                .collect();
            item.remove_source_dir = true;
        }
        Ok(())
    }

    fn evaluate_standalone_subtitles(
        &self,
        root: &InputEntry,
        members: &[&InputEntry],
        item: &mut PlanItem,
        traces: &mut TraceCollector,
        top_level_names: &BTreeSet<&str>,
        top_level_by_base: &BTreeMap<&str, Vec<&str>>,
    ) -> Result<(), ItemStatus> {
        if self.config.keep_subtitles
            || (self.config.append_folder.is_none() && !self.config.merge_existing_folders)
            || members.iter().any(|e| self.video(e))
        {
            return Err(ItemStatus::SkipUnmatched);
        }
        let subtitles: Vec<_> = members
            .iter()
            .copied()
            .filter(|e| !e.is_dir && is_subtitle(&e.name))
            .collect();
        if subtitles.is_empty() {
            return Err(ItemStatus::SkipUnmatched);
        }
        let parent = if root.is_dir {
            Some(root.name.as_str())
        } else {
            None
        };
        let mut parsed = Vec::with_capacity(subtitles.len());
        for sub in &subtitles {
            let (base, lang) = split_subtitle_lang(stem(&sub.name));
            let mut name = self.parse_stem(sub, base, parent, traces)?;
            if let Some(append_folder) = self.config.append_folder.as_deref() {
                if self.config.layout == Some(FolderLayout::Seasons)
                    && name.code == strip_year_suffix(append_folder)
                {
                    name.code = append_folder.to_owned();
                }
            } else if self.config.merge_existing_folders
                && !top_level_names.contains(name.code.as_str())
                && let Some(matches) = top_level_by_base.get(name.code.as_str())
                && matches.len() == 1
            {
                name.code = matches[0].to_owned();
            }
            if self
                .config
                .naming_profile
                .as_ref()
                .is_some_and(|p| !p.accepts(&name.code, &name.stem))
            {
                return Err(ItemStatus::SkipNamingRequired);
            }
            let directories = match self.config.layout {
                None => Vec::new(),
                Some(FolderLayout::Seasons) => {
                    let (_, season) =
                        parse_season_episode(&name.stem).ok_or(ItemStatus::SkipUnmatched)?;
                    vec![format!("Season {season}")]
                }
                Some(FolderLayout::Preserve) => return Err(ItemStatus::SkipUnmatched),
            };
            name.stem = self.config.decorate(&name.stem, false);
            name.code = self.config.decorate(&name.code, true);
            if !valid_name(&name.code) {
                return Err(ItemStatus::SkipInvalidName);
            }
            parsed.push((name, lang, directories));
        }
        let code = &parsed[0].0.code;
        if parsed.iter().any(|(p, _, _)| p.code != *code) {
            return Err(ItemStatus::SkipAmbiguousFolder);
        }
        item.folder_name = Some(code.clone());
        let mut claimed = HashSet::new();
        for (sub, (name, lang, directories)) in subtitles.iter().zip(parsed) {
            let target_name = format!("{}{lang}.{}", name.stem, extension(&sub.name));
            if !valid_name(&target_name) {
                return Err(ItemStatus::SkipInvalidName);
            }
            claimed.insert(sub.file_id.as_str());
            item.files.push(PlannedFile {
                source: (*sub).clone(),
                directories,
                target_name,
                subtitle: true,
                metadata: false,
            });
        }
        let mut names = HashSet::new();
        if item.files.iter().any(|f| {
            !names.insert((
                collision_key(&f.directories.join("/")),
                collision_key(&f.target_name),
            ))
        }) {
            return Err(ItemStatus::SkipAmbiguousSubtitles);
        }
        if root.is_dir && self.config.cleanup_mode != CleanupMode::Keep {
            item.cleanup = members
                .iter()
                .filter(|e| !claimed.contains(e.file_id.as_str()))
                .map(|e| (*e).clone())
                .collect();
            item.remove_source_dir = true;
        }
        Ok(())
    }

    fn parse(
        &self,
        entry: &InputEntry,
        parent: Option<&str>,
        traces: &mut TraceCollector,
    ) -> Result<Parsed, ItemStatus> {
        self.parse_stem(entry, stem(&entry.name), parent, traces)
    }

    fn parse_stem(
        &self,
        entry: &InputEntry,
        original: &str,
        parent: Option<&str>,
        traces: &mut TraceCollector,
    ) -> Result<Parsed, ItemStatus> {
        let source = (entry.file_id.as_str(), entry.name.as_str());
        let run_folder = |input, kind, traces: &mut TraceCollector| {
            self.folder
                .run(input, source, PipelineTarget::Folder, kind, traces)
        };
        let (code, matched_source) = match self.config.folder_pipeline.input {
            NamingInput::DirectoryName => (
                run_folder(
                    parent.ok_or(ItemStatus::SkipUnmatched)?,
                    NamingInput::DirectoryName,
                    traces,
                )?,
                parent.ok_or(ItemStatus::SkipUnmatched)?,
            ),
            _ => {
                let own = run_folder(original, NamingInput::VideoStem, traces);
                // Only a missing required match may fall back. Invalid/ambiguous
                // names must never be hidden by a successful directory result.
                if own
                    .as_ref()
                    .is_err_and(|status| *status != ItemStatus::SkipUnmatched)
                {
                    return Err(own.err().unwrap_or(ItemStatus::SkipUnmatched));
                }
                let directory = if self.config.folder_fallback_to_directory {
                    parent.map(|p| run_folder(p, NamingInput::DirectoryName, traces))
                } else {
                    None
                };
                if let Some(Err(status)) = &directory
                    && *status != ItemStatus::SkipUnmatched
                {
                    return Err(*status);
                }
                match (own, directory) {
                    (Ok(own), Some(Ok(directory))) if own != directory => {
                        return Err(ItemStatus::SkipAmbiguousFolder);
                    }
                    (Ok(own), _) => (own, original),
                    (Err(_), Some(Ok(directory))) => {
                        (directory, parent.ok_or(ItemStatus::SkipUnmatched)?)
                    }
                    _ => return Err(ItemStatus::SkipUnmatched),
                }
            }
        };
        let input = match self.config.filename_pipeline.input {
            NamingInput::VideoStem => original,
            NamingInput::DirectoryName => parent.ok_or(ItemStatus::SkipUnmatched)?,
            NamingInput::MatchedSource => matched_source,
            NamingInput::FolderName => &code,
        };
        let stem = self.filename.run(
            input,
            source,
            PipelineTarget::Filename,
            self.config.filename_pipeline.input,
            traces,
        )?;
        Ok(Parsed { code, stem })
    }
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}
pub(crate) fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, ext)| ext)
}
pub(super) fn follows_metadata(config: &OrganizerRuleConfig, name: &str) -> bool {
    match extension(name).to_ascii_lowercase().as_str() {
        "nfo" => config.follow_nfo,
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" => config.follow_images,
        _ => false,
    }
}
pub(super) fn is_subtitle(name: &str) -> bool {
    ["srt", "ass", "ssa", "vtt", "sub", "sup", "idx"]
        .iter()
        .any(|ext| ext.eq_ignore_ascii_case(extension(name)))
}
fn subtitle_language<'a>(name: &'a str, video_stem: &str) -> Option<&'a str> {
    if !is_subtitle(name) {
        return None;
    }
    let sub_stem = stem(name);
    if sub_stem == video_stem {
        return Some("");
    }
    let lang = sub_stem.strip_prefix(video_stem)?.strip_prefix('.')?;
    language(lang).then(|| &sub_stem[video_stem.len()..])
}
fn language(value: &str) -> bool {
    [
        "chs", "cht", "sc", "tc", "zh", "chi", "en", "eng", "jp", "ja", "jpn", "zh-cn", "zh-tw",
        "zh-hans", "zh-hant",
    ]
    .iter()
    .any(|l| l.eq_ignore_ascii_case(value))
}
fn split_subtitle_lang(sub_stem: &str) -> (&str, &str) {
    sub_stem
        .rsplit_once('.')
        .filter(|(_, lang)| language(lang))
        .map_or((sub_stem, ""), |(base, _)| (base, &sub_stem[base.len()..]))
}
fn unique_language(name: &str) -> &str {
    split_subtitle_lang(stem(name)).1
}
fn parse_season_episode(stem: &str) -> Option<(&str, &str)> {
    let (title, rest) = stem.rsplit_once(" - S")?;
    let (season, episode) = rest.split_once('E')?;
    if title.is_empty()
        || season.len() != 2
        || !(2..=4).contains(&episode.len())
        || !season
            .bytes()
            .chain(episode.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((title, season))
}
fn strip_year_suffix(folder: &str) -> &str {
    if folder.len() > 7
        && folder.ends_with(')')
        && let Some((prefix, year)) = folder[..folder.len() - 1].rsplit_once(" (")
        && year.len() == 4
        && year.bytes().all(|b| b.is_ascii_digit())
        && !prefix.is_empty()
    {
        prefix
    } else {
        folder
    }
}
fn collision_key(value: &str) -> String {
    value.nfc().collect::<String>().to_lowercase()
}

#[test]
fn automatic_checks_need_no_timer_and_require_safe_local_rules() {
    let mut config = OrganizerRuleConfig::default();
    assert!(config.check_minutes.is_none() && !config.auto_execute);
    config.auto_execute = true;
    assert!(OrganizerEngine::new(config.clone()).is_ok());
    config.ai_fallback_enabled = true;
    assert!(OrganizerEngine::new(config.clone()).is_err());
    config.ai_fallback_enabled = false;
    config.cleanup_mode = CleanupMode::Delete;
    assert!(OrganizerEngine::new(config).is_err());
}
