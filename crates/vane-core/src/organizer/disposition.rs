//! A closure is separate from the original journal, never a fabricated completion.
use super::{ExecutionJournal, OrganizerError as Error};
use crate::enums::{
    OrganizerDispositionKind, OrganizerExecutionEnvironment, OrganizerExecutionStatus,
    OrganizerStepStatus,
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispositionSnapshot {
    pub version: u8,
    pub kind: String,
    pub execution_id: String,
    pub preview_run_id: String,
    pub rule_id: String,
    pub environment: String,
    pub expected_revision: i64,
    pub closed_revision: i64,
    pub journal_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionDisposition(DispositionSnapshot);
impl ExecutionDisposition {
    pub fn abandon_remaining(
        journal: &ExecutionJournal,
        environment: OrganizerExecutionEnvironment,
        revision: i64,
        expected_hash: &str,
    ) -> Result<Self, Error> {
        let state = journal.snapshot();
        if revision < 0
            || state.status == OrganizerExecutionStatus::Completed
            || state
                .steps
                .iter()
                .any(|s| s.status == OrganizerStepStatus::InFlight)
        {
            return Err(Error::InvalidExecution(
                "execution cannot release unresolved writes",
            ));
        }
        if journal.hash()? != expected_hash {
            return Err(Error::HashMismatch);
        }
        Ok(Self(DispositionSnapshot {
            version: 1,
            kind: OrganizerDispositionKind::AbandonRemaining.as_str().into(),
            execution_id: state.execution_id.clone(),
            preview_run_id: state.preview_run_id.clone(),
            rule_id: state.rule_id.clone(),
            environment: environment.as_str().into(),
            expected_revision: revision,
            closed_revision: revision
                .checked_add(1)
                .ok_or(Error::InvalidExecution("revision overflow"))?,
            journal_hash: expected_hash.into(),
        }))
    }
    pub fn restore(
        journal: &ExecutionJournal,
        environment: OrganizerExecutionEnvironment,
        current_revision: i64,
        snapshot: DispositionSnapshot,
    ) -> Result<Self, Error> {
        let restored = Self::abandon_remaining(
            journal,
            environment,
            snapshot.expected_revision,
            &snapshot.journal_hash,
        )?;
        if restored.0 != snapshot || current_revision != snapshot.closed_revision {
            return Err(Error::InvalidExecution("disposition binding changed"));
        }
        Ok(restored)
    }
    pub fn snapshot(&self) -> &DispositionSnapshot {
        &self.0
    }
}
