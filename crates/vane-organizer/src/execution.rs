//! Deterministic organizer executor journal. HTTP and persistence live outside core.
use super::{
    CleanupMode, ItemStatus, MAX_ENTRIES, OrganizerError as Error, OrganizerPlan,
    config::{canonical_id, valid_name},
    engine::{extension, is_subtitle},
    model::digest,
};
use crate::enums::{OrganizerExecutionStatus as Status, OrganizerStepStatus as StepStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionFact {
    pub parent_id: String,
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: String,
    pub sha1: Option<String>,
    pub mtime: Option<String>,
}

#[cfg(test)]
#[path = "execution_formats_tests.rs"]
mod format_tests;
#[cfg(test)]
#[path = "execution_tests.rs"]
mod tests;
pub type ExecutionWorld = BTreeMap<String, ExecutionFact>;

/// Stable, non-sensitive reasons why a READY preview cannot enter the executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExecutionBlockReason {
    #[error("fixed inbox DELETE cleanup mode is preview-only; use KEEP or MOVE_TO_TRASH_DIR")]
    DeleteUnsupported,
    #[error("MOVE_TO_TRASH_DIR requires a bound trash directory")]
    TrashDirRequired,
    #[error("source directory name already exists in the trash directory")]
    TrashNameConflict,
    #[error("execution contains an unsupported file type")]
    UnsupportedFileType,
    #[error("execution requires nonempty files with SHA1 identities")]
    MissingFileIdentity,
    #[error("source names conflict in the shared archive directory")]
    SourceNameConflict,
    #[error("rename dependencies contain a cycle")]
    RenameCycle,
}

const CURRENT_EXECUTION_VERSION: u8 = 2;

impl ExecutionFact {
    pub fn from_input(entry: &super::InputEntry) -> Self {
        Self {
            parent_id: entry.parent_id.clone(),
            name: entry.name.clone(),
            is_dir: entry.is_dir,
            size_bytes: entry.size_bytes.clone(),
            sha1: entry.sha1.clone(),
            mtime: entry.mtime.clone(),
        }
    }
    pub(crate) fn valid(&self) -> bool {
        canonical_id(&self.parent_id)
            && valid_name(&self.name)
            && self.size_bytes.parse::<u64>().is_ok()
            && self
                .sha1
                .as_ref()
                .is_none_or(|s| vane_core::ids::Sha1Hex::new(s).is_ok())
            && self.mtime.as_ref().is_none_or(|s| {
                time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
                    .is_ok()
            })
    }
    pub(crate) fn matches(&self, other: &Self, ignore_mtime: bool) -> bool {
        self.parent_id == other.parent_id
            && self.name == other.name
            && self.is_dir == other.is_dir
            && self.size_bytes == other.size_bytes
            && self.sha1 == other.sha1
            && (self.is_dir || ignore_mtime || self.mtime == other.mtime)
    }
}

// Local request budget, not a provider maximum. Commands retain their original
// indices, so directory references and existing singleton journals stay valid.
const BATCH_LIMIT: usize = 20;

impl ExecutionCommand {
    pub fn cleanup(&self) -> bool {
        matches!(self, Self::Recycle { .. } | Self::MoveToTrash { .. })
    }
}

impl StepStatus {
    fn advanced(self) -> bool {
        matches!(self, Self::Verified | Self::Received)
    }
}

fn batch_len(commands: &[ExecutionCommand]) -> usize {
    use ExecutionCommand::{MoveFile, Recycle};
    let Some(first) = commands.first() else {
        return 0;
    };
    1 + commands
        .iter()
        .skip(1)
        .take(BATCH_LIMIT - 1)
        .take_while(|next| match (first, *next) {
            (
                MoveFile {
                    directory_step: a,
                    target_dir_id: b,
                    ..
                },
                MoveFile {
                    directory_step: c,
                    target_dir_id: d,
                    ..
                },
            ) => a == c && b == d,
            (Recycle { parent_id: a, .. }, Recycle { parent_id: b, .. }) => a == b,
            _ => false,
        })
        .count()
}

/// All commands are regenerated from the authenticated preview; none are accepted from HTTP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExecutionCommand {
    CreateDirectory {
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_step: Option<usize>,
        parent_id: String,
        name: String,
    },
    MoveFile {
        file_id: String,
        directory_step: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        target_dir_id: Option<String>,
    },
    RenameFile {
        file_id: String,
        directory_step: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        target_dir_id: Option<String>,
        name: String,
    },
    Recycle {
        file_id: String,
        parent_id: String,
    },
    MoveToTrash {
        file_id: String,
        trash_dir_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionStep {
    #[serde(
        serialize_with = "serialize_enum",
        deserialize_with = "deserialize_enum"
    )]
    pub status: StepStatus,
    /// Persisted success receipt before post-write verification; not proof of tree state.
    pub accepted: bool,
    pub created_id: Option<String>,
    pub observed_mtime: Option<String>,
}
impl Default for ExecutionStep {
    fn default() -> Self {
        Self {
            status: StepStatus::Pending,
            accepted: false,
            created_id: None,
            observed_mtime: None,
        }
    }
}

/// Untrusted storage DTO; restoration always reconstructs actions and validates facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionSnapshot {
    pub version: u8,
    pub execution_id: String,
    pub preview_run_id: String,
    pub rule_id: String,
    pub plan_hash: String,
    pub selected_item_ids: Vec<String>,
    pub baseline: ExecutionWorld,
    pub steps: Vec<ExecutionStep>,
    #[serde(
        serialize_with = "serialize_enum",
        deserialize_with = "deserialize_enum"
    )]
    pub status: Status,
    /// Fixed local classification only, never upstream error text.
    pub failure: Option<String>,
}

fn serialize_enum<T: std::fmt::Display, S: serde::Serializer>(
    value: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}
fn deserialize_enum<'de, T: std::str::FromStr, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    String::deserialize(deserializer)?
        .parse()
        .map_err(|_| serde::de::Error::custom("invalid execution state"))
}

#[derive(Debug, Clone)]
pub struct ExecutionJournal {
    snapshot: ExecutionSnapshot,
    commands: Vec<ExecutionCommand>,
    target_root: String,
    trash_root: Option<String>,
}

fn invalid(reason: &'static str) -> Error {
    Error::InvalidExecution(reason)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Destination {
    TargetRoot,
    Step(usize),
    Existing(String),
}

impl Destination {
    fn as_command_parent(&self) -> (Option<usize>, Option<String>) {
        match self {
            Self::TargetRoot => (None, None),
            Self::Step(step) => (Some(*step), None),
            Self::Existing(id) => (None, Some(id.clone())),
        }
    }
}

// The complete sibling listing reserves even unselected names. A dependency
// can only be released by another rename selected in this very execution.
fn in_place_commands(
    plan: &OrganizerPlan,
    selected: &[String],
    parent: &str,
) -> Result<Vec<ExecutionCommand>, Error> {
    let key = |s: &str| s.nfc().collect::<String>().to_lowercase();
    let mut occupied: BTreeSet<_> = plan
        .snapshot()
        .existing_target_names
        .iter()
        .map(|s| key(s))
        .collect();
    for entry in &plan.snapshot().entries {
        if !occupied.insert(key(&entry.name)) {
            return Err(invalid("ambiguous sibling name"));
        }
    }
    let mut pending = BTreeMap::new();
    let mut targets = BTreeSet::new();
    for id in selected {
        let item = plan
            .items()
            .iter()
            .find(|i| i.item_id() == id && i.status() == ItemStatus::Ready)
            .ok_or_else(|| invalid("non-ready rename"))?;
        if item.source().is_dir {
            let name = item
                .folder_name()
                .filter(|n| valid_name(n))
                .ok_or_else(|| invalid("missing directory name"))?;
            let old = &item.source().source_name;
            if old == name
                || !targets.insert(key(name))
                || pending.insert(key(old), (item.source_id(), name)).is_some()
            {
                return Err(invalid("invalid directory rename"));
            }
            continue;
        }
        for file in item.files() {
            let e = file.source();
            if e.parent_id != parent
                || e.is_dir
                || !valid_name(file.target_name())
                || extension(&e.name) != extension(file.target_name())
            {
                return Err(invalid("invalid rename source or extension"));
            }
            if e.sha1.is_none() || e.size_bytes.parse::<u64>().map_or(true, |n| n == 0) {
                return Err(Error::UnsupportedExecution(
                    ExecutionBlockReason::MissingFileIdentity,
                ));
            }
            if e.name == file.target_name() {
                continue;
            }
            if !targets.insert(key(file.target_name()))
                || pending
                    .insert(key(&e.name), (e.file_id.as_str(), file.target_name()))
                    .is_some()
            {
                return Err(invalid("duplicate rename"));
            }
        }
    }
    if pending.is_empty() {
        return Err(invalid("no rename required"));
    }
    let mut result = Vec::new();
    while !pending.is_empty() {
        let Some(name) = pending
            .iter()
            .find(|(_, f)| !occupied.contains(&key(f.1)))
            .map(|(k, _)| k.clone())
        else {
            return Err(Error::UnsupportedExecution(
                ExecutionBlockReason::RenameCycle,
            ));
        };
        let (id, target) = pending
            .remove(&name)
            .ok_or_else(|| invalid("missing rename"))?;
        occupied.remove(&name);
        occupied.insert(key(target));
        result.push(ExecutionCommand::RenameFile {
            file_id: id.into(),
            directory_step: None,
            target_dir_id: Some(parent.into()),
            name: target.into(),
        });
    }
    Ok(result)
}

fn commands(
    plan: &OrganizerPlan,
    selected: &[String],
    baseline: Option<&ExecutionWorld>,
) -> Result<Vec<ExecutionCommand>, Error> {
    let binding = plan
        .snapshot()
        .binding
        .as_ref()
        .ok_or_else(|| invalid("bound preview required"))?;
    let mut recycle = Vec::new();
    let trash_dir_id = match plan.snapshot().config.cleanup_mode {
        CleanupMode::Keep => None,
        CleanupMode::MoveToTrashDir => Some(binding.trash_dir_id.as_ref().ok_or(
            Error::UnsupportedExecution(ExecutionBlockReason::TrashDirRequired),
        )?),
        CleanupMode::Delete if binding.manual_source_path.is_some() => None,
        CleanupMode::Delete => {
            return Err(Error::UnsupportedExecution(
                ExecutionBlockReason::DeleteUnsupported,
            ));
        }
    };
    if selected.is_empty() || selected.len() > MAX_ENTRIES {
        return Err(invalid("empty or excessive selection"));
    }
    let ids: BTreeSet<_> = selected.iter().collect();
    if ids.len() != selected.len() {
        return Err(invalid("duplicate selection"));
    }
    if plan.snapshot().config.rename_only {
        return in_place_commands(plan, selected, &binding.source_dir_id);
    }
    let key = |name: &str| name.nfc().collect::<String>().to_lowercase();
    let existing_trash: BTreeSet<String> = plan
        .snapshot()
        .existing_trash_names
        .iter()
        .map(|name| key(name))
        .collect();
    let append = plan.snapshot().config.append_folder.is_some();
    let seasons_append =
        append && plan.snapshot().config.layout == Some(super::FolderLayout::Seasons);
    let merge_existing = plan.snapshot().config.merge_existing_folders;
    let existing_seasons: BTreeSet<&str> = if seasons_append {
        plan.snapshot()
            .existing_target_names
            .iter()
            .filter_map(|name| {
                let dir = name.split_once('/').map_or(name.as_str(), |(d, _)| d);
                super::config::is_season_dir(dir).then_some(dir)
            })
            .collect()
    } else {
        BTreeSet::new()
    };
    let existing_shows: BTreeSet<&str> = if merge_existing {
        plan.snapshot()
            .existing_target_names
            .iter()
            .map(|name| name.split_once('/').map_or(name.as_str(), |(show, _)| show))
            .collect()
    } else {
        BTreeSet::new()
    };
    let existing_show_seasons: BTreeSet<(&str, &str)> = if merge_existing {
        plan.snapshot()
            .existing_target_names
            .iter()
            .filter_map(|name| {
                let (show, rest) = name.split_once('/')?;
                let season = rest.split_once('/').map_or(rest, |(s, _)| s);
                super::config::is_season_dir(season).then_some((show, season))
            })
            .collect()
    } else {
        BTreeSet::new()
    };
    let mut append_seasons: BTreeMap<String, usize> = BTreeMap::new();
    let mut created_shows: BTreeMap<String, usize> = BTreeMap::new();
    let mut created_show_seasons: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut used_trash = BTreeSet::new();
    let mut result = Vec::new();
    for id in selected {
        let item = plan
            .items()
            .iter()
            .find(|item| item.item_id() == id)
            .filter(|item| item.status() == ItemStatus::Ready)
            .ok_or_else(|| invalid("unknown or non-ready selection"))?;
        if item.files().is_empty()
            || (plan.snapshot().config.cleanup_mode == CleanupMode::Keep
                && (!item.cleanup().is_empty() || item.remove_source_dir()))
        {
            return Err(invalid("selected item does not match cleanup mode"));
        }
        let folder = item
            .folder_name()
            .ok_or_else(|| invalid("missing directory name"))?;
        enum ShowDest {
            Created(usize),
            Existing(String),
        }
        let merge_show = if merge_existing {
            if existing_shows.contains(folder) {
                let show_id = if let Some(world) = baseline {
                    let mut matches = world.iter().filter(|(_, fact)| {
                        fact.parent_id == binding.target_dir_id
                            && fact.is_dir
                            && fact.name == folder
                    });
                    let Some((id, _)) = matches.next() else {
                        return Err(invalid("existing show directory missing from baseline"));
                    };
                    if matches.next().is_some() {
                        return Err(invalid("duplicate show directory in baseline"));
                    }
                    id.clone()
                } else {
                    folder.to_owned()
                };
                Some(ShowDest::Existing(show_id))
            } else {
                let step = *created_shows.entry(folder.to_owned()).or_insert_with(|| {
                    let index = result.len();
                    result.push(ExecutionCommand::CreateDirectory {
                        parent_id: binding.target_dir_id.clone(),
                        parent_step: None,
                        name: folder.into(),
                    });
                    index
                });
                Some(ShowDest::Created(step))
            }
        } else {
            None
        };
        let directory_step = result.len();
        if !append && !merge_existing {
            result.push(ExecutionCommand::CreateDirectory {
                parent_id: binding.target_dir_id.clone(),
                parent_step: None,
                name: folder.into(),
            });
        }
        let mut children = BTreeMap::new();
        let mut destinations = Vec::new();
        for file in item.files() {
            let destination = if let Some(show_dest) = &merge_show {
                let [season] = file.directories() else {
                    return Err(invalid("seasonal merge requires a Season XX subdirectory"));
                };
                if !super::config::is_season_dir(season) {
                    return Err(invalid("seasonal merge requires a Season XX subdirectory"));
                }
                match show_dest {
                    ShowDest::Existing(show_id)
                        if existing_show_seasons.contains(&(folder, season.as_str())) =>
                    {
                        if let Some(world) = baseline {
                            let mut matches = world.iter().filter(|(_, fact)| {
                                fact.parent_id == *show_id && fact.is_dir && fact.name == *season
                            });
                            let Some((season_id, _)) = matches.next() else {
                                return Err(invalid(
                                    "existing season directory missing from baseline",
                                ));
                            };
                            if matches.next().is_some() {
                                return Err(invalid("duplicate season directory in baseline"));
                            }
                            Destination::Existing(season_id.clone())
                        } else {
                            Destination::Existing(format!("{folder}/{season}"))
                        }
                    }
                    ShowDest::Existing(show_id) => {
                        let step = *created_show_seasons
                            .entry((folder.to_owned(), season.clone()))
                            .or_insert_with(|| {
                                let index = result.len();
                                result.push(ExecutionCommand::CreateDirectory {
                                    parent_id: show_id.clone(),
                                    parent_step: None,
                                    name: season.clone(),
                                });
                                index
                            });
                        Destination::Step(step)
                    }
                    ShowDest::Created(show_step) => {
                        let step = *created_show_seasons
                            .entry((folder.to_owned(), season.clone()))
                            .or_insert_with(|| {
                                let index = result.len();
                                result.push(ExecutionCommand::CreateDirectory {
                                    parent_id: binding.target_dir_id.clone(),
                                    parent_step: Some(*show_step),
                                    name: season.clone(),
                                });
                                index
                            });
                        Destination::Step(step)
                    }
                }
            } else if !append {
                let mut step = directory_step;
                for component in file.directories() {
                    step = *children.entry((step, component)).or_insert_with(|| {
                        let index = result.len();
                        result.push(ExecutionCommand::CreateDirectory {
                            parent_id: binding.target_dir_id.clone(),
                            parent_step: Some(step),
                            name: component.clone(),
                        });
                        index
                    });
                }
                Destination::Step(step)
            } else if seasons_append {
                let [season] = file.directories() else {
                    return Err(invalid("seasonal append requires a Season XX subdirectory"));
                };
                if !super::config::is_season_dir(season) {
                    return Err(invalid("seasonal append requires a Season XX subdirectory"));
                }
                if existing_seasons.contains(season.as_str()) {
                    if let Some(world) = baseline {
                        let mut matches = world.iter().filter(|(_, fact)| {
                            fact.parent_id == binding.target_dir_id
                                && fact.is_dir
                                && fact.name == *season
                        });
                        let Some((season_id, _)) = matches.next() else {
                            return Err(invalid("existing season directory missing from baseline"));
                        };
                        if matches.next().is_some() {
                            return Err(invalid("duplicate season directory in baseline"));
                        }
                        Destination::Existing(season_id.clone())
                    } else {
                        Destination::Existing(season.clone())
                    }
                } else {
                    let step = *append_seasons.entry(season.clone()).or_insert_with(|| {
                        let index = result.len();
                        result.push(ExecutionCommand::CreateDirectory {
                            parent_id: binding.target_dir_id.clone(),
                            parent_step: None,
                            name: season.clone(),
                        });
                        index
                    });
                    Destination::Step(step)
                }
            } else {
                if !file.directories().is_empty() {
                    return Err(invalid("flat append cannot create subdirectories"));
                }
                Destination::TargetRoot
            };
            let source = file.source();
            let ext = extension(&source.name);
            let supported = ext == extension(file.target_name())
                && if file.metadata {
                    !plan.snapshot().config.rename_only
                        && super::engine::follows_metadata(&plan.snapshot().config, &source.name)
                } else if file.is_subtitle() {
                    is_subtitle(&source.name)
                } else {
                    plan.snapshot()
                        .video_extensions
                        .iter()
                        .any(|e| ext.eq_ignore_ascii_case(e))
                };
            if source.is_dir || !supported {
                return Err(Error::UnsupportedExecution(
                    ExecutionBlockReason::UnsupportedFileType,
                ));
            }
            if source.sha1.is_none()
                || source
                    .size_bytes
                    .parse::<u64>()
                    .ok()
                    .is_none_or(|size| size == 0)
            {
                return Err(Error::UnsupportedExecution(
                    ExecutionBlockReason::MissingFileIdentity,
                ));
            }
            let (directory_step, target_dir_id) = destination.as_command_parent();
            destinations.push(destination);
            result.push(ExecutionCommand::MoveFile {
                file_id: source.file_id.clone(),
                directory_step,
                target_dir_id,
            });
        }
        // Reorder acyclic renames so a target is vacated before its next owner.
        // Cycles and duplicate transient names require staging, outside this first scope.
        let mut original = BTreeMap::new();
        for (i, file) in item.files().iter().enumerate() {
            if original
                .insert((destinations[i].clone(), key(&file.source().name)), i)
                .is_some()
            {
                return Err(Error::UnsupportedExecution(
                    ExecutionBlockReason::SourceNameConflict,
                ));
            }
        }
        let mut dependencies = vec![Vec::new(); item.files().len()];
        let mut ready = BTreeSet::new();
        for (i, file) in item.files().iter().enumerate() {
            if let Some(&other) = original.get(&(destinations[i].clone(), key(file.target_name())))
                && other != i
            {
                dependencies[other].push(i);
            } else {
                ready.insert(i);
            }
        }
        let mut renamed = 0;
        while let Some(i) = ready.pop_first() {
            let file = &item.files()[i];
            if file.source().name != file.target_name() {
                let (directory_step, target_dir_id) = destinations[i].as_command_parent();
                result.push(ExecutionCommand::RenameFile {
                    file_id: file.source().file_id.clone(),
                    directory_step,
                    target_dir_id,
                    name: file.target_name().into(),
                });
            }
            renamed += 1;
            for &next in &dependencies[i] {
                ready.insert(next);
            }
        }
        if renamed != item.files().len() {
            return Err(Error::UnsupportedExecution(
                ExecutionBlockReason::RenameCycle,
            ));
        }
        if plan.snapshot().config.cleanup_mode == CleanupMode::Delete && item.source().is_dir {
            let mut entries: Vec<_> = item.cleanup().iter().collect();
            entries.sort_by_key(|e| {
                (
                    e.is_dir,
                    std::cmp::Reverse(e.relative_path.matches('/').count()),
                )
            });
            recycle.extend(entries.into_iter().map(|e| ExecutionCommand::Recycle {
                file_id: e.file_id.clone(),
                parent_id: e.parent_id.clone(),
            }));
            if item.remove_source_dir() {
                recycle.push(ExecutionCommand::Recycle {
                    file_id: item.source().source_id.clone(),
                    parent_id: binding.source_dir_id.clone(),
                });
            }
        }
        if let Some(trash_dir_id) = trash_dir_id
            && item.remove_source_dir()
        {
            let source = item.source();
            if !source.is_dir || !canonical_id(&source.source_id) || source.source_id == "0" {
                return Err(invalid(
                    "trash cleanup requires a non-root source directory",
                ));
            }
            let trash_key = key(&source.source_name);
            if existing_trash.contains(&trash_key) || !used_trash.insert(trash_key) {
                return Err(Error::UnsupportedExecution(
                    ExecutionBlockReason::TrashNameConflict,
                ));
            }
            result.push(ExecutionCommand::MoveToTrash {
                file_id: source.source_id.clone(),
                trash_dir_id: trash_dir_id.clone(),
            });
        }
    }
    // No destructive step until the entire selected batch has been verified.
    result.extend(recycle);
    if result.len() > 3 * MAX_ENTRIES {
        return Err(Error::WorkLimit);
    }
    Ok(result)
}

fn check_recycle(world: &ExecutionWorld, id: &str, parent: &str) -> Result<(), Error> {
    if id == "0"
        || parent == "0"
        || id == parent
        || world.get(id).is_none_or(|f| f.parent_id != parent)
        || world.values().any(|f| f.parent_id == id)
    {
        return Err(Error::ExecutionFactsChanged);
    }
    Ok(())
}

/// A saved observation can nominate candidates. Admission must confirm them under the write leases.
#[derive(Debug, PartialEq, Eq)]
pub enum AutomaticDecision<'a> {
    Ineligible,
    Observe(&'a str),
    Execute(Vec<String>),
}

impl OrganizerPlan {
    // Item IDs include the whole snapshot hash. Compare the underlying facts instead.
    // A changing directory vetoes its entire destination, including sibling episodes.
    pub(crate) fn stable_selection(
        &self,
        prior: &Self,
        nominated: &[String],
    ) -> Result<Vec<String>, Error> {
        let before = prior.snapshot();
        let now = self.snapshot();
        let mut config = before.config.clone();
        if let (Some(old), Some(current)) = (&mut config.inbox_baseline, &now.config.inbox_baseline)
        {
            old.downloading.clone_from(&current.downloading);
        }
        if config != now.config
            || now.binding != before.binding
            || now.video_extensions != before.video_extensions
            || now.existing_target_names != before.existing_target_names
            || now.existing_trash_names != before.existing_trash_names
            || automatic_selection(prior).as_deref() != Some(nominated)
        {
            return Err(Error::ExecutionFactsChanged);
        }
        let current = automatic_selection(self).ok_or(Error::ExecutionFactsChanged)?;
        let eligible: BTreeSet<_> = current.iter().map(String::as_str).collect();
        let group = |item: &crate::PlanItem| {
            now.config
                .append_folder
                .as_deref()
                .or(item.folder_name())
                .map(|s| s.nfc().collect::<String>().to_lowercase())
        };
        let groups = |plan: &Self, ids: &BTreeSet<&str>| -> Result<_, Error> {
            let mut children = BTreeMap::<_, Vec<_>>::new();
            for entry in &plan.snapshot().entries {
                if let Some(dir) = entry.relative_path.split('/').next() {
                    children.entry(dir).or_default().push(entry);
                }
            }
            let mut result = BTreeMap::<String, Vec<_>>::new();
            for item in plan.items() {
                let Some(folder) = group(item) else { continue };
                let mut facts = item.clone();
                facts.item_id.clear();
                let subtree = children.get(item.source().source_name.as_str());
                result.entry(folder).or_default().push(digest(&(
                    facts,
                    subtree,
                    ids.contains(item.item_id()),
                ))?);
            }
            Ok(result)
        };
        let past = groups(prior, &nominated.iter().map(String::as_str).collect())?;
        let present = groups(self, &eligible)?;
        let selected: Vec<_> = self
            .items()
            .iter()
            .filter(|item| {
                eligible.contains(item.item_id())
                    && group(item).is_some_and(|g| past.get(&g) == present.get(&g))
            })
            .map(|item| item.item_id().to_owned())
            .collect();
        if selected.is_empty() {
            return Err(Error::ExecutionFactsChanged);
        }
        ExecutionJournal::validate_selection(self, &selected)?;
        Ok(selected)
    }

    pub fn automatic_decision(
        &self,
        previous: Option<&str>,
        write_enabled: bool,
    ) -> AutomaticDecision<'_> {
        if !write_enabled {
            return AutomaticDecision::Ineligible;
        }
        let Some(ids) = automatic_selection(self) else {
            return AutomaticDecision::Ineligible;
        };
        if previous == Some(self.hash()) {
            AutomaticDecision::Execute(ids)
        } else {
            AutomaticDecision::Observe(self.hash())
        }
    }
}

fn automatic_selection(plan: &OrganizerPlan) -> Option<Vec<String>> {
    if !plan.snapshot().config.auto_execute {
        return None;
    }
    let key = |name: &str| name.nfc().collect::<String>().to_lowercase();
    let trash: BTreeSet<_> = plan
        .snapshot()
        .existing_trash_names
        .iter()
        .map(|name| key(name))
        .collect();
    let mut blocked = BTreeSet::new();
    let mut ready = Vec::new();
    for item in plan.items() {
        if item.status() == ItemStatus::SkipIsolated {
            continue;
        }
        let folder = plan
            .snapshot()
            .config
            .append_folder
            .as_deref()
            .or(item.folder_name())
            .map(&key);
        let eligible = item.status() == ItemStatus::Ready
            && item.files().iter().all(|f| {
                f.source().sha1.is_some()
                    && f.source().size_bytes.parse::<u64>().is_ok_and(|n| n > 0)
            })
            && !(item.remove_source_dir()
                && (trash.contains(&key(&item.source().source_name))
                    || item.cleanup().iter().any(|e| {
                        !e.is_dir
                            && (is_subtitle(&e.name)
                                || plan
                                    .snapshot()
                                    .video_extensions
                                    .iter()
                                    .any(|ext| ext.eq_ignore_ascii_case(extension(&e.name))))
                    })));
        if let Some(folder) = folder {
            if eligible {
                ready.push((folder, item));
            } else {
                blocked.insert(folder);
            }
        }
    }
    let ids: Vec<_> = ready
        .into_iter()
        .filter(|(folder, _)| !blocked.contains(folder))
        .map(|(_, item)| item.item_id().to_owned())
        .collect();
    if ids.is_empty() {
        return None;
    }
    ExecutionJournal::validate_selection(plan, &ids).ok()?;
    Some(ids)
}

impl ExecutionJournal {
    pub fn validate_selection(plan: &OrganizerPlan, selected: &[String]) -> Result<(), Error> {
        commands(plan, selected, None).map(|_| ())
    }
    pub fn new(
        execution_id: String,
        preview_run_id: String,
        plan: &OrganizerPlan,
        selected: Vec<String>,
        baseline: ExecutionWorld,
    ) -> Result<Self, Error> {
        let action = commands(plan, &selected, Some(&baseline))?;
        let snapshot = ExecutionSnapshot {
            version: CURRENT_EXECUTION_VERSION,
            execution_id,
            preview_run_id,
            rule_id: plan
                .snapshot()
                .binding
                .as_ref()
                .ok_or_else(|| invalid("bound preview required"))?
                .rule_id
                .clone(),
            plan_hash: plan.hash().into(),
            selected_item_ids: selected,
            baseline,
            steps: vec![ExecutionStep::default(); action.len()],
            status: Status::Pending,
            failure: None,
        };
        Self::restore(plan, snapshot)
    }

    pub fn restore(plan: &OrganizerPlan, snapshot: ExecutionSnapshot) -> Result<Self, Error> {
        if snapshot.version != CURRENT_EXECUTION_VERSION
            || uuid::Uuid::parse_str(&snapshot.execution_id).is_err()
            || uuid::Uuid::parse_str(&snapshot.preview_run_id).is_err()
            || snapshot.plan_hash != plan.hash()
            || plan
                .snapshot()
                .binding
                .as_ref()
                .is_none_or(|b| b.rule_id != snapshot.rule_id)
        {
            return Err(invalid("journal binding mismatch"));
        }
        let commands = commands(plan, &snapshot.selected_item_ids, Some(&snapshot.baseline))?;
        if commands.len() != snapshot.steps.len() || snapshot.baseline.len() > MAX_ENTRIES {
            return Err(invalid("journal size mismatch"));
        }
        if snapshot.baseline.len()
            + commands
                .iter()
                .filter(|c| matches!(c, ExecutionCommand::CreateDirectory { .. }))
                .count()
            > MAX_ENTRIES
        {
            return Err(Error::WorkLimit);
        }
        let binding = plan
            .snapshot()
            .binding
            .as_ref()
            .ok_or_else(|| invalid("bound preview required"))?;
        let sources: ExecutionWorld = plan
            .snapshot()
            .entries
            .iter()
            .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
            .collect();
        if sources
            .iter()
            .any(|(id, f)| snapshot.baseline.get(id) != Some(f))
        {
            return Err(invalid("source baseline mismatch"));
        }
        let mut targets = Vec::new();
        let mut trash_entries = Vec::new();
        let trash_root = (plan.snapshot().config.cleanup_mode == CleanupMode::MoveToTrashDir)
            .then_some(binding.trash_dir_id.as_deref())
            .flatten();
        let seasons_append = plan.snapshot().config.append_folder.is_some()
            && plan.snapshot().config.layout == Some(super::FolderLayout::Seasons);
        let merge_existing = plan.snapshot().config.merge_existing_folders;
        let inspected_shows: BTreeSet<&str> = if merge_existing {
            plan.snapshot()
                .existing_target_names
                .iter()
                .filter_map(|n| n.split_once('/').map(|(show, _)| show))
                .collect()
        } else {
            BTreeSet::new()
        };
        let mut baseline_shows: BTreeMap<&str, &str> = BTreeMap::new();
        if merge_existing {
            for (id, fact) in &snapshot.baseline {
                if !sources.contains_key(id)
                    && fact.parent_id == binding.target_dir_id
                    && fact.is_dir
                    && inspected_shows.contains(fact.name.as_str())
                {
                    baseline_shows.insert(id.as_str(), fact.name.as_str());
                }
            }
        }
        let mut baseline_seasons: BTreeMap<&str, &str> = BTreeMap::new();
        let mut baseline_merge_seasons: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
        if seasons_append {
            for (id, fact) in &snapshot.baseline {
                if !sources.contains_key(id)
                    && fact.parent_id == binding.target_dir_id
                    && fact.is_dir
                    && super::config::is_season_dir(&fact.name)
                {
                    baseline_seasons.insert(id.as_str(), fact.name.as_str());
                }
            }
        } else if merge_existing {
            for (id, fact) in &snapshot.baseline {
                if !sources.contains_key(id)
                    && fact.is_dir
                    && super::config::is_season_dir(&fact.name)
                    && let Some(&show_name) = baseline_shows.get(fact.parent_id.as_str())
                {
                    baseline_merge_seasons.insert(id.as_str(), (show_name, fact.name.as_str()));
                }
            }
        }
        for (id, fact) in &snapshot.baseline {
            if !canonical_id(id)
                || id == "0"
                || id == &fact.parent_id
                || !fact.valid()
                || id == &binding.source_dir_id
                || id == &binding.target_dir_id
                || trash_root == Some(id.as_str())
            {
                return Err(invalid("invalid baseline fact"));
            }
            if !sources.contains_key(id) {
                if fact.parent_id == binding.target_dir_id {
                    if merge_existing {
                        if inspected_shows.contains(fact.name.as_str()) && !fact.is_dir {
                            return Err(invalid(
                                "matched show entry under library root must be a directory",
                            ));
                        }
                    } else if seasons_append {
                        if fact.is_dir {
                            if !super::config::is_season_dir(&fact.name) {
                                return Err(invalid(
                                    "seasonal append allows only Season XX directories under work folder",
                                ));
                            }
                        } else if fact.sha1.is_none() || super::config::is_season_dir(&fact.name) {
                            return Err(invalid(
                                "seasonal append requires identified files and canonical Season XX directories",
                            ));
                        }
                    } else if plan.snapshot().config.append_folder.is_some()
                        && (fact.is_dir || fact.sha1.is_none())
                    {
                        return Err(invalid(
                            "append requires identified files in a flat archive",
                        ));
                    }
                    targets.push(fact.name.clone());
                } else if let Some(&show_name) = baseline_shows.get(fact.parent_id.as_str()) {
                    if fact.is_dir {
                        if !super::config::is_season_dir(&fact.name) {
                            return Err(invalid(
                                "seasonal merge allows only Season XX directories under matched show",
                            ));
                        }
                    } else if fact.sha1.is_none() || super::config::is_season_dir(&fact.name) {
                        return Err(invalid(
                            "seasonal merge requires identified files and canonical Season XX directories",
                        ));
                    }
                    targets.push(format!("{show_name}/{}", fact.name));
                } else if let Some(&(show_name, season_name)) =
                    baseline_merge_seasons.get(fact.parent_id.as_str())
                {
                    if fact.is_dir || fact.sha1.is_none() {
                        return Err(invalid(
                            "seasonal merge requires identified files inside Season XX directories",
                        ));
                    }
                    targets.push(format!("{show_name}/{season_name}/{}", fact.name));
                } else if let Some(season_name) = baseline_seasons.get(fact.parent_id.as_str()) {
                    if fact.is_dir || fact.sha1.is_none() {
                        return Err(invalid(
                            "seasonal append requires identified files inside Season XX directories",
                        ));
                    }
                    targets.push(format!("{season_name}/{}", fact.name));
                } else if trash_root == Some(fact.parent_id.as_str()) {
                    trash_entries.push(fact.name.clone());
                } else {
                    return Err(invalid("baseline outside roots"));
                }
            }
        }
        targets.sort();
        targets.dedup();
        if targets != plan.snapshot().existing_target_names {
            return Err(invalid("target baseline mismatch"));
        }
        trash_entries.sort();
        trash_entries.dedup();
        if trash_entries != plan.snapshot().existing_trash_names {
            return Err(invalid("trash baseline mismatch"));
        }
        let mut prefix = true;
        let mut deferred = false;
        let mut active = 0;
        let first_unverified = snapshot.steps.iter().position(|s| !s.status.advanced());
        let mut created = BTreeSet::new();
        for (i, step) in snapshot.steps.iter().enumerate() {
            if step.status.advanced() {
                if step.status == StepStatus::Received {
                    deferred = true;
                    if commands[i].cleanup()
                        || commands.get(i + 1).is_none_or(ExecutionCommand::cleanup)
                    {
                        return Err(invalid("receipt crosses verification boundary"));
                    }
                } else if deferred {
                    return Err(invalid("verified after unverified receipt"));
                }
                if !prefix || !step.accepted {
                    return Err(invalid("non-prefix completion"));
                }
            } else {
                if step.status != StepStatus::Pending {
                    let first = first_unverified.ok_or_else(|| invalid("missing dispatch"))?;
                    if i != first + active
                        || step.status != snapshot.steps[first].status
                        || step.accepted != snapshot.steps[first].accepted
                    {
                        return Err(invalid("non-contiguous or inconsistent dispatch"));
                    }
                    active += 1;
                }
                prefix = false;
            }
            if step.status == StepStatus::Pending && step != &ExecutionStep::default() {
                return Err(invalid("pending step has a receipt"));
            }
            if step.status == StepStatus::Refused
                && (step.accepted || step.created_id.is_some() || step.observed_mtime.is_some())
            {
                return Err(invalid("refusal has a success receipt"));
            }
            if let Some(id) = &step.created_id
                && (!matches!(commands[i], ExecutionCommand::CreateDirectory { .. })
                    || !step.accepted
                    || !canonical_id(id)
                    || id == "0"
                    || id == &binding.source_dir_id
                    || id == &binding.target_dir_id
                    || trash_root == Some(id.as_str())
                    || snapshot.baseline.contains_key(id)
                    || !created.insert(id))
            {
                return Err(invalid("invalid create receipt"));
            }
            if matches!(commands[i], ExecutionCommand::CreateDirectory { .. })
                && (step.accepted && step.created_id.is_none() || step.observed_mtime.is_some())
            {
                return Err(invalid("missing create receipt"));
            }
            if step.observed_mtime.as_ref().is_some_and(|time| {
                time::OffsetDateTime::parse(time, &time::format_description::well_known::Rfc3339)
                    .is_err()
            }) {
                return Err(invalid("invalid observation timestamp"));
            }
            if step.status != StepStatus::Verified && step.observed_mtime.is_some() {
                return Err(invalid("unverified timestamp"));
            }
        }
        if let Some(first) = first_unverified
            && active > 1
            && active != batch_len(&commands[first..])
        {
            return Err(invalid("incompatible batch dispatch"));
        }
        if snapshot.status == Status::Completed
            && snapshot
                .steps
                .iter()
                .any(|s| s.status != StepStatus::Verified)
            || snapshot.status == Status::Pending
                && snapshot
                    .steps
                    .iter()
                    .any(|s| s.status != StepStatus::Pending)
            || snapshot
                .steps
                .iter()
                .all(|s| s.status == StepStatus::Verified)
                && snapshot.status != Status::Completed
            || snapshot
                .steps
                .iter()
                .any(|s| s.status == StepStatus::InFlight)
                && !matches!(snapshot.status, Status::Running | Status::NeedsReview)
            || snapshot
                .steps
                .iter()
                .any(|s| s.status == StepStatus::Refused)
                && !matches!(
                    snapshot.status,
                    Status::Failed
                        | Status::PausedRateLimit
                        | Status::NeedsReview
                        | Status::Cancelled
                )
        {
            return Err(invalid("lifecycle mismatch"));
        }
        if snapshot.failure.as_deref().is_some_and(|code| {
            !matches!(
                code,
                "facts_changed"
                    | "uncertain_write"
                    | "upstream_refused"
                    | "rate_limited"
                    | "root_changed"
                    | "read_failed"
                    | "admission_denied"
            )
        }) {
            return Err(invalid("unknown failure classification"));
        }
        match (snapshot.status, snapshot.failure.as_deref()) {
            (Status::Pending | Status::Running | Status::Completed | Status::Cancelled, None)
            | (Status::PausedRateLimit, Some("rate_limited"))
            | (Status::Failed, Some("upstream_refused"))
            | (Status::NeedsReview, Some(_)) => {}
            _ => return Err(invalid("failure classification contradicts lifecycle")),
        }
        if snapshot.status == Status::Failed && active == 0 {
            return Err(invalid("failure lacks definitive refusal"));
        }
        Ok(Self {
            snapshot,
            commands,
            target_root: binding.target_dir_id.clone(),
            trash_root: trash_root.map(str::to_owned),
        })
    }

    /// A checkpoint represents exactly one public state transition. Regenerate
    /// candidates rather than trusting caller-supplied progress or immutable facts.
    pub fn validate_successor(&self, next: &Self) -> Result<(), Error> {
        let identical = |candidate: &Self| candidate.snapshot == next.snapshot;
        let mut candidate = self.clone();
        if let Ok(world) = next.expected(false)
            && candidate.start(&world).is_ok()
            && identical(&candidate)
        {
            return Ok(());
        }
        let mut candidate = self.clone();
        if candidate.dispatch_batch().is_ok() && identical(&candidate) {
            return Ok(());
        }
        let mut candidate = self.clone();
        if candidate.dispatch().is_ok() && identical(&candidate) {
            return Ok(());
        }
        if let Some(index) = self.current_index() {
            let mut candidate = self.clone();
            if candidate
                .receipt(
                    next.snapshot
                        .steps
                        .get(index)
                        .and_then(|s| s.created_id.clone()),
                )
                .is_ok()
                && (identical(&candidate) || (candidate.defer_receipt() && identical(&candidate)))
            {
                return Ok(());
            }
            let mut candidate = self.clone();
            if let Ok(world) = next.expected(false)
                && candidate.observe_after(&world).is_ok()
                && identical(&candidate)
            {
                return Ok(());
            }
            for limited in [false, true] {
                let mut candidate = self.clone();
                if candidate.refused(&self.expected(false)?, limited).is_ok()
                    && identical(&candidate)
                {
                    return Ok(());
                }
            }
            for cancelled in [false, true] {
                let mut candidate = self.clone();
                if candidate
                    .not_sent(&self.expected(false)?, cancelled)
                    .is_ok()
                    && identical(&candidate)
                {
                    return Ok(());
                }
            }
            let mut candidate = self.clone();
            if candidate.rate_limited().is_ok() && identical(&candidate) {
                return Ok(());
            }
        }
        let code = match next.snapshot.failure.as_deref() {
            None => "admission_denied",
            Some("facts_changed") => "facts_changed",
            Some("uncertain_write") => "uncertain_write",
            Some("upstream_refused") => "upstream_refused",
            Some("rate_limited") => "rate_limited",
            Some("root_changed") => "root_changed",
            Some("read_failed") => "read_failed",
            Some("admission_denied") => "admission_denied",
            _ => return Err(invalid("unknown failure classification")),
        };
        let mut candidate = self.clone();
        if candidate.stop(next.snapshot.status, code).is_ok() && identical(&candidate) {
            return Ok(());
        }
        Err(invalid(
            "checkpoint skips a transition or changes immutable facts",
        ))
    }

    pub fn snapshot(&self) -> &ExecutionSnapshot {
        &self.snapshot
    }
    pub fn hash(&self) -> Result<String, Error> {
        digest(&self.snapshot)
    }
    pub fn commands(&self) -> &[ExecutionCommand] {
        &self.commands
    }
    pub fn current_index(&self) -> Option<usize> {
        self.snapshot
            .steps
            .iter()
            .position(|s| !s.status.advanced())
    }
    pub fn current(&self) -> Option<&ExecutionCommand> {
        self.current_index().and_then(|i| self.commands.get(i))
    }
    /// Persisted in-flight steps, including singleton dispatches from older builds.
    pub fn in_flight(&self) -> &[ExecutionCommand] {
        let Some(i) = self.current_index() else {
            return &[];
        };
        let len = self.snapshot.steps[i..]
            .iter()
            .take_while(|s| s.status == StepStatus::InFlight)
            .count();
        &self.commands[i..i + len]
    }

    /// Advance only on a durable success response between ordinary writes.
    /// Cleanup and the last dispatch always require an observation.
    pub(super) fn defer_receipt(&mut self) -> bool {
        let Some(i) = self.current_index() else {
            return false;
        };
        let end = i + self.in_flight().len();
        if end == i
            || !self.snapshot.steps[i].accepted
            || self.commands[i].cleanup()
            || self.commands.get(end).is_none_or(ExecutionCommand::cleanup)
        {
            return false;
        }
        for step in &mut self.snapshot.steps[i..end] {
            step.status = StepStatus::Received;
        }
        true
    }

    pub fn move_parent(&self, step: Option<usize>) -> Result<&str, Error> {
        self.move_parent_for(step, None)
    }

    pub fn move_parent_for<'a>(
        &'a self,
        step: Option<usize>,
        target_dir_id: Option<&'a str>,
    ) -> Result<&'a str, Error> {
        match (step, target_dir_id) {
            (Some(index), None) => self.directory_id(index),
            (None, Some(id)) => Ok(id),
            (None, None) => Ok(&self.target_root),
            (Some(_), Some(_)) => Err(invalid("conflicting move parent")),
        }
    }

    pub fn directory_id(&self, index: usize) -> Result<&str, Error> {
        self.snapshot
            .steps
            .get(index)
            .filter(|s| s.status.advanced())
            .and_then(|s| s.created_id.as_deref())
            .ok_or_else(|| invalid("unverified directory reference"))
    }

    pub fn expected(&self, include_current: bool) -> Result<ExecutionWorld, Error> {
        let mut world = self.snapshot.baseline.clone();
        for (i, command) in self.commands.iter().enumerate() {
            let step = &self.snapshot.steps[i];
            if !step.status.advanced() && !(include_current && step.status == StepStatus::InFlight)
            {
                break;
            }
            match command {
                ExecutionCommand::CreateDirectory {
                    parent_id,
                    parent_step,
                    name,
                } => {
                    let parent_id = match parent_step {
                        Some(index) => self.directory_id(*index)?.to_owned(),
                        None => parent_id.clone(),
                    };
                    let id = step
                        .created_id
                        .as_ref()
                        .ok_or_else(|| invalid("unknown created directory identity"))?;
                    if world
                        .insert(
                            id.clone(),
                            ExecutionFact {
                                parent_id: parent_id.clone(),
                                name: name.clone(),
                                is_dir: true,
                                size_bytes: "0".into(),
                                sha1: None,
                                mtime: None,
                            },
                        )
                        .is_some()
                    {
                        return Err(invalid("created ID reused"));
                    }
                }
                ExecutionCommand::MoveFile {
                    file_id,
                    directory_step,
                    target_dir_id,
                } => {
                    let fact = world
                        .get_mut(file_id)
                        .ok_or_else(|| invalid("missing planned file"))?;
                    fact.parent_id = self
                        .move_parent_for(*directory_step, target_dir_id.as_deref())?
                        .into();
                    if step.status == StepStatus::Verified {
                        fact.mtime = step.observed_mtime.clone();
                    }
                }
                ExecutionCommand::RenameFile { file_id, name, .. } => {
                    let fact = world
                        .get_mut(file_id)
                        .ok_or_else(|| invalid("missing planned file"))?;
                    fact.name = name.clone();
                    if step.status == StepStatus::Verified {
                        fact.mtime = step.observed_mtime.clone();
                    }
                }
                ExecutionCommand::Recycle { file_id, parent_id } => {
                    if !step.accepted {
                        return Err(invalid("recycle requires an explicit receipt"));
                    }
                    check_recycle(&world, file_id, parent_id)?;
                    world.remove(file_id);
                }
                ExecutionCommand::MoveToTrash {
                    file_id,
                    trash_dir_id,
                } => {
                    let fact = world
                        .get_mut(file_id)
                        .ok_or_else(|| invalid("missing planned source directory"))?;
                    if !fact.is_dir {
                        return Err(invalid("move to trash requires a directory"));
                    }
                    fact.parent_id = trash_dir_id.clone();
                }
            }
        }
        Ok(world)
    }
    /// Only a subset of the accepted recycle IDs may still be visible. A changed
    /// survivor, unrelated disappearance or new entry is not propagation delay.
    pub fn recycle_pending(&self, actual: &ExecutionWorld) -> bool {
        let Some(i) = self.current_index() else {
            return false;
        };
        if !self.snapshot.steps[i].accepted
            || !matches!(self.current(), Some(ExecutionCommand::Recycle { .. }))
        {
            return false;
        }
        let ids: BTreeSet<_> = self
            .in_flight()
            .iter()
            .filter_map(|command| match command {
                ExecutionCommand::Recycle { file_id, .. } => Some(file_id),
                _ => None,
            })
            .collect();
        if !ids.iter().any(|id| actual.contains_key(*id)) {
            return false;
        }
        let Ok(before) = self.expected(false) else {
            return false;
        };
        actual
            .iter()
            .all(|(id, f)| f.valid() && before.get(id).is_some_and(|old| old.matches(f, false)))
            && before
                .keys()
                .all(|id| ids.contains(id) || actual.contains_key(id))
    }

    pub(super) fn recycling_directory(&self) -> bool {
        self.current_index().is_some_and(|i| {
            self.commands[i..i+batch_len(&self.commands[i..])].iter().any(|cmd| matches!(cmd,
                ExecutionCommand::Recycle{file_id,..} if self.snapshot.baseline.get(file_id).is_some_and(|f|f.is_dir)))
        })
    }

    pub fn check_before(&self, actual: &ExecutionWorld) -> Result<(), Error> {
        self.check(actual, false)?;
        if let Some(i) = self.current_index() {
            for cmd in &self.commands[i..i + batch_len(&self.commands[i..])] {
                if let ExecutionCommand::Recycle { file_id, parent_id } = cmd {
                    check_recycle(actual, file_id, parent_id)?;
                }
            }
        }
        Ok(())
    }
    /// Every created directory and every destination of a move must be read.
    pub fn archive_directories(&self) -> Result<BTreeSet<String>, Error> {
        let mut dirs = BTreeSet::new();
        for (i, cmd) in self.commands.iter().enumerate() {
            match cmd {
                ExecutionCommand::CreateDirectory { .. } => {
                    dirs.insert(self.directory_id(i)?.to_owned());
                }
                ExecutionCommand::MoveFile {
                    directory_step,
                    target_dir_id,
                    ..
                }
                | ExecutionCommand::RenameFile {
                    directory_step,
                    target_dir_id,
                    ..
                } => {
                    dirs.insert(
                        self.move_parent_for(*directory_step, target_dir_id.as_deref())?
                            .to_owned(),
                    );
                }
                _ => return Err(invalid("cleanup requires complete observation")),
            }
        }
        Ok(dirs)
    }

    fn check(&self, actual: &ExecutionWorld, after: bool) -> Result<(), Error> {
        self.compare(actual, after, self.expected(after)?)
    }

    fn compare(
        &self,
        actual: &ExecutionWorld,
        after: bool,
        expected: ExecutionWorld,
    ) -> Result<(), Error> {
        // Only writes not yet checked can legitimately change file mtimes.
        let modified: BTreeSet<_> = self
            .commands
            .iter()
            .zip(&self.snapshot.steps)
            .filter(|(_, s)| {
                s.status == StepStatus::Received || (after && s.status == StepStatus::InFlight)
            })
            .filter_map(|(c, _)| match c {
                ExecutionCommand::MoveFile { file_id, .. }
                | ExecutionCommand::RenameFile { file_id, .. } => Some(file_id.as_str()),
                _ => None,
            })
            .collect();
        if expected.len() != actual.len()
            || expected.iter().any(|(id, fact)| {
                actual.get(id).is_none_or(|other| {
                    !other.valid() || !fact.matches(other, modified.contains(id.as_str()))
                })
            })
        {
            return Err(Error::ExecutionFactsChanged);
        }
        Ok(())
    }
    pub fn start(&mut self, actual: &ExecutionWorld) -> Result<(), Error> {
        self.check_before(actual)?;
        if !matches!(
            self.snapshot.status,
            Status::Pending
                | Status::Running
                | Status::Cancelled
                | Status::PausedRateLimit
                | Status::NeedsReview
        ) || self
            .snapshot
            .steps
            .iter()
            .any(|s| s.status == StepStatus::InFlight)
        {
            return Err(invalid("reconciliation required"));
        }
        self.verify_prefix(self.current_index().unwrap_or(self.commands.len()), actual);
        self.snapshot.status = Status::Running;
        self.snapshot.failure = None;
        for step in &mut self.snapshot.steps {
            if step.status == StepStatus::Refused {
                *step = ExecutionStep::default();
            }
        }
        Ok(())
    }
    pub(super) fn dispatch_batch(&mut self) -> Result<(), Error> {
        self.dispatch()?;
        let i = self.current_index().ok_or_else(|| invalid("no dispatch"))?;
        for step in &mut self.snapshot.steps[i + 1..i + batch_len(&self.commands[i..])] {
            step.status = StepStatus::InFlight;
        }
        Ok(())
    }
    pub fn dispatch(&mut self) -> Result<(), Error> {
        if self.snapshot.status != Status::Running {
            return Err(invalid("execution not running"));
        }
        let index = self
            .current_index()
            .ok_or_else(|| invalid("execution already complete"))?;
        if self.snapshot.steps[index].status != StepStatus::Pending {
            return Err(invalid("write already dispatched"));
        }
        self.snapshot.steps[index].status = StepStatus::InFlight;
        Ok(())
    }
    pub fn receipt(&mut self, created_id: Option<String>) -> Result<(), Error> {
        let index = self
            .current_index()
            .ok_or_else(|| invalid("no current dispatch"))?;
        if self.snapshot.steps[index].status != StepStatus::InFlight
            || self.snapshot.steps[index].accepted
        {
            return Err(invalid("invalid receipt transition"));
        }
        if matches!(
            self.commands[index],
            ExecutionCommand::CreateDirectory { .. }
        ) != created_id.is_some()
        {
            return Err(invalid("receipt kind mismatch"));
        }
        if let Some(id) = &created_id
            && (!canonical_id(id)
                || id == "0"
                || id == &self.target_root
                || self.trash_root.as_deref() == Some(id.as_str())
                || self.snapshot.baseline.contains_key(id)
                || self.snapshot.baseline.values().any(|f| &f.parent_id == id)
                || self
                    .snapshot
                    .steps
                    .iter()
                    .any(|s| s.created_id.as_ref() == Some(id)))
        {
            return Err(invalid("receipt ID reused or invalid"));
        }
        let end = index + self.in_flight().len();
        for step in &mut self.snapshot.steps[index..end] {
            step.accepted = true;
        }
        self.snapshot.steps[index].created_id = created_id;
        Ok(())
    }
    /// May reconcile a dispatched batch by exact effect; never replays the write.
    pub fn observe_after(&mut self, actual: &ExecutionWorld) -> Result<(), Error> {
        let index = self
            .current_index()
            .ok_or_else(|| invalid("no current dispatch"))?;
        if !matches!(self.snapshot.status, Status::Running | Status::NeedsReview)
            || self.snapshot.steps[index].status != StepStatus::InFlight
        {
            return Err(invalid("no in-flight write"));
        }
        self.check(actual, true)?;
        self.finish_batch(index, actual);
        Ok(())
    }

    pub(super) fn observe_archive(&mut self, actual: &ExecutionWorld) -> Result<(), Error> {
        let index = self
            .current_index()
            .ok_or_else(|| invalid("missing final dispatch"))?;
        if self.snapshot.status != Status::Running
            || !self.snapshot.steps[index].accepted
            || index + self.in_flight().len() != self.commands.len()
        {
            return Err(invalid("not the last accepted write"));
        }
        let dirs = self.archive_directories()?;
        let mut expected = self.expected(true)?;
        expected.retain(|_, fact| dirs.contains(&fact.parent_id));
        self.compare(actual, true, expected)?;
        self.finish_batch(index, actual);
        Ok(())
    }

    fn finish_batch(&mut self, index: usize, actual: &ExecutionWorld) {
        let end = index + self.in_flight().len();
        self.verify_prefix(end, actual);
        self.snapshot.failure = None;
        self.snapshot.status = if self.current_index().is_none() {
            Status::Completed
        } else {
            Status::Running
        };
    }

    fn verify_prefix(&mut self, end: usize, actual: &ExecutionWorld) {
        for index in 0..end {
            if self.snapshot.steps[index].status == StepStatus::Verified {
                continue;
            }
            let mtime = match &self.commands[index] {
                ExecutionCommand::MoveFile { file_id, .. }
                | ExecutionCommand::RenameFile { file_id, .. } => {
                    actual.get(file_id).and_then(|f| f.mtime.clone())
                }
                _ => None,
            };
            let step = &mut self.snapshot.steps[index];
            step.accepted = true;
            step.status = StepStatus::Verified;
            step.observed_mtime = mtime;
        }
    }
    pub fn stop(&mut self, status: Status, code: &'static str) -> Result<(), Error> {
        if matches!(self.snapshot.status, Status::Completed | Status::Failed) {
            return Err(invalid("terminal journal cannot be stopped"));
        }
        if !matches!(
            status,
            Status::NeedsReview | Status::Failed | Status::PausedRateLimit | Status::Cancelled
        ) {
            return Err(invalid("invalid stop state"));
        }
        if status != Status::NeedsReview
            && self
                .snapshot
                .steps
                .iter()
                .any(|s| s.status == StepStatus::InFlight)
        {
            return Err(invalid("cannot stop an unresolved dispatch without review"));
        }
        if !matches!(
            code,
            "facts_changed"
                | "uncertain_write"
                | "upstream_refused"
                | "rate_limited"
                | "root_changed"
                | "read_failed"
                | "admission_denied"
        ) {
            return Err(invalid("unknown failure classification"));
        }
        if status == Status::Failed
            && (code != "upstream_refused"
                || !self
                    .snapshot
                    .steps
                    .iter()
                    .any(|s| s.status == StepStatus::Refused))
            || status == Status::PausedRateLimit && code != "rate_limited"
        {
            return Err(invalid("stop classification mismatch"));
        }
        self.snapshot.status = status;
        self.snapshot.failure = if status == Status::Cancelled {
            None
        } else {
            Some(code.into())
        };
        Ok(())
    }
    /// The transport explicitly declined before dispatching HTTP. This is not
    /// available for a timeout, lost response or any possibly sent request.
    pub fn not_sent(&mut self, actual: &ExecutionWorld, cancelled: bool) -> Result<(), Error> {
        self.check_before(actual)?;
        let index = self
            .current_index()
            .ok_or_else(|| invalid("no current dispatch"))?;
        if self.snapshot.steps[index].status != StepStatus::InFlight
            || self.snapshot.steps[index].accepted
        {
            return Err(invalid("cannot withdraw an accepted dispatch"));
        }
        let end = index + self.in_flight().len();
        self.snapshot.steps[index..end].fill(ExecutionStep::default());
        self.stop(
            if cancelled {
                Status::Cancelled
            } else {
                Status::NeedsReview
            },
            "admission_denied",
        )
    }
    /// Only a definitive rejection plus unchanged tree permits returning to pending.
    pub fn refused(&mut self, actual: &ExecutionWorld, rate_limited: bool) -> Result<(), Error> {
        self.check_before(actual)?;
        let index = self
            .current_index()
            .ok_or_else(|| invalid("no current dispatch"))?;
        if self.snapshot.steps[index].status != StepStatus::InFlight
            || self.snapshot.steps[index].accepted
        {
            return Err(invalid("invalid refusal transition"));
        }
        if rate_limited {
            self.rate_limited()
        } else {
            self.refuse_batch(index);
            self.stop(Status::Failed, "upstream_refused")
        }
    }
    fn refuse_batch(&mut self, index: usize) {
        let end = index + self.in_flight().len();
        for step in &mut self.snapshot.steps[index..end] {
            step.status = StepStatus::Refused;
        }
    }
    /// A definite 429 is persisted immediately. Verification waits until the
    /// shared cooldown permits reads; explicit start checks the unchanged tree.
    pub fn rate_limited(&mut self) -> Result<(), Error> {
        let index = self
            .current_index()
            .ok_or_else(|| invalid("no current dispatch"))?;
        if self.snapshot.steps[index].status != StepStatus::InFlight
            || self.snapshot.steps[index].accepted
        {
            return Err(invalid("invalid rate-limit transition"));
        }
        self.refuse_batch(index);
        self.stop(Status::PausedRateLimit, "rate_limited")
    }
}
