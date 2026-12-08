//! Current layout evidence is separate from the original uncertain write journal.
use crate::enums::{
    OrganizerExecutionEnvironment as Environment, OrganizerExecutionStatus as Status,
    OrganizerStepStatus as StepStatus,
};
use crate::{ExecutionCommand, ExecutionJournal, ExecutionWorld, model::digest};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewPosition {
    Before,
    After,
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
        if snapshot.version != 1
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
        }
        .map_err(|_| ReviewError::InvalidSnapshot)?;
        if snapshot.position == ReviewPosition::After {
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
        let restored = Self::observe(journal, environment, revision, observed, directory)?;
        if restored.0 != snapshot {
            return Err(ReviewError::InvalidSnapshot);
        }
        Ok(restored)
    }

    pub fn snapshot(&self) -> &ReviewSnapshot {
        &self.0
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
