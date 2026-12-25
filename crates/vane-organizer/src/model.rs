use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

use super::{
    CleanupMode, MAX_DEPTH, MAX_ENTRIES, OrganizerEngine, OrganizerError, OrganizerRuleConfig,
    config::{canonical_id, valid_name},
};

/// Untrusted rule parameters; database restoration uses the same constructor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrganizerRuleParams {
    pub id: String,
    pub name: String,
    pub account_id: String,
    pub source_dir_id: String,
    pub source_dir_path: String,
    pub target_dir_id: String,
    pub target_dir_path: String,
    pub trash_dir_id: Option<String>,
    pub trash_dir_path: Option<String>,
    pub config: OrganizerRuleConfig,
    pub auto_trigger_sync: bool,
}

#[derive(Debug, Clone)]
pub struct OrganizerRule {
    params: OrganizerRuleParams,
    enabled: bool,
    retired_at: Option<time::OffsetDateTime>,
}

impl OrganizerRule {
    pub fn new(params: OrganizerRuleParams) -> Result<Self, OrganizerError> {
        Self::restore_lifecycle(params, true, None)
    }

    /// Runtime lifecycle does not change the immutable plan fingerprint.
    pub fn restore_lifecycle(
        mut params: OrganizerRuleParams,
        enabled: bool,
        retired_at: Option<time::OffsetDateTime>,
    ) -> Result<Self, OrganizerError> {
        if enabled && retired_at.is_some() {
            return Err(OrganizerError::InvalidRule(
                "retired rule cannot be enabled",
            ));
        }
        for id in [&params.id, &params.account_id] {
            if uuid::Uuid::parse_str(id).is_err() {
                return Err(OrganizerError::InvalidRule("invalid rule or account UUID"));
            }
        }
        params.name = params.name.trim().to_owned();
        if params.name.is_empty()
            || params.name.len() > 128
            || params.name.chars().any(char::is_control)
        {
            return Err(OrganizerError::InvalidRule(
                "name must be 1..128 bytes without controls",
            ));
        }
        let manual = params.source_dir_id.is_empty() && params.source_dir_path.is_empty();
        if params.config.rename_only {
            return Err(OrganizerError::InvalidRule("原地改名仅限本次手动选择"));
        }
        if manual
            && (params.config.check_minutes.is_some()
                || params.config.auto_execute
                || (params.trash_dir_id.is_some()
                    && params.config.cleanup_mode != CleanupMode::MoveToTrashDir)
                || !params.config.isolated_sources.is_empty()
                || params.config.isolation_revision.is_some())
        {
            return Err(OrganizerError::InvalidRule(
                "手动策略不能定时执行或隔离来源",
            ));
        }
        let unbound =
            manual && params.target_dir_id.is_empty() && params.target_dir_path.is_empty();
        if unbound && (params.trash_dir_id.is_some() || params.config.append_folder.is_some()) {
            return Err(OrganizerError::InvalidRule(
                "指定回收目录或追加目录时需要默认归档目标",
            ));
        }
        let skip_roots = usize::from(manual) + usize::from(unbound);
        for id in [&params.source_dir_id, &params.target_dir_id]
            .into_iter()
            .skip(skip_roots)
        {
            if !canonical_id(id) || id == "0" {
                return Err(OrganizerError::InvalidRule(
                    "directories must be canonical non-root IDs",
                ));
            }
        }
        if !manual && params.source_dir_id == params.target_dir_id {
            return Err(OrganizerError::InvalidRule("source and target must differ"));
        }
        params.config = OrganizerEngine::new(params.config)?.config().clone();
        for path in [&mut params.source_dir_path, &mut params.target_dir_path]
            .into_iter()
            .skip(skip_roots)
        {
            *path = valid_path(path)?;
        }
        if let Some(folder) = params.config.append_folder.as_deref()
            && params.target_dir_path.rsplit('/').next() != Some(folder)
        {
            return Err(OrganizerError::InvalidRule(
                "append requires the exact selected work directory",
            ));
        }
        match (&params.trash_dir_id, &params.trash_dir_path) {
            (Some(id), Some(path))
                if canonical_id(id)
                    && id != "0"
                    && id != &params.source_dir_id
                    && id != &params.target_dir_id =>
            {
                params.trash_dir_path = Some(valid_path(path)?);
            }
            (None, None) if params.config.cleanup_mode != CleanupMode::MoveToTrashDir => {}
            _ => {
                return Err(OrganizerError::InvalidRule(
                    "trash directory is missing or overlaps source/target",
                ));
            }
        }
        Ok(Self {
            params,
            enabled,
            retired_at,
        })
    }

    pub fn params(&self) -> &OrganizerRuleParams {
        &self.params
    }

    pub fn runnable(&self) -> bool {
        self.enabled && self.retired_at.is_none()
    }

    pub fn retired_at(&self) -> Option<time::OffsetDateTime> {
        self.retired_at
    }

    pub fn fingerprint(&self) -> Result<String, OrganizerError> {
        digest(&self.params)
    }

    pub fn manual(&self) -> bool {
        self.params.source_dir_id.is_empty()
    }

    /// Resolve only a manual policy against the actual parent directory.
    /// The immutable binding retains the fingerprint of the stored policy.
    pub fn with_source(&self, id: &str, path: &str) -> Result<Self, OrganizerError> {
        if !self.manual() || id.is_empty() || path.is_empty() {
            return Err(OrganizerError::InvalidRule(
                "请选择手动策略和有效的来源目录",
            ));
        }
        let mut params = self.params.clone();
        params.source_dir_id = id.to_owned();
        params.source_dir_path = path.to_owned();
        Self::restore_lifecycle(params, self.enabled, self.retired_at)
    }

    /// A shared policy owns processing only. Keep the inbox's local authorization
    /// and isolation evidence, never the policy's default destination.
    pub fn with_policy(&self, policy: &Self) -> Result<Self, OrganizerError> {
        if self.manual()
            || !policy.manual()
            || !policy.runnable()
            || self.params.account_id != policy.params.account_id
            || policy.params.config.cleanup_mode == CleanupMode::Delete
        {
            return Err(OrganizerError::InvalidRule(
                "请选择同账号已启用且不含删除操作的整理策略",
            ));
        }
        let mut p = self.params.clone();
        let local = &self.params.config;
        p.config = policy.params.config.clone();
        p.config.auto_execute = local.auto_execute;
        p.config.inbox_baseline.clone_from(&local.inbox_baseline);
        p.config
            .isolated_sources
            .clone_from(&local.isolated_sources);
        p.config.isolation_revision = local.isolation_revision;
        Self::restore_lifecycle(p, self.enabled, self.retired_at)
    }

    /// Only this transient binding can alias the two roots. It cannot be saved as a rule.
    pub fn rename_selection(
        &self,
        id: &str,
        path: &str,
        order: Option<&[String]>,
    ) -> Result<(Self, PlanBinding), OrganizerError> {
        if !self.manual() || !canonical_id(id) || id == "0" {
            return Err(OrganizerError::InvalidRule("请选择非根目录下的文件"));
        }
        let mut rule = self.clone();
        let p = &mut rule.params;
        p.source_dir_id = id.into();
        p.target_dir_id = id.into();
        p.source_dir_path = valid_path(path)?;
        p.target_dir_path = p.source_dir_path.clone();
        p.trash_dir_id = None;
        p.trash_dir_path = None;
        p.config.rename_only = true;
        p.config.cleanup_mode = CleanupMode::Keep;
        p.config.append_folder = None;
        p.config.merge_existing_folders = false;
        if let Some(order) = order {
            p.config.addon_order = order.to_vec();
        }
        p.config = OrganizerEngine::new(p.config.clone())?.config().clone();
        let mut b = rule.binding()?;
        b.rule_hash = self.fingerprint()?;
        b.manual_source_path = Some(rule.params.source_dir_path.clone());
        b.manual_target_path = b.manual_source_path.clone();
        Ok((rule, b))
    }

    pub fn with_selection(
        &self,
        id: &str,
        path: &str,
        order: Option<&[String]>,
        target: Option<(&str, &str)>,
    ) -> Result<(Self, PlanBinding), OrganizerError> {
        if target.is_none() && self.params.target_dir_id.is_empty() {
            return Err(OrganizerError::InvalidRule("请选择归档目标或原地改名"));
        }
        let mut source = self.at_target(target)?.with_source(id, path)?;
        if let Some(order) = order {
            source.params.config.addon_order = order.to_vec();
            source.params.config.validate_addons()?;
        }
        let mut binding = source.binding()?;
        binding.rule_hash = self.fingerprint()?;
        binding.manual_source_path = Some(source.params.source_dir_path.clone());
        binding.manual_target_path = target.map(|_| source.params.target_dir_path.clone());
        Ok((source, binding))
    }

    /// Apply a one-off destination without changing the stored policy or its fingerprint.
    fn at_target(&self, target: Option<(&str, &str)>) -> Result<Self, OrganizerError> {
        let Some((id, path)) = target else {
            return Ok(self.clone());
        };
        if !self.manual() {
            return Err(OrganizerError::InvalidRule(
                "only manual selections can override the target",
            ));
        }
        let mut p = self.params.clone();
        p.target_dir_id = id.to_owned();
        p.target_dir_path = path.to_owned();
        Self::restore_lifecycle(p, self.enabled, self.retired_at)
    }

    pub fn plan_target(&self, plan: &OrganizerPlan) -> Result<Self, OrganizerError> {
        let b = plan
            .snapshot()
            .binding
            .as_ref()
            .ok_or(OrganizerError::InvalidSnapshot("missing binding"))?;
        if plan.snapshot().config.rename_only {
            return self
                .rename_selection(
                    &b.source_dir_id,
                    b.manual_source_path
                        .as_deref()
                        .ok_or(OrganizerError::InvalidSnapshot("missing source"))?,
                    Some(&plan.snapshot().config.addon_order),
                )
                .map(|v| v.0);
        }
        self.at_target(
            b.manual_target_path
                .as_deref()
                .map(|path| (b.target_dir_id.as_str(), path)),
        )
    }

    pub fn matches_plan(&self, plan: &OrganizerPlan) -> Result<bool, OrganizerError> {
        let Some(binding) = &plan.snapshot().binding else {
            return Ok(false);
        };
        if plan.snapshot().config.rename_only {
            let Some(path) = binding.manual_source_path.as_deref() else {
                return Ok(false);
            };
            let (rule, b) = self.rename_selection(
                &binding.source_dir_id,
                path,
                Some(&plan.snapshot().config.addon_order),
            )?;
            return Ok(&b == binding && rule.params.config == plan.snapshot().config);
        }
        let expected = match (self.manual(), binding.manual_source_path.as_deref()) {
            (true, Some(path)) => {
                self.with_selection(
                    &binding.source_dir_id,
                    path,
                    None,
                    binding
                        .manual_target_path
                        .as_deref()
                        .map(|path| (binding.target_dir_id.as_str(), path)),
                )?
                .1
            }
            (false, None) => self.binding()?,
            _ => return Ok(false),
        };
        if self.manual() {
            // A selection may override only the ordered subset of the stored definitions.
            let mut config = self.params.config.clone();
            config
                .addon_order
                .clone_from(&plan.snapshot().config.addon_order);
            if config != plan.snapshot().config || config.validate_addons().is_err() {
                return Ok(false);
            }
        }
        Ok(expected == *binding)
    }

    pub fn binding(&self) -> Result<PlanBinding, OrganizerError> {
        if self.manual() {
            return Err(OrganizerError::InvalidRule("请从网盘管理选择来源后预演"));
        }
        Ok(PlanBinding {
            manual_source_path: None,
            manual_target_path: None,
            rule_id: self.params.id.clone(),
            rule_hash: self.fingerprint()?,
            account_id: self.params.account_id.clone(),
            source_dir_id: self.params.source_dir_id.clone(),
            target_dir_id: self.params.target_dir_id.clone(),
            trash_dir_id: self.params.trash_dir_id.clone(),
        })
    }
}

fn valid_path(path: &str) -> Result<String, OrganizerError> {
    if path.len() > 4096 || path.contains('\\') || path.chars().any(char::is_control) {
        return Err(OrganizerError::InvalidRule("invalid directory path"));
    }
    vane_core::path::RemotePath::new(path)
        .map(|p| p.as_str().to_owned())
        .map_err(|_| OrganizerError::InvalidRule("directory path must be absolute"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanBinding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_target_path: Option<String>,
    pub rule_id: String,
    pub rule_hash: String,
    pub account_id: String,
    pub source_dir_id: String,
    pub target_dir_id: String,
    pub trash_dir_id: Option<String>,
}

/// Untrusted listing facts. IDs, byte counts and timestamps remain strings in JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputEntry {
    pub file_id: String,
    pub parent_id: String,
    pub name: String,
    /// Relative to the inbox; directories are included to bind topology.
    pub relative_path: String,
    pub is_dir: bool,
    pub size_bytes: String,
    pub sha1: Option<String>,
    pub mtime: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InputItem {
    pub source_id: String,
    pub source_name: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanSnapshot {
    pub config: OrganizerRuleConfig,
    pub video_extensions: Vec<String>,
    pub binding: Option<PlanBinding>,
    pub entries: Vec<InputEntry>,
    /// Files and folders both reserve a target name.
    pub existing_target_names: Vec<String>,
    /// Existing top-level names inside `trash_dir_id` when using `MOVE_TO_TRASH_DIR`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub existing_trash_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub naming_candidates: Vec<super::NamingCandidate>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub naming_issues: std::collections::BTreeMap<String, super::NamingIssue>,
}

impl PlanSnapshot {
    pub(super) fn normalize(&mut self) -> Result<(), OrganizerError> {
        if self.entries.len() > MAX_ENTRIES
            || self.existing_target_names.len() > MAX_ENTRIES
            || self.existing_trash_names.len() > MAX_ENTRIES
        {
            return Err(OrganizerError::WorkLimit);
        }
        if let Some(binding) = &self.binding
            && (uuid::Uuid::parse_str(&binding.rule_id).is_err()
                || uuid::Uuid::parse_str(&binding.account_id).is_err()
                || binding.rule_hash.len() != 64
                || !binding.rule_hash.bytes().all(|c| c.is_ascii_hexdigit())
                || !canonical_id(&binding.source_dir_id)
                || binding.source_dir_id == "0"
                || !canonical_id(&binding.target_dir_id)
                || binding.target_dir_id == "0"
                || (binding.source_dir_id == binding.target_dir_id) != self.config.rename_only
                || (self.config.rename_only
                    && (binding.manual_source_path.is_none()
                        || binding.manual_source_path != binding.manual_target_path
                        || binding.trash_dir_id.is_some()
                        || self
                            .entries
                            .iter()
                            .any(|e| e.parent_id != binding.source_dir_id)))
                || binding.manual_target_path.as_ref().is_some_and(|path| {
                    binding.manual_source_path.is_none()
                        || valid_path(path).ok().as_ref() != Some(path)
                })
                || binding.trash_dir_id.as_ref().is_some_and(|id| {
                    !canonical_id(id)
                        || id == "0"
                        || id == &binding.source_dir_id
                        || id == &binding.target_dir_id
                }))
        {
            return Err(OrganizerError::InvalidSnapshot("invalid plan binding"));
        }
        if let Some(path) = self
            .binding
            .as_ref()
            .and_then(|b| b.manual_source_path.as_ref())
            && (valid_path(path)? != *path
                || self.config.auto_execute
                || self.config.check_minutes.is_some()
                || self.entries.is_empty())
        {
            return Err(OrganizerError::InvalidSnapshot("invalid manual selection"));
        }
        let mut ids = HashSet::new();
        let mut paths = BTreeMap::new();
        for entry in &self.entries {
            let components: Vec<_> = entry.relative_path.split('/').collect();
            let count = if entry.is_dir {
                MAX_DEPTH
            } else {
                MAX_DEPTH + 1
            };
            if components.len() > count || entry.relative_path.len() > 4096 {
                return Err(OrganizerError::WorkLimit);
            }
            if !valid_name(&entry.name)
                || components.last().copied() != Some(entry.name.as_str())
                || !components.iter().all(|c| valid_name(c))
                || !canonical_id(&entry.file_id)
                || entry.file_id == "0"
                || !canonical_id(&entry.parent_id)
                || entry.file_id == entry.parent_id
                || !ids.insert(entry.file_id.as_str())
                || paths.insert(entry.relative_path.as_str(), entry).is_some()
                || entry.size_bytes.is_empty()
                || entry.size_bytes.len() > 20
                || !entry.size_bytes.bytes().all(|c| c.is_ascii_digit())
                || entry.size_bytes.parse::<u64>().is_err()
                || entry
                    .sha1
                    .as_ref()
                    .is_some_and(|s| vane_core::ids::Sha1Hex::new(s).is_err())
                || entry.mtime.as_ref().is_some_and(|s| {
                    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
                        .is_err()
                })
            {
                return Err(OrganizerError::InvalidSnapshot(
                    "invalid or duplicate entry",
                ));
            }
        }
        for entry in &self.entries {
            if let Some((parent, _)) = entry.relative_path.rsplit_once('/') {
                if paths
                    .get(parent)
                    .is_none_or(|p| !p.is_dir || p.file_id != entry.parent_id)
                {
                    return Err(OrganizerError::InvalidSnapshot(
                        "incomplete directory topology",
                    ));
                }
            } else if self
                .binding
                .as_ref()
                .is_some_and(|b| entry.parent_id != b.source_dir_id)
            {
                return Err(OrganizerError::InvalidSnapshot("entry is outside inbox"));
            }
            if self.binding.as_ref().is_some_and(|b| {
                entry.file_id == b.source_dir_id
                    || entry.file_id == b.target_dir_id
                    || b.trash_dir_id.as_ref() == Some(&entry.file_id)
            }) {
                return Err(OrganizerError::InvalidSnapshot(
                    "entry aliases a configured root",
                ));
            }
        }
        let seasons_append = self.config.append_folder.is_some()
            && self.config.layout == Some(super::FolderLayout::Seasons);
        let merge_existing = self.config.merge_existing_folders;
        if self.existing_target_names.iter().any(|n| {
            if merge_existing {
                let mut parts = n.split('/');
                match (parts.next(), parts.next(), parts.next(), parts.next()) {
                    (Some(show), None, None, None) => !valid_name(show),
                    (Some(show), Some(child), None, None) => {
                        !(valid_name(show) && valid_name(child))
                    }
                    (Some(show), Some(season), Some(file), None) => {
                        !(valid_name(show)
                            && super::config::is_season_dir(season)
                            && valid_name(file))
                    }
                    _ => true,
                }
            } else if seasons_append {
                if let Some((dir, child)) = n.split_once('/') {
                    !(super::config::is_season_dir(dir) && valid_name(child))
                } else {
                    !valid_name(n)
                }
            } else {
                !valid_name(n)
            }
        }) {
            return Err(OrganizerError::InvalidSnapshot("invalid target entry name"));
        }
        if self.existing_trash_names.iter().any(|n| !valid_name(n)) {
            return Err(OrganizerError::InvalidSnapshot("invalid trash entry name"));
        }
        if self.config.cleanup_mode != CleanupMode::MoveToTrashDir
            && !self.existing_trash_names.is_empty()
        {
            return Err(OrganizerError::InvalidSnapshot(
                "trash names require MOVE_TO_TRASH_DIR",
            ));
        }
        self.entries.sort_by(|a, b| {
            a.relative_path
                .cmp(&b.relative_path)
                .then(a.file_id.cmp(&b.file_id))
        });
        self.existing_target_names.sort();
        self.existing_target_names.dedup();
        self.existing_trash_names.sort();
        self.existing_trash_names.dedup();
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ItemStatus {
    Ready,
    SkipUnmatched,
    SkipNamingRequired,
    SkipAmbiguousFolder,
    SkipFilenameConflict,
    SkipAmbiguousSubtitles,
    SkipTargetExists,
    SkipPlanConflict,
    SkipInvalidName,
    SkipIsolated,
    SkipDownloading,
    SkipUnchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedFile {
    pub(super) source: InputEntry,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) directories: Vec<String>,
    pub(super) target_name: String,
    pub(super) subtitle: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) metadata: bool,
}

impl PlannedFile {
    pub fn source(&self) -> &InputEntry {
        &self.source
    }
    pub fn directories(&self) -> &[String] {
        &self.directories
    }
    pub fn target_name(&self) -> &str {
        &self.target_name
    }
    pub(super) fn companion(&self) -> bool {
        self.subtitle || self.metadata
    }
    pub fn is_subtitle(&self) -> bool {
        self.subtitle
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanItem {
    pub(super) item_id: String,
    pub(super) source: InputItem,
    pub(super) status: ItemStatus,
    pub(super) folder_name: Option<String>,
    pub(super) files: Vec<PlannedFile>,
    pub(super) cleanup: Vec<InputEntry>,
    pub(super) remove_source_dir: bool,
}

impl PlanItem {
    pub fn source(&self) -> &InputItem {
        &self.source
    }
    pub fn source_id(&self) -> &str {
        &self.source.source_id
    }
    pub fn item_id(&self) -> &str {
        &self.item_id
    }
    pub fn status(&self) -> ItemStatus {
        self.status
    }
    pub fn folder_name(&self) -> Option<&str> {
        self.folder_name.as_deref()
    }
    pub fn files(&self) -> &[PlannedFile] {
        &self.files
    }
    pub fn cleanup(&self) -> &[InputEntry] {
        &self.cleanup
    }
    pub fn remove_source_dir(&self) -> bool {
        self.remove_source_dir
    }

    pub(super) fn skip(&mut self, status: ItemStatus) {
        self.status = status;
        self.files.clear();
        self.cleanup.clear();
        self.remove_source_dir = false;
    }
}

/// Generated from a complete, bounded snapshot. Restoring revalidates and recomputes.
#[derive(Debug, Clone, Serialize)]
pub struct OrganizerPlan {
    pub(super) plan_hash: String,
    pub(super) items: Vec<PlanItem>,
    #[serde(skip_serializing)]
    pub(super) snapshot: PlanSnapshot,
}

impl OrganizerPlan {
    pub fn hash(&self) -> &str {
        &self.plan_hash
    }
    pub fn items(&self) -> &[PlanItem] {
        &self.items
    }
    pub fn snapshot(&self) -> &PlanSnapshot {
        &self.snapshot
    }
    pub fn restore(snapshot: PlanSnapshot, expected_hash: &str) -> Result<Self, OrganizerError> {
        let engine = OrganizerEngine::with_video_extensions(
            snapshot.config.clone(),
            &snapshot.video_extensions,
        )?;
        let plan = engine.plan_from_snapshot(snapshot)?;
        if plan.hash() != expected_hash {
            return Err(OrganizerError::HashMismatch);
        }
        Ok(plan)
    }
}

/// Sample-only diagnostics; traces never change the plan hash or persisted facts.
#[derive(Debug, Clone, Serialize)]
pub struct OrganizerPreview {
    #[serde(flatten)]
    pub plan: OrganizerPlan,
    pub traces: Vec<super::NamingTrace>,
}

pub(super) fn digest(value: &impl Serialize) -> Result<String, OrganizerError> {
    let json = serde_json::to_vec(value).map_err(|_| OrganizerError::Encoding)?;
    Ok(blake3::hash(&json).to_hex().to_string())
}
