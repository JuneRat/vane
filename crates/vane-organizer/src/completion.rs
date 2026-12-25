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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub renamed_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchivedDirectory {
    pub step_index: usize,
    pub directory_id: String,
    pub name: String,
    pub absolute_path: String,
}

pub struct ExecutionCompletion {
    effective: OrganizerRule,
    snapshot: CompletionSnapshot,
    directories: Vec<ArchivedDirectory>,
}
fn renamed_ids(plan: &OrganizerPlan, journal: &ExecutionJournal) -> Vec<String> {
    if !plan.snapshot().config.rename_only {
        return Vec::new();
    }
    journal
        .commands()
        .iter()
        .filter_map(|command| match command {
            ExecutionCommand::RenameFile { file_id, .. } => Some(file_id.clone()),
            _ => None,
        })
        .collect()
}

impl ExecutionCompletion {
    pub fn single_level(&self, directory: &ArchivedDirectory) -> bool {
        let rule = self.effective_rule();
        rule.config.rename_only && directory.directory_id == rule.source_dir_id
    }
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
                renamed_ids: renamed_ids(plan, journal),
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
            || snapshot.renamed_ids != renamed_ids(plan, journal)
            || rule.params() != &snapshot.rule
            || snapshot.execution_id != journal.snapshot().execution_id
            || !rule.matches_plan(plan)?
        {
            return Err(OrganizerError::InvalidExecution(
                "completion binding or status mismatch",
            ));
        }
        let effective = rule.plan_target(plan)?;
        let mut directories = Vec::new();
        if plan.snapshot().config.rename_only {
            let p = effective.params();
            let mut parent_added = false;
            for (step_index, id) in snapshot.renamed_ids.iter().enumerate() {
                let fact = journal
                    .snapshot()
                    .baseline
                    .get(id)
                    .ok_or(OrganizerError::InvalidExecution("missing rename source"))?;
                if fact.is_dir {
                    let ExecutionCommand::RenameFile { name, .. } = &journal.commands()[step_index]
                    else {
                        return Err(OrganizerError::InvalidExecution("invalid rename step"));
                    };
                    directories.push(ArchivedDirectory {
                        step_index,
                        directory_id: id.clone(),
                        name: name.clone(),
                        absolute_path: format!("{}/{}", p.source_dir_path, name),
                    });
                } else if !parent_added {
                    parent_added = true;
                    directories.push(ArchivedDirectory {
                        step_index,
                        directory_id: p.source_dir_id.clone(),
                        name: p
                            .source_dir_path
                            .rsplit('/')
                            .next()
                            .unwrap_or_default()
                            .to_owned(),
                        absolute_path: p.source_dir_path.clone(),
                    });
                }
            }
        } else if let Some(name) = &snapshot.rule.config.append_folder {
            for command in journal.commands() {
                if let ExecutionCommand::CreateDirectory {
                    parent_id,
                    parent_step: None,
                    ..
                } = command
                    && parent_id != &effective.params().target_dir_id
                {
                    return Err(OrganizerError::InvalidExecution("archive parent mismatch"));
                }
            }
            directories.push(ArchivedDirectory {
                step_index: 0,
                directory_id: effective.params().target_dir_id.clone(),
                name: name.clone(),
                absolute_path: effective.params().target_dir_path.clone(),
            });
        } else if snapshot.rule.config.merge_existing_folders {
            let mut seen_ids = std::collections::BTreeSet::new();
            for (index, command) in journal.commands().iter().enumerate() {
                if let ExecutionCommand::CreateDirectory {
                    parent_id,
                    parent_step: None,
                    name,
                } = command
                    && parent_id == &effective.params().target_dir_id
                {
                    let dir_id = journal.directory_id(index)?.to_owned();
                    if seen_ids.insert(dir_id.clone()) {
                        directories.push(ArchivedDirectory {
                            step_index: index,
                            directory_id: dir_id,
                            name: name.clone(),
                            absolute_path: format!(
                                "{}/{}",
                                effective.params().target_dir_path.trim_end_matches('/'),
                                name
                            ),
                        });
                    }
                }
            }
            let baseline = &journal.snapshot().baseline;
            let mut existing_shows: std::collections::BTreeMap<String, String> =
                std::collections::BTreeMap::new();
            for item_id in &journal.snapshot().selected_item_ids {
                if let Some(folder) = plan
                    .items()
                    .iter()
                    .find(|i| i.item_id() == item_id)
                    .and_then(|i| i.folder_name())
                    && let Some((show_id, _)) = baseline.iter().find(|(_, fact)| {
                        fact.parent_id == effective.params().target_dir_id
                            && fact.is_dir
                            && fact.name == folder
                    })
                {
                    existing_shows.insert(show_id.clone(), folder.to_owned());
                }
            }
            for (show_id, show_name) in existing_shows {
                let first_step = journal
                    .commands()
                    .iter()
                    .enumerate()
                    .find_map(|(index, cmd)| match cmd {
                        ExecutionCommand::CreateDirectory {
                            parent_id,
                            parent_step: None,
                            ..
                        } if parent_id == &show_id => Some(index),
                        ExecutionCommand::MoveFile {
                            directory_step: None,
                            target_dir_id: Some(season_id),
                            ..
                        } if baseline
                            .get(season_id)
                            .is_some_and(|f| f.parent_id == show_id) =>
                        {
                            Some(index)
                        }
                        _ => None,
                    })
                    .ok_or(OrganizerError::InvalidExecution(
                        "existing show handoff step missing",
                    ))?;
                if seen_ids.insert(show_id.clone()) {
                    directories.push(ArchivedDirectory {
                        step_index: first_step,
                        directory_id: show_id,
                        name: show_name.clone(),
                        absolute_path: format!(
                            "{}/{}",
                            effective.params().target_dir_path.trim_end_matches('/'),
                            show_name
                        ),
                    });
                }
            }
            directories.sort_by_key(|dir| dir.step_index);
        } else {
            for (index, command) in journal.commands().iter().enumerate() {
                if let ExecutionCommand::CreateDirectory {
                    parent_id,
                    parent_step: None,
                    name,
                } = command
                {
                    if parent_id != &effective.params().target_dir_id {
                        return Err(OrganizerError::InvalidExecution("archive parent mismatch"));
                    }
                    directories.push(ArchivedDirectory {
                        step_index: index,
                        directory_id: journal.directory_id(index)?.to_owned(),
                        name: name.clone(),
                        absolute_path: format!(
                            "{}/{}",
                            effective.params().target_dir_path.trim_end_matches('/'),
                            name
                        ),
                    });
                }
            }
        }
        if directories.is_empty() {
            return Err(OrganizerError::InvalidExecution(
                "completion has no archives",
            ));
        }
        Ok(Self {
            snapshot,
            effective,
            directories,
        })
    }
    pub fn snapshot(&self) -> &CompletionSnapshot {
        &self.snapshot
    }
    pub fn effective_rule(&self) -> &OrganizerRuleParams {
        self.effective.params()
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
                || if task.relative_path.is_empty() {
                    !completion.single_level(&directory)
                        || task.root_id != directory.directory_id
                        || task.root_path != directory.absolute_path
                } else {
                    vane_core::path::validate_relative_path(&task.relative_path).is_err()
                        || format!(
                            "{}/{}",
                            task.root_path.trim_end_matches('/'),
                            task.relative_path
                        ) != directory.absolute_path
                        || task.root_id == directory.directory_id
                }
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
    fn rename_preflight_checks_identity_and_restores_only_verified_ids() {
        let (original, example, _) = fixture();
        let mut p = original.params().clone();
        p.source_dir_id.clear();
        p.source_dir_path.clear();
        p.target_dir_id.clear();
        p.target_dir_path.clear();
        let policy = OrganizerRule::new(p).unwrap();
        assert!(policy.rename_selection("0", "/", None).is_err());
        assert!(original.rename_selection("10", "/Inbox", None).is_err());
        assert!(policy.with_selection("10", "/Inbox", None, None).is_err());
        let (archive, _) = policy
            .with_selection("10", "/Inbox", None, Some(("20", "/Archive")))
            .unwrap();
        assert!(!archive.params().config.rename_only);
        let (bound, binding) = policy.rename_selection("10", "/Inbox", None).unwrap();
        assert!(OrganizerRule::new(bound.params().clone()).is_err());
        let engine = OrganizerEngine::new(bound.params().config.clone()).unwrap();
        let entry = example.snapshot().entries[0].clone();
        let plan = engine
            .plan(vec![entry.clone()], vec![], Some(binding))
            .unwrap();
        let selected = vec![plan.items()[0].item_id().to_owned()];
        let create = |e: &crate::InputEntry| {
            ExecutionJournal::new(
                uuid::Uuid::now_v7().to_string(),
                uuid::Uuid::now_v7().to_string(),
                &plan,
                selected.clone(),
                [(e.file_id.clone(), ExecutionFact::from_input(e))].into(),
            )
        };
        let mut stale = entry.clone();
        stale.sha1 = Some("b".repeat(40));
        assert!(create(&stale).is_err());
        let mut journal = create(&entry).unwrap();
        complete(&mut journal);
        let done = ExecutionCompletion::new(&plan, &journal, &policy).unwrap();
        assert_eq!(done.snapshot().renamed_ids, [entry.file_id]);
        let mut forged = done.snapshot().clone();
        forged.renamed_ids.push("999".into());
        assert!(ExecutionCompletion::restore(&plan, &journal, forged).is_err());
        let mut task = SyncTaskBinding {
            task_id: uuid::Uuid::now_v7().to_string(),
            root_id: "10".into(),
            root_path: "/Inbox".into(),
            relative_path: String::new(),
        };
        let bind = |task| SyncHandoff::new(&done, uuid::Uuid::now_v7().to_string(), 0, Some(task));
        assert!(bind(task.clone()).is_ok());
        task.root_id = "11".into();
        assert!(bind(task).is_err());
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
    fn manual_destination_survives_plan_journal_and_handoff_restore() {
        let (base, original, _) = fixture();
        let mut params = base.params().clone();
        params.source_dir_id.clear();
        params.source_dir_path.clear();
        let policy = OrganizerRule::new(params).unwrap();
        assert!(
            policy
                .with_selection("10", "/Inbox", None, Some(("10", "/Inbox")))
                .is_err()
        );
        assert!(
            base.with_selection("10", "/Inbox", None, Some(("40", "/Other")))
                .is_err()
        );
        let (_, binding) = policy
            .with_selection("10", "/Inbox", None, Some(("40", "/Other")))
            .unwrap();
        let entry = original.snapshot().entries[0].clone();
        let plan = OrganizerEngine::new(policy.params().config.clone())
            .unwrap()
            .plan(vec![entry.clone()], vec![], Some(binding))
            .unwrap();
        let mut changed = plan.snapshot().clone();
        changed.binding.as_mut().unwrap().manual_target_path = Some("/Wrong".into());
        assert!(OrganizerPlan::restore(changed, plan.hash()).is_err());
        let plan = OrganizerPlan::restore(plan.snapshot().clone(), plan.hash()).unwrap();
        let journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            vec![plan.items()[0].item_id().to_owned()],
            [(entry.file_id.clone(), ExecutionFact::from_input(&entry))].into(),
        )
        .unwrap();
        let mut journal = ExecutionJournal::restore(&plan, journal.snapshot().clone()).unwrap();
        complete(&mut journal);
        let done = ExecutionCompletion::new(&plan, &journal, &policy).unwrap();
        let restored =
            ExecutionCompletion::restore(&plan, &journal, done.snapshot().clone()).unwrap();
        assert_eq!(restored.effective_rule().target_dir_id, "40");
        assert_eq!(restored.directories()[0].absolute_path, "/Other/ABP-123");
        assert_eq!(policy.params().target_dir_path, "/Archive");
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

    #[test]
    fn seasonal_append_reuses_existing_season_creates_new_season_and_hands_off_work_dir() {
        let (base, _, _) = fixture();
        let mut params = base.params().clone();
        params.config =
            serde_json::from_str(include_str!("../../../web/src/pages/storage/series.json"))
                .unwrap();
        params.config.append_folder = Some("Show (2024)".into());
        params.target_dir_path = "/Series/Show (2024)".into();
        let rule = OrganizerRule::new(params).unwrap();
        let engine = OrganizerEngine::new(rule.params().config.clone()).unwrap();
        let inbox = vec![
            crate::InputEntry {
                file_id: "101".into(),
                parent_id: "10".into(),
                name: "Show.2024.S01E02.1080p.mkv".into(),
                relative_path: "Show.2024.S01E02.1080p.mkv".into(),
                is_dir: false,
                size_bytes: "200000000".into(),
                sha1: Some("a".repeat(40)),
                mtime: None,
            },
            crate::InputEntry {
                file_id: "102".into(),
                parent_id: "10".into(),
                name: "Show - S01E01.zh.ass".into(),
                relative_path: "Show - S01E01.zh.ass".into(),
                is_dir: false,
                size_bytes: "4096".into(),
                sha1: Some("b".repeat(40)),
                mtime: None,
            },
            crate::InputEntry {
                file_id: "103".into(),
                parent_id: "10".into(),
                name: "Show.2024.S02E01.1080p.mkv".into(),
                relative_path: "Show.2024.S02E01.1080p.mkv".into(),
                is_dir: false,
                size_bytes: "200000000".into(),
                sha1: Some("c".repeat(40)),
                mtime: None,
            },
            crate::InputEntry {
                file_id: "104".into(),
                parent_id: "10".into(),
                name: "Show.2024.S02E02.1080p.mkv".into(),
                relative_path: "Show.2024.S02E02.1080p.mkv".into(),
                is_dir: false,
                size_bytes: "200000000".into(),
                sha1: Some("d".repeat(40)),
                mtime: None,
            },
        ];
        let plan = engine
            .plan(
                inbox.clone(),
                vec![
                    "Season 01".into(),
                    "Season 01/Show - S01E01.mkv".into(),
                    "tvshow.nfo".into(),
                ],
                Some(rule.binding().unwrap()),
            )
            .unwrap();
        assert_eq!(plan.items().len(), 4);
        assert!(
            plan.items()
                .iter()
                .all(|i| i.status() == crate::ItemStatus::Ready)
        );
        let selected: Vec<_> = plan
            .items()
            .iter()
            .map(|i| i.item_id().to_owned())
            .collect();
        let existing_season = ExecutionFact {
            parent_id: "20".into(),
            name: "Season 01".into(),
            is_dir: true,
            size_bytes: "0".into(),
            sha1: None,
            mtime: None,
        };
        let existing_ep1 = ExecutionFact {
            parent_id: "21".into(),
            name: "Show - S01E01.mkv".into(),
            is_dir: false,
            size_bytes: "200000000".into(),
            sha1: Some("e".repeat(40)),
            mtime: None,
        };
        let existing_nfo = ExecutionFact {
            parent_id: "20".into(),
            name: "tvshow.nfo".into(),
            is_dir: false,
            size_bytes: "512".into(),
            sha1: Some("f".repeat(40)),
            mtime: None,
        };
        let mut baseline: crate::ExecutionWorld = inbox
            .iter()
            .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
            .collect();
        baseline.insert("21".into(), existing_season.clone());
        baseline.insert("22".into(), existing_ep1.clone());
        baseline.insert("23".into(), existing_nfo.clone());
        let mut journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            selected,
            baseline,
        )
        .unwrap();
        // Exactly ONE CreateDirectory (Season 02), ZERO CreateDirectory for Season 01.
        let creates: Vec<_> = journal
            .commands()
            .iter()
            .filter_map(|c| match c {
                ExecutionCommand::CreateDirectory { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(creates, ["Season 02"]);
        // Season 01 moves directly into existing folder ID "21".
        assert!(journal.commands().iter().any(|c| matches!(
            c,
            ExecutionCommand::MoveFile {
                file_id,
                directory_step: None,
                target_dir_id: Some(target),
            } if file_id == "101" && target == "21"
        )));
        assert!(journal.commands().iter().any(|c| matches!(
            c,
            ExecutionCommand::MoveFile {
                file_id,
                directory_step: None,
                target_dir_id: Some(target),
            } if file_id == "102" && target == "21"
        )));
        complete(&mut journal);
        let restored = ExecutionJournal::restore(&plan, journal.snapshot().clone()).unwrap();
        let world = restored.expected(false).unwrap();
        assert_eq!(world["22"], existing_ep1);
        assert_eq!(world["23"], existing_nfo);
        assert_eq!(world["101"].parent_id, "21");
        assert_eq!(world["101"].name, "Show - S01E02.mkv");
        assert_eq!(world["102"].parent_id, "21");
        assert_eq!(world["102"].name, "Show - S01E01.zh.ass");
        assert_eq!(world["103"].parent_id, "9007199254740993");
        assert_eq!(world["103"].name, "Show - S02E01.mkv");
        assert_eq!(world["104"].parent_id, "9007199254740993");
        assert_eq!(world["104"].name, "Show - S02E02.mkv");
        let completion = ExecutionCompletion::new(&plan, &restored, &rule).unwrap();
        assert_eq!(completion.directories().len(), 1);
        assert_eq!(completion.directories()[0].step_index, 0);
        assert_eq!(completion.directories()[0].directory_id, "20");
        assert_eq!(
            completion.directories()[0].absolute_path,
            "/Series/Show (2024)"
        );
    }

    #[test]
    fn merge_existing_folders_updates_existing_show_creates_new_show_and_hands_off_both() {
        let (base, _, _) = fixture();
        let mut params = base.params().clone();
        params.config =
            serde_json::from_str(include_str!("../../../web/src/pages/storage/series.json"))
                .unwrap();
        params.config.merge_existing_folders = true;
        params.target_dir_path = "/Series".into();
        let rule = OrganizerRule::new(params).unwrap();
        let engine = OrganizerEngine::new(rule.params().config.clone()).unwrap();
        let inbox = vec![
            crate::InputEntry {
                file_id: "101".into(),
                parent_id: "10".into(),
                name: "ShowA.2024.S01E02.1080p.mkv".into(),
                relative_path: "ShowA.2024.S01E02.1080p.mkv".into(),
                is_dir: false,
                size_bytes: "200000000".into(),
                sha1: Some("a".repeat(40)),
                mtime: None,
            },
            crate::InputEntry {
                file_id: "102".into(),
                parent_id: "10".into(),
                name: "ShowA.2024.S02E01.1080p.mkv".into(),
                relative_path: "ShowA.2024.S02E01.1080p.mkv".into(),
                is_dir: false,
                size_bytes: "200000000".into(),
                sha1: Some("b".repeat(40)),
                mtime: None,
            },
            crate::InputEntry {
                file_id: "103".into(),
                parent_id: "10".into(),
                name: "ShowB.2025.S01E01.1080p.mkv".into(),
                relative_path: "ShowB.2025.S01E01.1080p.mkv".into(),
                is_dir: false,
                size_bytes: "200000000".into(),
                sha1: Some("c".repeat(40)),
                mtime: None,
            },
            crate::InputEntry {
                file_id: "104".into(),
                parent_id: "10".into(),
                name: "ShowB.2025.S01E02.1080p.mkv".into(),
                relative_path: "ShowB.2025.S01E02.1080p.mkv".into(),
                is_dir: false,
                size_bytes: "200000000".into(),
                sha1: Some("d".repeat(40)),
                mtime: None,
            },
        ];
        let plan = engine
            .plan(
                inbox.clone(),
                vec![
                    "OtherShow (2020)".into(),
                    "ShowA (2024)".into(),
                    "ShowA (2024)/Season 01".into(),
                    "ShowA (2024)/Season 01/ShowA - S01E01.mkv".into(),
                ],
                Some(rule.binding().unwrap()),
            )
            .unwrap();
        assert_eq!(plan.items().len(), 4);
        assert!(
            plan.items()
                .iter()
                .all(|i| i.status() == crate::ItemStatus::Ready)
        );
        let selected: Vec<_> = plan
            .items()
            .iter()
            .map(|i| i.item_id().to_owned())
            .collect();
        let mut baseline: crate::ExecutionWorld = inbox
            .iter()
            .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
            .collect();
        baseline.insert(
            "29".into(),
            ExecutionFact {
                parent_id: "20".into(),
                name: "OtherShow (2020)".into(),
                is_dir: true,
                size_bytes: "0".into(),
                sha1: None,
                mtime: None,
            },
        );
        baseline.insert(
            "30".into(),
            ExecutionFact {
                parent_id: "20".into(),
                name: "ShowA (2024)".into(),
                is_dir: true,
                size_bytes: "0".into(),
                sha1: None,
                mtime: None,
            },
        );
        baseline.insert(
            "31".into(),
            ExecutionFact {
                parent_id: "30".into(),
                name: "Season 01".into(),
                is_dir: true,
                size_bytes: "0".into(),
                sha1: None,
                mtime: None,
            },
        );
        baseline.insert(
            "32".into(),
            ExecutionFact {
                parent_id: "31".into(),
                name: "ShowA - S01E01.mkv".into(),
                is_dir: false,
                size_bytes: "200000000".into(),
                sha1: Some("e".repeat(40)),
                mtime: None,
            },
        );
        let mut journal = ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            selected,
            baseline,
        )
        .unwrap();
        let creates: Vec<_> = journal
            .commands()
            .iter()
            .filter_map(|c| match c {
                ExecutionCommand::CreateDirectory {
                    parent_id,
                    parent_step,
                    name,
                } => Some((parent_id.as_str(), *parent_step, name.as_str())),
                _ => None,
            })
            .collect();
        // Season 02 under existing ShowA ("30"), ShowB under "/Series" ("20"), Season 01 under ShowB.
        assert_eq!(creates.len(), 3);
        assert!(
            creates
                .iter()
                .any(|&(p, s, n)| p == "30" && s.is_none() && n == "Season 02")
        );
        assert!(
            creates
                .iter()
                .any(|&(p, s, n)| p == "20" && s.is_none() && n == "ShowB (2025)")
        );
        assert!(
            creates
                .iter()
                .any(|&(_, s, n)| s.is_some() && n == "Season 01")
        );

        let mut next_id = 9007199254740993u64;
        journal.start(&journal.expected(false).unwrap()).unwrap();
        while let Some(command) = journal.current().cloned() {
            journal.dispatch().unwrap();
            let created = if matches!(command, ExecutionCommand::CreateDirectory { .. }) {
                let id = next_id.to_string();
                next_id += 1;
                Some(id)
            } else {
                None
            };
            journal.receipt(created).unwrap();
            journal
                .observe_after(&journal.expected(true).unwrap())
                .unwrap();
        }
        let restored = ExecutionJournal::restore(&plan, journal.snapshot().clone()).unwrap();
        let completion = ExecutionCompletion::new(&plan, &restored, &rule).unwrap();
        let paths: Vec<_> = completion
            .directories()
            .iter()
            .map(|d| (d.name.as_str(), d.absolute_path.as_str()))
            .collect();
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(&("ShowA (2024)", "/Series/ShowA (2024)")));
        assert!(paths.contains(&("ShowB (2025)", "/Series/ShowB (2025)")));
        // Distinct step indices for independent sync handoffs.
        assert_ne!(
            completion.directories()[0].step_index,
            completion.directories()[1].step_index
        );
    }
}
