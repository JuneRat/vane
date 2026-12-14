//! Captured completion preferences authenticated by the immutable preview.
use super::{
    ExecutionCommand, ExecutionJournal, OrganizerError, OrganizerPlan, OrganizerRule,
    OrganizerRuleParams,
};
use crate::enums::OrganizerExecutionStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionSnapshot {
    pub execution_id: String,
    pub rule: OrganizerRuleParams,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchivedDirectory {
    pub step_index: usize,
    pub directory_id: String,
    pub name: String,
    pub absolute_path: String,
}

pub struct ExecutionCompletion {
    snapshot: CompletionSnapshot,
    directories: Vec<ArchivedDirectory>,
}
impl ExecutionCompletion {
    pub fn new(
        plan: &OrganizerPlan,
        journal: &ExecutionJournal,
        rule: &OrganizerRule,
    ) -> Result<Self, OrganizerError> {
        Self::restore(
            plan,
            journal,
            CompletionSnapshot {
                execution_id: journal.snapshot().execution_id.clone(),
                rule: rule.params().clone(),
            },
        )
    }
    pub fn restore(
        plan: &OrganizerPlan,
        journal: &ExecutionJournal,
        snapshot: CompletionSnapshot,
    ) -> Result<Self, OrganizerError> {
        // Never produce delivery work for a cancelled, failed or uncertain archive.
        ExecutionJournal::restore(plan, journal.snapshot().clone())?;
        let rule = OrganizerRule::new(snapshot.rule.clone())?;
        if journal.snapshot().status != OrganizerExecutionStatus::Completed
            || rule.params() != &snapshot.rule
            || snapshot.execution_id != journal.snapshot().execution_id
            || plan.snapshot().binding.as_ref() != Some(&rule.binding()?)
        {
            return Err(OrganizerError::InvalidExecution(
                "completion binding or status mismatch",
            ));
        }
        let mut directories = Vec::new();
        for (index, command) in journal.commands().iter().enumerate() {
            if let ExecutionCommand::CreateDirectory {
                parent_id,
                parent_step: None,
                name,
            } = command
            {
                if parent_id != &snapshot.rule.target_dir_id {
                    return Err(OrganizerError::InvalidExecution("archive parent mismatch"));
                }
                directories.push(ArchivedDirectory {
                    step_index: index,
                    directory_id: journal.directory_id(index)?.to_owned(),
                    name: name.clone(),
                    absolute_path: format!(
                        "{}/{}",
                        snapshot.rule.target_dir_path.trim_end_matches('/'),
                        name
                    ),
                });
            }
        }
        if let Some(name) = &snapshot.rule.config.append_folder {
            directories.push(ArchivedDirectory {
                step_index: 0,
                directory_id: snapshot.rule.target_dir_id.clone(),
                name: name.clone(),
                absolute_path: snapshot.rule.target_dir_path.clone(),
            });
        }
        if directories.is_empty() {
            return Err(OrganizerError::InvalidExecution(
                "completion has no archives",
            ));
        }
        Ok(Self {
            snapshot,
            directories,
        })
    }
    pub fn snapshot(&self) -> &CompletionSnapshot {
        &self.snapshot
    }
    pub fn directories(&self) -> &[ArchivedDirectory] {
        &self.directories
    }
    pub fn hash(&self) -> Result<String, OrganizerError> {
        super::model::digest(&self.snapshot)
    }
}

/// Untrusted task ownership captured when the archive completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncTaskBinding {
    pub task_id: String,
    pub root_id: String,
    pub root_path: String,
    pub relative_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncHandoffSnapshot {
    pub request_id: String,
    pub execution_id: String,
    pub completion_hash: String,
    pub directory_step: usize,
    pub task: Option<SyncTaskBinding>,
}

/// An immutable request bound to a verified directory, never just its name.
pub struct SyncHandoff {
    snapshot: SyncHandoffSnapshot,
    directory: ArchivedDirectory,
}

impl SyncHandoff {
    pub fn new(
        completion: &ExecutionCompletion,
        request_id: String,
        directory_step: usize,
        task: Option<SyncTaskBinding>,
    ) -> Result<Self, OrganizerError> {
        Self::restore(
            completion,
            SyncHandoffSnapshot {
                request_id,
                execution_id: completion.snapshot().execution_id.clone(),
                completion_hash: completion.hash()?,
                directory_step,
                task,
            },
        )
    }

    pub fn restore(
        completion: &ExecutionCompletion,
        snapshot: SyncHandoffSnapshot,
    ) -> Result<Self, OrganizerError> {
        if uuid::Uuid::parse_str(&snapshot.request_id).is_err()
            || snapshot.execution_id != completion.snapshot().execution_id
            || snapshot.completion_hash != completion.hash()?
        {
            return Err(OrganizerError::InvalidExecution(
                "sync handoff identity mismatch",
            ));
        }
        let directory = completion
            .directories()
            .iter()
            .find(|dir| dir.step_index == snapshot.directory_step)
            .ok_or(OrganizerError::InvalidExecution(
                "sync handoff references no archive",
            ))?
            .clone();
        if let Some(task) = &snapshot.task {
            let root = vane_core::path::RemotePath::new(&task.root_path)
                .map_err(|_| OrganizerError::InvalidExecution("invalid sync task root"))?;
            if uuid::Uuid::parse_str(&task.task_id).is_err()
                || !super::config::canonical_id(&task.root_id)
                || root.as_str() != task.root_path
                || task.root_path.contains('\\')
                || task.root_path.chars().any(char::is_control)
                || task.root_path.len() > 4096
                || task.relative_path.len() > 4096
                || task.relative_path.contains('\\')
                || vane_core::path::validate_relative_path(&task.relative_path).is_err()
                || format!(
                    "{}/{}",
                    task.root_path.trim_end_matches('/'),
                    task.relative_path
                ) != directory.absolute_path
                || task.root_id == directory.directory_id
            {
                return Err(OrganizerError::InvalidExecution(
                    "sync task binding mismatch",
                ));
            }
        }
        Ok(Self {
            snapshot,
            directory,
        })
    }

    pub fn snapshot(&self) -> &SyncHandoffSnapshot {
        &self.snapshot
    }
    pub fn directory(&self) -> &ArchivedDirectory {
        &self.directory
    }
    pub fn hash(&self) -> Result<String, OrganizerError> {
        super::model::digest(&self.snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExecutionFact, OrganizerEngine};

    fn fixture() -> (OrganizerRule, OrganizerPlan, ExecutionJournal) {
        let rule = OrganizerRule::new(OrganizerRuleParams {
            id: uuid::Uuid::now_v7().to_string(),
            name: "Test".into(),
            account_id: uuid::Uuid::now_v7().to_string(),
            source_dir_id: "10".into(),
            source_dir_path: "/Inbox".into(),
            target_dir_id: "20".into(),
            target_dir_path: "/Archive".into(),
            trash_dir_id: None,
            trash_dir_path: None,
            config: Default::default(),
            auto_trigger_sync: true,
        })
        .unwrap();
        let entry = crate::InputEntry {
            file_id: "100".into(),
            parent_id: "10".into(),
            name: "ABP-123-ch.mp4".into(),
            relative_path: "ABP-123-ch.mp4".into(),
            is_dir: false,
            size_bytes: "200000000".into(),
            sha1: Some("a".repeat(40)),
            mtime: None,
        };
        let plan = OrganizerEngine::new(rule.params().config.clone())
            .unwrap()
            .plan(vec![entry.clone()], vec![], Some(rule.binding().unwrap()))
            .unwrap();
        let journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            vec![plan.items()[0].item_id().to_owned()],
            [(entry.file_id.clone(), ExecutionFact::from_input(&entry))].into(),
        )
        .unwrap();
        (rule, plan, journal)
    }

    fn complete(journal: &mut ExecutionJournal) {
        journal.start(&journal.expected(false).unwrap()).unwrap();
        while let Some(command) = journal.current().cloned() {
            journal.dispatch().unwrap();
            journal
                .receipt(
                    if matches!(command, ExecutionCommand::CreateDirectory { .. }) {
                        Some("9007199254740993".into())
                    } else {
                        None
                    },
                )
                .unwrap();
            journal
                .observe_after(&journal.expected(true).unwrap())
                .unwrap();
        }
    }

    #[test]
    fn append_checks_collision_preserves_original_and_hands_off_existing_id() {
        let (base, p, _) = fixture();
        let mut params = base.params().clone();
        params.config = serde_json::from_str(include_str!(
            "../../../web/src/pages/storage/codeVersions.json"
        ))
        .unwrap();
        params.config.append_folder = Some("ABP-123".into());
        assert!(OrganizerRule::new(params.clone()).is_err());
        params.target_dir_path = "/Archive/ABP-123".into();
        let rule = OrganizerRule::new(params).unwrap();
        let engine = OrganizerEngine::new(rule.params().config.clone()).unwrap();
        let entry = p.snapshot().entries[0].clone();
        let build = |name: &str| {
            engine
                .plan(
                    vec![entry.clone()],
                    vec![name.to_owned()],
                    Some(rule.binding().unwrap()),
                )
                .unwrap()
        };
        for name in ["ABP-123 - C.mkv", "Other.mp4", "ABP-123-ch.mp4"] {
            assert_eq!(
                build(name).items()[0].status(),
                crate::ItemStatus::SkipTargetExists
            );
        }
        let plan = build("ABP-123.mp4");
        let mut existing = ExecutionFact::from_input(&entry);
        existing.parent_id = "20".into();
        existing.name = "ABP-123.mp4".into();
        existing.sha1 = Some("b".repeat(40));
        let mut journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            vec![plan.items()[0].item_id().into()],
            [
                (entry.file_id.clone(), ExecutionFact::from_input(&entry)),
                ("201".into(), existing.clone()),
            ]
            .into(),
        )
        .unwrap();
        assert!(matches!(
            journal.current(),
            Some(ExecutionCommand::MoveFile {
                directory_step: None,
                ..
            })
        ));
        let mut changed = journal.expected(false).unwrap();
        changed.remove("201");
        assert!(journal.check_before(&changed).is_err());
        complete(&mut journal);
        let restored = ExecutionJournal::restore(&plan, journal.snapshot().clone()).unwrap();
        let world = restored.expected(false).unwrap();
        assert_eq!(world["201"], existing);
        assert_eq!(world["100"].name, "ABP-123 - C.mp4");
        assert_eq!(world["100"].parent_id, "20");
        let completion = ExecutionCompletion::new(&plan, &restored, &rule).unwrap();
        assert_eq!(completion.directories()[0].directory_id, "20");
        assert_eq!(
            completion.directories()[0].absolute_path,
            "/Archive/ABP-123"
        );
    }

    #[test]
    fn only_complete_verified_journals_capture_original_preferences_and_identity() {
        let (rule, plan, mut journal) = fixture();
        assert!(ExecutionCompletion::new(&plan, &journal, &rule).is_err());
        let mut cancelled = journal.clone();
        cancelled
            .stop(OrganizerExecutionStatus::Cancelled, "read_failed")
            .unwrap();
        assert!(ExecutionCompletion::new(&plan, &cancelled, &rule).is_err());
        journal.start(&journal.expected(false).unwrap()).unwrap();
        journal.dispatch().unwrap();
        journal
            .stop(OrganizerExecutionStatus::NeedsReview, "uncertain_write")
            .unwrap();
        assert!(ExecutionCompletion::new(&plan, &journal, &rule).is_err());
        let (rule, plan, mut journal) = fixture();
        complete(&mut journal);
        let completion = ExecutionCompletion::new(&plan, &journal, &rule).unwrap();
        assert_eq!(completion.directories()[0].directory_id, "9007199254740993");
        assert_eq!(
            completion.directories()[0].absolute_path,
            "/Archive/ABP-123"
        );
        let mut altered = completion.snapshot().clone();
        altered.rule.auto_trigger_sync = false;
        assert!(ExecutionCompletion::restore(&plan, &journal, altered).is_err());
        let mut altered = completion.snapshot().clone();
        altered.rule.target_dir_path = "/Elsewhere".into();
        assert!(ExecutionCompletion::restore(&plan, &journal, altered).is_err());
    }

    #[test]
    fn handoff_authenticates_request_directory_step_and_exact_nonroot_scope() {
        let (rule, plan, mut journal) = fixture();
        complete(&mut journal);
        let completion = ExecutionCompletion::new(&plan, &journal, &rule).unwrap();
        let task = SyncTaskBinding {
            task_id: uuid::Uuid::now_v7().to_string(),
            root_id: "20".into(),
            root_path: "/Archive".into(),
            relative_path: "ABP-123".into(),
        };
        let handoff =
            SyncHandoff::new(&completion, uuid::Uuid::now_v7().to_string(), 0, Some(task)).unwrap();
        for kind in 0..6 {
            let mut snapshot = handoff.snapshot().clone();
            match kind {
                0 => snapshot.directory_step = 1,
                1 => snapshot.completion_hash = "a".repeat(64),
                2 => snapshot.task.as_mut().unwrap().relative_path = "../ABP-123".into(),
                3 => snapshot.task.as_mut().unwrap().root_path = "/Archive2".into(),
                4 => snapshot.task.as_mut().unwrap().root_id = "9007199254740993".into(),
                _ => snapshot.task.as_mut().unwrap().relative_path.clear(),
            }
            assert!(
                SyncHandoff::restore(&completion, snapshot).is_err(),
                "kind {kind}"
            );
        }
        let root_task = SyncTaskBinding {
            task_id: uuid::Uuid::now_v7().to_string(),
            root_id: "0".into(),
            root_path: "/".into(),
            relative_path: "Archive/ABP-123".into(),
        };
        assert!(
            SyncHandoff::new(
                &completion,
                uuid::Uuid::now_v7().to_string(),
                0,
                Some(root_task)
            )
            .is_ok()
        );
    }
}
