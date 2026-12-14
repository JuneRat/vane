//! A nonempty mkdir may contain only its originally planned direct file moves.
use super::*;
use std::collections::BTreeSet;

impl ExecutionReview {
    pub fn observe_current_directory_contents(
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
        let subject = Self::qualify_options(
            journal,
            ReviewOptions {
                mode: ReviewMode::CurrentDirectoryContents,
                directory,
            },
        )?;
        let id = subject
            .current_directory()
            .ok_or(ReviewError::NeedsDirectoryIdentity)?;
        let mut expected = subject
            .journal()
            .expected(true)
            .map_err(|_| ReviewError::InvalidSnapshot)?;
        let candidate = expected.get(id).ok_or(ReviewError::InvalidSnapshot)?;
        let observed = observation.world.get(id).ok_or(ReviewError::WorldChanged)?;
        if !subject.directory_matches(id, candidate, observed) {
            return Err(ReviewError::WorldChanged);
        }
        // The original command graph supplies membership, never the request,
        // baseline contents alone, or objects newly discovered in the candidate.
        let permitted: BTreeSet<_> = journal
            .commands()
            .iter()
            .zip(&journal.snapshot().steps)
            .filter_map(|(command, step)| match command {
                ExecutionCommand::MoveFile {
                    file_id,
                    directory_step,
                } if *directory_step == Some(index) && step.status == StepStatus::Pending => {
                    Some(file_id.as_str())
                }
                _ => None,
            })
            .collect();
        let mut files = Vec::new();
        for (file_id, actual) in &observation.world {
            if actual.parent_id != id {
                continue;
            }
            if !permitted.contains(file_id.as_str()) || !actual.valid() || actual.is_dir {
                return Err(ReviewError::WorldChanged);
            }
            let original = expected.get_mut(file_id).ok_or(ReviewError::WorldChanged)?;
            if original.is_dir
                || original
                    .size_bytes
                    .parse::<u64>()
                    .ok()
                    .is_none_or(|size| size == 0)
            {
                return Err(ReviewError::WorldChanged);
            }
            let sha1 = original.sha1.clone().ok_or(ReviewError::WorldChanged)?;
            original.parent_id = id.into();
            original.mtime = actual.mtime.clone();
            if !original.matches(actual, false) {
                return Err(ReviewError::WorldChanged);
            }
            files.push(ReviewedDirectoryFile {
                id: file_id.clone(),
                name: original.name.clone(),
                size_bytes: original.size_bytes.clone(),
                sha1,
                mtime: actual.mtime.clone(),
            });
        }
        if files.is_empty()
            || files.len() > crate::MAX_ENTRIES
            || expected.len() != observation.world.len()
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
            version: 5,
            execution_id: journal.snapshot().execution_id.clone(),
            preview_run_id: journal.snapshot().preview_run_id.clone(),
            rule_id: journal.snapshot().rule_id.clone(),
            environment: environment.as_str().into(),
            revision,
            journal_hash: journal.hash().map_err(|_| ReviewError::InvalidSnapshot)?,
            step: u32::try_from(index).map_err(|_| ReviewError::InvalidSnapshot)?,
            position: ReviewPosition::CurrentDirectoryContents,
            directory: Some(ReviewedDirectory {
                id: id.into(),
                source: if directory.is_some() {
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
            files: Some(files),
            world_hash: world_hash(&observation.world)?,
            observed_started_at: observation.started,
            observed_finished_at: observation.finished,
        }))
    }

    pub(super) fn restore_contents(
        world: &mut ExecutionWorld,
        snapshot: &ReviewSnapshot,
    ) -> Result<(), ReviewError> {
        let id = &snapshot
            .directory
            .as_ref()
            .ok_or(ReviewError::InvalidSnapshot)?
            .id;
        let files = snapshot
            .files
            .as_ref()
            .ok_or(ReviewError::InvalidSnapshot)?;
        if files.is_empty() || files.len() > crate::MAX_ENTRIES {
            return Err(ReviewError::InvalidSnapshot);
        }
        let mut seen = BTreeSet::new();
        for member in files {
            if !seen.insert(&member.id) {
                return Err(ReviewError::InvalidSnapshot);
            }
            let original = world
                .get_mut(&member.id)
                .ok_or(ReviewError::InvalidSnapshot)?;
            original.parent_id = id.clone();
            original.mtime = member.mtime.clone();
        }
        Ok(())
    }
}
