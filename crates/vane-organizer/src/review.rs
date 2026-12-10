//! Current layout evidence is separate from the original uncertain write journal.
use crate::enums::{
    OrganizerExecutionEnvironment as Environment, OrganizerExecutionStatus as Status,
    OrganizerStepStatus as StepStatus,
};
use crate::{ExecutionCommand, ExecutionFact, ExecutionJournal, ExecutionWorld, model::digest};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

#[path = "review_contents.rs"]
mod contents;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewPosition {
    Before,
    After,
    CurrentLocation,
    CurrentDirectory,
    CurrentDirectoryLocation,
    CurrentDirectoryContents,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMode {
    #[default]
    PlannedLayout,
    CurrentLocation,
    CurrentDirectory,
    CurrentDirectoryLocation,
    CurrentDirectoryContents,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ReviewOptions<'a> {
    pub mode: ReviewMode,
    pub directory: Option<&'a str>,
}
impl<'a> From<Option<&'a str>> for ReviewOptions<'a> {
    fn from(directory: Option<&'a str>) -> Self {
        Self {
            mode: ReviewMode::PlannedLayout,
            directory,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewedLocation {
    pub parent_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryIdentitySource {
    Receipt,
    Operator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewedDirectory {
    pub id: String,
    pub source: DirectoryIdentitySource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewedDirectoryFile {
    pub id: String,
    pub name: String,
    pub size_bytes: String,
    pub sha1: String,
    pub mtime: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewSnapshot {
    pub version: u8,
    pub execution_id: String,
    pub preview_run_id: String,
    pub rule_id: String,
    pub environment: String,
    pub revision: i64,
    pub journal_hash: String,
    pub step: u32,
    pub position: ReviewPosition,
    pub directory: Option<ReviewedDirectory>,
    pub observed_mtime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<ReviewedLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<ReviewedDirectoryFile>>,
    pub world_hash: String,
    #[serde(with = "time::serde::rfc3339")]
    pub observed_started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub observed_finished_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReviewError {
    #[error("organizer review requires one unresolved write")]
    Ineligible,
    #[error("organizer review directory identity is invalid")]
    InvalidIdentity,
    #[error("organizer review requires an explicitly identified directory")]
    NeedsDirectoryIdentity,
    #[error("organizer review world is incomplete or differs from the original plan")]
    WorldChanged,
    #[error("organizer review snapshot is invalid or belongs to another execution")]
    InvalidSnapshot,
}

pub struct ObservedWorld {
    world: ExecutionWorld,
    started: OffsetDateTime,
    finished: OffsetDateTime,
}

/// Checked traversal authority, derived only from the original unresolved step.
pub struct ReviewSubject {
    journal: ExecutionJournal,
    current_directory: Option<String>,
    directory_scope: DirectoryReviewScope,
}
enum DirectoryReviewScope {
    Planned,
    OriginalParent,
    ScannedParents,
    OriginalLayout,
}
impl ReviewSubject {
    pub fn journal(&self) -> &ExecutionJournal {
        &self.journal
    }
    pub(crate) fn current_directory(&self) -> Option<&str> {
        self.current_directory.as_deref()
    }
    /// Candidate traversal is authorized only by the original checked journal.
    pub(crate) fn directory_matches(
        &self,
        id: &str,
        known: &ExecutionFact,
        observed: &ExecutionFact,
    ) -> bool {
        let mut identity = known.clone();
        if self.current_directory() == Some(id) {
            match self.directory_scope {
                DirectoryReviewScope::Planned => return false,
                DirectoryReviewScope::OriginalParent => {}
                DirectoryReviewScope::OriginalLayout => {
                    return known.is_dir
                        && observed.is_dir
                        && observed.valid()
                        && known.matches(observed, false);
                }
                DirectoryReviewScope::ScannedParents => {
                    if !self.journal.permits_review_parent(&observed.parent_id) {
                        return false;
                    }
                    identity.parent_id = observed.parent_id.clone();
                }
            }
            identity.name = observed.name.clone();
        }
        known.is_dir && observed.is_dir && observed.valid() && identity.matches(observed, false)
    }
    pub(crate) fn after(&self) -> bool {
        !matches!(
            self.journal.current(),
            Some(ExecutionCommand::CreateDirectory { .. })
        ) || self
            .journal
            .current_index()
            .is_some_and(|i| self.journal.snapshot().steps[i].created_id.is_some())
    }
}
impl ObservedWorld {
    /// Adapters must finish the bounded scan; a prefix must never reach this port.
    pub fn new(
        world: ExecutionWorld,
        started: OffsetDateTime,
        finished: OffsetDateTime,
    ) -> Result<Self, ReviewError> {
        if world.len() > crate::MAX_ENTRIES.saturating_mul(2) || started > finished {
            return Err(ReviewError::WorldChanged);
        }
        Ok(Self {
            world,
            started,
            finished,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionReview(ReviewSnapshot);
impl ExecutionReview {
    fn index(journal: &ExecutionJournal) -> Result<usize, ReviewError> {
        let index = journal.current_index().ok_or(ReviewError::Ineligible)?;
        let state = journal.snapshot();
        if !matches!(state.status, Status::Running | Status::NeedsReview)
            || state.steps[index].status != StepStatus::InFlight
            || state
                .steps
                .iter()
                .filter(|step| step.status == StepStatus::InFlight)
                .count()
                != 1
        {
            return Err(ReviewError::Ineligible);
        }
        Ok(index)
    }

    /// The provisional receipt is only a scan reference. It never replaces the journal.
    pub fn scan_subject(
        journal: &ExecutionJournal,
        directory: Option<&str>,
    ) -> Result<ExecutionJournal, ReviewError> {
        Self::index(journal)?;
        let mut subject = journal.clone();
        if let Some(id) = directory {
            if !matches!(journal.current(), Some(ExecutionCommand::CreateDirectory { parent_id, .. }) if parent_id != id)
            {
                return Err(ReviewError::InvalidIdentity);
            }
            subject
                .receipt(Some(id.into()))
                .map_err(|_| ReviewError::InvalidIdentity)?;
        }
        Ok(subject)
    }

    pub fn observe(
        journal: &ExecutionJournal,
        environment: Environment,
        revision: i64,
        observation: ObservedWorld,
        directory: Option<&str>,
    ) -> Result<Self, ReviewError> {
        if revision < 0 {
            return Err(ReviewError::InvalidSnapshot);
        }
        let index = Self::index(journal)?;
        let mut subject = Self::scan_subject(journal, directory)?;
        let identity = subject.snapshot().steps[index]
            .created_id
            .as_ref()
            .map(|id| ReviewedDirectory {
                id: id.clone(),
                source: if directory.is_some() {
                    DirectoryIdentitySource::Operator
                } else {
                    DirectoryIdentitySource::Receipt
                },
            });
        let position = if journal.check_before(&observation.world).is_ok() {
            if directory.is_some() {
                return Err(ReviewError::InvalidIdentity);
            }
            ReviewPosition::Before
        } else {
            if matches!(
                subject.current(),
                Some(ExecutionCommand::CreateDirectory { .. })
            ) && identity.is_none()
            {
                return Err(ReviewError::NeedsDirectoryIdentity);
            }
            subject
                .observe_after(&observation.world)
                .map_err(|_| ReviewError::WorldChanged)?;
            ReviewPosition::After
        };
        let observed_mtime = if position == ReviewPosition::After {
            match journal.current() {
                Some(
                    ExecutionCommand::MoveFile { file_id, .. }
                    | ExecutionCommand::RenameFile { file_id, .. },
                ) => observation
                    .world
                    .get(file_id)
                    .and_then(|fact| fact.mtime.clone()),
                _ => None,
            }
        } else {
            None
        };
        Ok(Self(ReviewSnapshot {
            version: 1,
            execution_id: journal.snapshot().execution_id.clone(),
            preview_run_id: journal.snapshot().preview_run_id.clone(),
            rule_id: journal.snapshot().rule_id.clone(),
            environment: environment.as_str().into(),
            revision,
            journal_hash: journal.hash().map_err(|_| ReviewError::InvalidSnapshot)?,
            step: u32::try_from(index).map_err(|_| ReviewError::InvalidSnapshot)?,
            position,
            directory: identity,
            observed_mtime,
            location: None,
            files: None,
            world_hash: world_hash(&observation.world)?,
            observed_started_at: observation.started,
            observed_finished_at: observation.finished,
        }))
    }

    fn file_id(journal: &ExecutionJournal) -> Result<&str, ReviewError> {
        Self::index(journal)?;
        match journal.current() {
            Some(
                ExecutionCommand::MoveFile { file_id, .. }
                | ExecutionCommand::RenameFile { file_id, .. },
            ) => Ok(file_id),
            _ => Err(ReviewError::Ineligible),
        }
    }

    pub(crate) fn qualify_options(
        journal: &ExecutionJournal,
        options: ReviewOptions<'_>,
    ) -> Result<ReviewSubject, ReviewError> {
        if options.mode == ReviewMode::CurrentLocation {
            Self::file_id(journal)?;
            if options.directory.is_some() {
                return Err(ReviewError::InvalidIdentity);
            }
        }
        if matches!(
            options.mode,
            ReviewMode::CurrentDirectory
                | ReviewMode::CurrentDirectoryLocation
                | ReviewMode::CurrentDirectoryContents
        ) && !matches!(
            journal.current(),
            Some(ExecutionCommand::CreateDirectory { .. })
        ) {
            return Err(ReviewError::Ineligible);
        }
        let subject = Self::scan_subject(journal, options.directory)?;
        let current_directory = if matches!(
            options.mode,
            ReviewMode::CurrentDirectory
                | ReviewMode::CurrentDirectoryLocation
                | ReviewMode::CurrentDirectoryContents
        ) {
            Some(
                subject.snapshot().steps[Self::index(journal)?]
                    .created_id
                    .clone()
                    .ok_or(ReviewError::NeedsDirectoryIdentity)?,
            )
        } else {
            None
        };
        Ok(ReviewSubject {
            journal: subject,
            current_directory,
            directory_scope: match options.mode {
                ReviewMode::CurrentDirectory => DirectoryReviewScope::OriginalParent,
                ReviewMode::CurrentDirectoryLocation => DirectoryReviewScope::ScannedParents,
                ReviewMode::CurrentDirectoryContents => DirectoryReviewScope::OriginalLayout,
                _ => DirectoryReviewScope::Planned,
            },
        })
    }

    /// Accept only the empty created directory's current name at its original parent.
    pub fn observe_current_directory(
        journal: &ExecutionJournal,
        environment: Environment,
        revision: i64,
        observation: ObservedWorld,
        directory: Option<&str>,
    ) -> Result<Self, ReviewError> {
        Self::observe_directory(
            journal,
            environment,
            revision,
            observation,
            ReviewOptions {
                mode: ReviewMode::CurrentDirectory,
                directory,
            },
        )
    }

    /// Accept the empty candidate only within the original checked parent scope.
    pub fn observe_current_directory_location(
        journal: &ExecutionJournal,
        environment: Environment,
        revision: i64,
        observation: ObservedWorld,
        directory: Option<&str>,
    ) -> Result<Self, ReviewError> {
        Self::observe_directory(
            journal,
            environment,
            revision,
            observation,
            ReviewOptions {
                mode: ReviewMode::CurrentDirectoryLocation,
                directory,
            },
        )
    }

    fn observe_directory(
        journal: &ExecutionJournal,
        environment: Environment,
        revision: i64,
        observation: ObservedWorld,
        options: ReviewOptions<'_>,
    ) -> Result<Self, ReviewError> {
        if revision < 0 {
            return Err(ReviewError::InvalidSnapshot);
        }
        let subject = Self::qualify_options(journal, options)?;
        let id = subject
            .current_directory()
            .ok_or(ReviewError::NeedsDirectoryIdentity)?;
        let mut expected = subject
            .journal()
            .expected(true)
            .map_err(|_| ReviewError::InvalidSnapshot)?;
        let original = expected.get_mut(id).ok_or(ReviewError::InvalidSnapshot)?;
        let observed = observation.world.get(id).ok_or(ReviewError::WorldChanged)?;
        if !subject.directory_matches(id, original, observed) {
            return Err(ReviewError::WorldChanged);
        }
        original.parent_id = observed.parent_id.clone();
        original.name = observed.name.clone();
        if expected.len() != observation.world.len()
            || expected.iter().any(|(id, fact)| {
                observation
                    .world
                    .get(id)
                    .is_none_or(|other| !other.valid() || !fact.matches(other, false))
            })
            || observation.world.values().any(|fact| fact.parent_id == id)
        {
            return Err(ReviewError::WorldChanged);
        }
        Ok(Self(ReviewSnapshot {
            version: if options.mode == ReviewMode::CurrentDirectoryLocation {
                4
            } else {
                3
            },
            execution_id: journal.snapshot().execution_id.clone(),
            preview_run_id: journal.snapshot().preview_run_id.clone(),
            rule_id: journal.snapshot().rule_id.clone(),
            environment: environment.as_str().into(),
            revision,
            journal_hash: journal.hash().map_err(|_| ReviewError::InvalidSnapshot)?,
            step: u32::try_from(Self::index(journal)?).map_err(|_| ReviewError::InvalidSnapshot)?,
            position: if options.mode == ReviewMode::CurrentDirectoryLocation {
                ReviewPosition::CurrentDirectoryLocation
            } else {
                ReviewPosition::CurrentDirectory
            },
            directory: Some(ReviewedDirectory {
                id: id.into(),
                source: if options.directory.is_some() {
                    DirectoryIdentitySource::Operator
                } else {
                    DirectoryIdentitySource::Receipt
                },
            }),
            observed_mtime: None,
            location: Some(ReviewedLocation {
                parent_id: observed.parent_id.clone(),
                name: observed.name.clone(),
            }),
            files: None,
            world_hash: world_hash(&observation.world)?,
            observed_started_at: observation.started,
            observed_finished_at: observation.finished,
        }))
    }

    /// Only the unresolved file's location and valid mtime may differ. The
    /// entire original scanned world and verified prefix still have to match.
    pub fn observe_current_location(
        journal: &ExecutionJournal,
        environment: Environment,
        revision: i64,
        observation: ObservedWorld,
    ) -> Result<Self, ReviewError> {
        if revision < 0 {
            return Err(ReviewError::InvalidSnapshot);
        }
        let file_id = Self::file_id(journal)?;
        let mut expected = journal
            .expected(false)
            .map_err(|_| ReviewError::InvalidSnapshot)?;
        let original = expected.get(file_id).ok_or(ReviewError::InvalidSnapshot)?;
        let observed = observation
            .world
            .get(file_id)
            .ok_or(ReviewError::WorldChanged)?;
        if !observed.valid()
            || observed.is_dir
            || original.is_dir
            || observed.size_bytes != original.size_bytes
            || observed.sha1 != original.sha1
            || !journal.permits_review_parent(&observed.parent_id)
        {
            return Err(ReviewError::WorldChanged);
        }
        let location = ReviewedLocation {
            parent_id: observed.parent_id.clone(),
            name: observed.name.clone(),
        };
        let observed_mtime = observed.mtime.clone();
        expected.insert(file_id.into(), observed.clone());
        if expected.len() != observation.world.len()
            || expected.iter().any(|(id, fact)| {
                observation
                    .world
                    .get(id)
                    .is_none_or(|other| !other.valid() || !fact.matches(other, false))
            })
        {
            return Err(ReviewError::WorldChanged);
        }
        Ok(Self(ReviewSnapshot {
            version: 2,
            execution_id: journal.snapshot().execution_id.clone(),
            preview_run_id: journal.snapshot().preview_run_id.clone(),
            rule_id: journal.snapshot().rule_id.clone(),
            environment: environment.as_str().into(),
            revision,
            journal_hash: journal.hash().map_err(|_| ReviewError::InvalidSnapshot)?,
            step: u32::try_from(Self::index(journal)?).map_err(|_| ReviewError::InvalidSnapshot)?,
            position: ReviewPosition::CurrentLocation,
            directory: None,
            observed_mtime,
            location: Some(location),
            files: None,
            world_hash: world_hash(&observation.world)?,
            observed_started_at: observation.started,
            observed_finished_at: observation.finished,
        }))
    }

    /// Restore by reconstructing the entire permitted layout from the original journal.
    pub fn restore(
        journal: &ExecutionJournal,
        environment: Environment,
        revision: i64,
        snapshot: ReviewSnapshot,
    ) -> Result<Self, ReviewError> {
        if (snapshot.version == 5) != snapshot.files.is_some()
            || !matches!(
                (
                    snapshot.version,
                    snapshot.position,
                    &snapshot.location,
                    &snapshot.directory
                ),
                (1, ReviewPosition::Before | ReviewPosition::After, None, _)
                    | (2, ReviewPosition::CurrentLocation, Some(_), None)
                    | (3, ReviewPosition::CurrentDirectory, Some(_), Some(_))
                    | (
                        4,
                        ReviewPosition::CurrentDirectoryLocation,
                        Some(_),
                        Some(_)
                    )
                    | (
                        5,
                        ReviewPosition::CurrentDirectoryContents,
                        Some(_),
                        Some(_)
                    )
            )
            || snapshot.execution_id != journal.snapshot().execution_id
            || snapshot.preview_run_id != journal.snapshot().preview_run_id
            || snapshot.rule_id != journal.snapshot().rule_id
            || snapshot.environment != environment.as_str()
            || snapshot.revision != revision
            || snapshot.journal_hash != journal.hash().map_err(|_| ReviewError::InvalidSnapshot)?
            || usize::try_from(snapshot.step).ok() != Some(Self::index(journal)?)
        {
            return Err(ReviewError::InvalidSnapshot);
        }
        let directory = snapshot
            .directory
            .as_ref()
            .filter(|d| d.source == DirectoryIdentitySource::Operator)
            .map(|d| d.id.as_str());
        let subject = Self::scan_subject(journal, directory)?;
        let mut world = match snapshot.position {
            ReviewPosition::Before => journal.expected(false),
            ReviewPosition::After => subject.expected(true),
            ReviewPosition::CurrentLocation => journal.expected(false),
            ReviewPosition::CurrentDirectory
            | ReviewPosition::CurrentDirectoryLocation
            | ReviewPosition::CurrentDirectoryContents => subject.expected(true),
        }
        .map_err(|_| ReviewError::InvalidSnapshot)?;
        if matches!(
            snapshot.position,
            ReviewPosition::CurrentDirectory
                | ReviewPosition::CurrentDirectoryLocation
                | ReviewPosition::CurrentDirectoryContents
        ) {
            if snapshot.observed_mtime.is_some() {
                return Err(ReviewError::InvalidSnapshot);
            }
            let id = snapshot
                .directory
                .as_ref()
                .ok_or(ReviewError::InvalidSnapshot)?
                .id
                .as_str();
            let fact = world.get_mut(id).ok_or(ReviewError::InvalidSnapshot)?;
            let location = snapshot
                .location
                .as_ref()
                .ok_or(ReviewError::InvalidSnapshot)?;
            fact.parent_id = location.parent_id.clone();
            fact.name = location.name.clone();
            if snapshot.position == ReviewPosition::CurrentDirectoryContents {
                Self::restore_contents(&mut world, &snapshot)?;
            }
        } else if snapshot.position == ReviewPosition::CurrentLocation {
            let file = world
                .get_mut(Self::file_id(journal)?)
                .ok_or(ReviewError::InvalidSnapshot)?;
            let location = snapshot
                .location
                .as_ref()
                .ok_or(ReviewError::InvalidSnapshot)?;
            file.parent_id = location.parent_id.clone();
            file.name = location.name.clone();
            file.mtime = snapshot.observed_mtime.clone();
        } else if snapshot.position == ReviewPosition::After {
            match journal.current() {
                Some(
                    ExecutionCommand::MoveFile { file_id, .. }
                    | ExecutionCommand::RenameFile { file_id, .. },
                ) => {
                    world
                        .get_mut(file_id)
                        .ok_or(ReviewError::InvalidSnapshot)?
                        .mtime = snapshot.observed_mtime.clone();
                }
                _ if snapshot.observed_mtime.is_some() => return Err(ReviewError::InvalidSnapshot),
                _ => {}
            }
        } else if snapshot.observed_mtime.is_some() {
            return Err(ReviewError::InvalidSnapshot);
        }
        let observed = ObservedWorld::new(
            world,
            snapshot.observed_started_at,
            snapshot.observed_finished_at,
        )?;
        let restored = if snapshot.position == ReviewPosition::CurrentDirectoryContents {
            Self::observe_current_directory_contents(
                journal,
                environment,
                revision,
                observed,
                directory,
            )?
        } else if snapshot.position == ReviewPosition::CurrentDirectoryLocation {
            Self::observe_current_directory_location(
                journal,
                environment,
                revision,
                observed,
                directory,
            )?
        } else if snapshot.position == ReviewPosition::CurrentDirectory {
            Self::observe_current_directory(journal, environment, revision, observed, directory)?
        } else if snapshot.position == ReviewPosition::CurrentLocation {
            Self::observe_current_location(journal, environment, revision, observed)?
        } else {
            Self::observe(journal, environment, revision, observed, directory)?
        };
        if restored.0 != snapshot {
            return Err(ReviewError::InvalidSnapshot);
        }
        Ok(restored)
    }

    pub fn snapshot(&self) -> &ReviewSnapshot {
        &self.0
    }
    pub fn mode(&self) -> ReviewMode {
        match self.0.position {
            ReviewPosition::Before | ReviewPosition::After => ReviewMode::PlannedLayout,
            ReviewPosition::CurrentLocation => ReviewMode::CurrentLocation,
            ReviewPosition::CurrentDirectory => ReviewMode::CurrentDirectory,
            ReviewPosition::CurrentDirectoryLocation => ReviewMode::CurrentDirectoryLocation,
            ReviewPosition::CurrentDirectoryContents => ReviewMode::CurrentDirectoryContents,
        }
    }
    pub fn operator_directory(&self) -> Option<&str> {
        self.0
            .directory
            .as_ref()
            .filter(|d| d.source == DirectoryIdentitySource::Operator)
            .map(|d| d.id.as_str())
    }
    /// Observation time changes on recheck; the confirmed content identity does not.
    pub fn hash(&self) -> Result<String, ReviewError> {
        #[derive(Serialize)]
        struct Identity<'a> {
            version: u8,
            execution: &'a str,
            preview: &'a str,
            rule: &'a str,
            environment: &'a str,
            revision: i64,
            journal: &'a str,
            step: u32,
            position: ReviewPosition,
            directory: &'a Option<ReviewedDirectory>,
            mtime: &'a Option<String>,
            world: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            location: &'a Option<ReviewedLocation>,
            #[serde(skip_serializing_if = "Option::is_none")]
            files: &'a Option<Vec<ReviewedDirectoryFile>>,
        }
        let s = &self.0;
        digest(&Identity {
            version: s.version,
            execution: &s.execution_id,
            preview: &s.preview_run_id,
            rule: &s.rule_id,
            environment: &s.environment,
            revision: s.revision,
            journal: &s.journal_hash,
            step: s.step,
            position: s.position,
            directory: &s.directory,
            mtime: &s.observed_mtime,
            world: &s.world_hash,
            location: &s.location,
            files: &s.files,
        })
        .map_err(|_| ReviewError::InvalidSnapshot)
    }
}

fn world_hash(world: &ExecutionWorld) -> Result<String, ReviewError> {
    // Directory mtimes are deliberately ignored by journal effect matching.
    let canonical: ExecutionWorld = world
        .iter()
        .map(|(id, fact)| {
            let mut fact = fact.clone();
            if fact.is_dir {
                fact.mtime = None;
            }
            (id.clone(), fact)
        })
        .collect();
    digest(&canonical).map_err(|_| ReviewError::InvalidSnapshot)
}
