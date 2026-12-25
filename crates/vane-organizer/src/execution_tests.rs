use super::*;
use crate::{
    InputEntry, NamingInput, OrganizerEngine, OrganizerRuleConfig, PlanBinding, RenameOperation,
    RenamePipeline, RenameStep,
};

fn fixture(names: &[&str]) -> (OrganizerPlan, ExecutionJournal, ExecutionWorld) {
    fixture_with_auto(names, false)
}

#[test]
fn automatic_execution_requires_matching_eligible_observations() {
    use AutomaticDecision::{Execute, Ineligible, Observe};
    let names = &["Film-old.mkv"];
    let (manual, _, _) = fixture(names);
    assert_eq!(
        manual.automatic_decision(Some(manual.hash()), true),
        Ineligible
    );
    let (plan, _, _) = fixture_with_auto(names, true);
    let hash = plan.hash();
    assert_eq!(plan.automatic_decision(None, true), Observe(hash));
    assert_eq!(
        plan.automatic_decision(Some(manual.hash()), true),
        Observe(hash)
    );
    assert_eq!(plan.automatic_decision(Some(hash), false), Ineligible);
    assert_eq!(
        plan.automatic_decision(Some(hash), true),
        Execute(vec![plan.items()[0].item_id().to_owned()])
    );
}

fn fixture_with_auto(
    names: &[&str],
    auto_execute: bool,
) -> (OrganizerPlan, ExecutionJournal, ExecutionWorld) {
    let inputs = names
        .iter()
        .enumerate()
        .map(|(i, name)| InputEntry {
            file_id: (100 + i).to_string(),
            parent_id: "10".into(),
            name: (*name).into(),
            relative_path: (*name).into(),
            is_dir: false,
            size_bytes: "104857600".into(),
            sha1: Some("a".repeat(40)),
            mtime: Some("2026-12-01T00:00:00Z".into()),
        })
        .collect::<Vec<_>>();
    let config = OrganizerRuleConfig {
        auto_execute,
        check_minutes: auto_execute.then_some(5),
        folder_pipeline: RenamePipeline {
            input: NamingInput::VideoStem,
            steps: vec![RenameStep {
                name: "任意名称".into(),
                enabled: true,
                operation: RenameOperation::Replace {
                    pattern: "-old$".into(),
                    replacement: "".into(),
                    replace_all: true,
                    require_match: false,
                },
            }],
        },
        filename_pipeline: RenamePipeline {
            input: NamingInput::FolderName,
            steps: vec![],
        },
        ..Default::default()
    };
    let plan = OrganizerEngine::new(config)
        .unwrap()
        .plan(
            inputs.clone(),
            vec![],
            Some(PlanBinding {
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
    let world = inputs
        .iter()
        .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
        .collect();
    let selected = plan.items().iter().map(|i| i.item_id().into()).collect();
    let journal = ExecutionJournal::new(
        uuid::Uuid::now_v7().to_string(),
        uuid::Uuid::now_v7().to_string(),
        &plan,
        selected,
        world,
    )
    .unwrap();
    let world = journal.expected(false).unwrap();
    (plan, journal, world)
}
fn step(j: &mut ExecutionJournal, world: &mut ExecutionWorld, id: &str) {
    j.dispatch().unwrap();
    let create = matches!(j.current(), Some(ExecutionCommand::CreateDirectory { .. }));
    j.receipt(create.then(|| id.into())).unwrap();
    *world = j.expected(true).unwrap();
    j.observe_after(world).unwrap();
}

#[test]
fn arbitrary_pipeline_keep_execution_records_each_transition_and_noops_are_skipped() {
    let (plan, mut j, mut world) = fixture(&["旅行-old.mp4", "日记.mp4"]);
    assert_eq!(j.commands().len(), 5);
    assert!(
        j.commands()
            .iter()
            .any(|c| matches!(c,ExecutionCommand::RenameFile{name,..} if name=="旅行.mp4"))
    );
    let old = j.clone();
    j.start(&world).unwrap();
    old.validate_successor(&j).unwrap();
    while j.current().is_some() {
        let old = j.clone();
        j.dispatch().unwrap();
        old.validate_successor(&j).unwrap();
        let old = j.clone();
        let create = matches!(j.current(), Some(ExecutionCommand::CreateDirectory { .. }));
        j.receipt(create.then(|| (900 + world.len()).to_string()))
            .unwrap();
        old.validate_successor(&j).unwrap();
        world = j.expected(true).unwrap();
        if let Some(
            ExecutionCommand::MoveFile { file_id, .. }
            | ExecutionCommand::RenameFile { file_id, .. },
        ) = j.current()
        {
            world.get_mut(file_id).unwrap().mtime = Some("2026-12-02T00:00:00Z".into());
        }
        let old = j.clone();
        j.observe_after(&world).unwrap();
        old.validate_successor(&j).unwrap();
        ExecutionJournal::restore(&plan, j.snapshot().clone()).unwrap();
    }
    assert_eq!(j.snapshot().status, Status::Completed);
    assert!(j.stop(Status::Cancelled, "admission_denied").is_err());
}

#[test]
fn crash_after_file_write_reconciles_exact_effect_without_dispatching_again() {
    let (plan, mut j, mut world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    step(&mut j, &mut world, "900");
    j.dispatch().unwrap();
    let mut crashed = ExecutionJournal::restore(&plan, j.snapshot().clone()).unwrap();
    assert!(crashed.dispatch().is_err());
    assert!(crashed.start(&world).is_err());
    let after = crashed.expected(true).unwrap();
    crashed.observe_after(&after).unwrap();
    assert_eq!(crashed.snapshot().steps[1].status, StepStatus::Verified);
    assert!(crashed.current().is_some());
}

#[test]
fn uncertain_mkdir_never_claims_same_named_directory_and_unchanged_write_never_replays() {
    let (_, mut j, world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    let mut changed = world.clone();
    changed.insert(
        "999".into(),
        ExecutionFact {
            parent_id: "20".into(),
            name: "旅行".into(),
            is_dir: true,
            size_bytes: "0".into(),
            sha1: None,
            mtime: None,
        },
    );
    assert!(j.observe_after(&changed).is_err());
    j.stop(Status::NeedsReview, "uncertain_write").unwrap();
    assert!(j.observe_after(&world).is_err());
    assert!(j.start(&world).is_err());
    assert!(j.dispatch().is_err());
}

#[test]
fn cancellation_and_rate_limit_require_explicit_resume_and_verified_facts() {
    let (plan, mut j, mut world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    step(&mut j, &mut world, "900");
    let old = j.clone();
    j.stop(Status::Cancelled, "admission_denied").unwrap();
    old.validate_successor(&j).unwrap();
    assert!(j.dispatch().is_err());
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    let old = j.clone();
    j.refused(&world, true).unwrap();
    old.validate_successor(&j).unwrap();
    assert_eq!(j.snapshot().status, Status::PausedRateLimit);
    ExecutionJournal::restore(&plan, j.snapshot().clone()).unwrap();
    assert!(j.dispatch().is_err());
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    j.refused(&world, false).unwrap();
    assert_eq!(j.snapshot().status, Status::Failed);
    assert!(j.start(&world).is_err());
}

#[test]
fn full_world_fences_automatic_names_content_and_unrelated_files() {
    let (_, mut j, mut world) = fixture(&["旅行-old.mp4", "日记.mp4"]);
    j.start(&world).unwrap();
    step(&mut j, &mut world, "900");
    j.dispatch().unwrap();
    let after = j.expected(true).unwrap();
    for (id, field, value) in [
        ("100", "name", "旅行-old(1).mp4"),
        ("100", "sha1", &"b".repeat(40)),
        ("101", "name", "外来改名.mp4"),
        ("101", "mtime", "2026-12-02T00:00:00Z"),
    ] {
        let mut actual = after.clone();
        let fact = actual.get_mut(id).unwrap();
        match field {
            "name" => fact.name = value.into(),
            "sha1" => fact.sha1 = Some(value.into()),
            _ => fact.mtime = Some(value.into()),
        }
        assert!(matches!(
            j.observe_after(&actual),
            Err(Error::ExecutionFactsChanged)
        ));
    }
    let mut actual = after.clone();
    actual.insert("999".into(), after["101"].clone());
    assert!(j.observe_after(&actual).is_err());
    j.observe_after(&after).unwrap();
}

#[test]
fn storage_restore_and_successor_reject_forged_receipts_progress_and_baselines() {
    let (plan, mut j, world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    let mut forged = j.snapshot().clone();
    forged.steps[0].accepted = true;
    assert!(ExecutionJournal::restore(&plan, forged).is_err());
    let mut forged = j.snapshot().clone();
    forged.failure = Some("response-secret".into());
    assert!(ExecutionJournal::restore(&plan, forged).is_err());
    let original = j.clone();
    j.receipt(Some("900".into())).unwrap();
    j.observe_after(&j.expected(true).unwrap()).unwrap();
    assert!(original.validate_successor(&j).is_err());
    let mut forged = j.snapshot().clone();
    forged.steps[0].observed_mtime = Some("2026-12-02T00:00:00Z".into());
    assert!(ExecutionJournal::restore(&plan, forged).is_err());
    let mut forged = j.snapshot().clone();
    forged.status = Status::Cancelled;
    forged.failure = Some("rate_limited".into());
    assert!(ExecutionJournal::restore(&plan, forged).is_err());
    let mut forged = j.snapshot().clone();
    forged.steps[0] = ExecutionStep::default();
    forged.status = Status::Running;
    let backwards = ExecutionJournal::restore(&plan, forged).unwrap();
    assert!(j.validate_successor(&backwards).is_err());
}

#[test]
fn rename_dependencies_vacate_names_first_and_cycles_or_duplicate_transient_names_are_rejected() {
    let make = |swap: bool, duplicate: bool| {
        let (_, _, world) = fixture(&["旅行-old.mp4"]);
        let base = world["100"].clone();
        let inputs = vec![
            InputEntry {
                file_id: "50".into(),
                parent_id: "10".into(),
                name: "cycle".into(),
                relative_path: "cycle".into(),
                is_dir: true,
                size_bytes: "0".into(),
                sha1: None,
                mtime: None,
            },
            InputEntry {
                file_id: "100".into(),
                parent_id: "50".into(),
                name: "clip-a.mp4".into(),
                relative_path: "cycle/clip-a.mp4".into(),
                is_dir: false,
                size_bytes: base.size_bytes.clone(),
                sha1: base.sha1.clone(),
                mtime: None,
            },
            InputEntry {
                file_id: "101".into(),
                parent_id: "50".into(),
                name: if duplicate {
                    "CLIP-A.mp4"
                } else {
                    "clip-b.mp4"
                }
                .into(),
                relative_path: if duplicate {
                    "cycle/CLIP-A.mp4"
                } else {
                    "cycle/clip-b.mp4"
                }
                .into(),
                is_dir: false,
                size_bytes: base.size_bytes,
                sha1: base.sha1,
                mtime: None,
            },
        ];
        let rename = |pattern: &str, replacement: &str| RenameStep {
            name: "rename".into(),
            enabled: true,
            operation: RenameOperation::Replace {
                pattern: pattern.into(),
                replacement: replacement.into(),
                replace_all: true,
                require_match: false,
            },
        };
        let config = OrganizerRuleConfig {
            folder_pipeline: RenamePipeline {
                input: NamingInput::DirectoryName,
                steps: vec![],
            },
            filename_pipeline: RenamePipeline {
                input: NamingInput::VideoStem,
                steps: vec![
                    rename("-a$", "-tmp"),
                    rename("-b$", if swap { "-a" } else { "-c" }),
                    rename("-tmp$", "-b"),
                ],
            },
            ..Default::default()
        };
        let plan = OrganizerEngine::new(config)
            .unwrap()
            .plan(
                inputs.clone(),
                vec![],
                Some(PlanBinding {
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
        let selected = plan.items().iter().map(|i| i.item_id().into()).collect();
        ExecutionJournal::new(
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
            &plan,
            selected,
            inputs
                .iter()
                .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
                .collect(),
        )
    };
    let j = make(false, false).unwrap();
    let renamed = j
        .commands()
        .iter()
        .filter_map(|c| match c {
            ExecutionCommand::RenameFile { file_id, .. } => Some(file_id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(renamed, ["101", "100"]);
    assert!(matches!(
        make(true, false),
        Err(Error::UnsupportedExecution(
            ExecutionBlockReason::RenameCycle
        ))
    ));
    assert!(matches!(
        make(false, true),
        Err(Error::UnsupportedExecution(
            ExecutionBlockReason::SourceNameConflict
        ))
    ));
}

#[test]
fn locally_declined_dispatch_can_stop_but_an_accepted_write_cannot_be_withdrawn() {
    for cancelled in [false, true] {
        let (plan, mut journal, world) = fixture(&["旅行-old.mp4"]);
        journal.start(&world).unwrap();
        journal.dispatch().unwrap();
        let old = journal.clone();
        journal.not_sent(&world, cancelled).unwrap();
        old.validate_successor(&journal).unwrap();
        ExecutionJournal::restore(&plan, journal.snapshot().clone()).unwrap();
        assert_eq!(
            journal.snapshot().status,
            if cancelled {
                Status::Cancelled
            } else {
                Status::NeedsReview
            }
        );
        assert_eq!(journal.snapshot().steps[0].status, StepStatus::Pending);
        journal.start(&world).unwrap();
        journal.dispatch().unwrap();
        journal.receipt(Some("900".into())).unwrap();
        assert!(journal.not_sent(&world, cancelled).is_err());
    }
}

#[test]
fn disposition_preserves_pending_cancelled_and_definitively_refused_facts() {
    use crate::{ExecutionDisposition, enums::OrganizerExecutionEnvironment as Env};
    for state in 0..3 {
        let (_, mut j, mut world) = fixture(&["旅行-old.mp4"]);
        if state > 0 {
            j.start(&world).unwrap();
            step(&mut j, &mut world, "900");
            if state == 1 {
                j.stop(Status::Cancelled, "admission_denied").unwrap();
            } else {
                j.dispatch().unwrap();
                j.refused(&world, false).unwrap();
            }
        }
        let original = j.snapshot().clone();
        let d = ExecutionDisposition::abandon_remaining(&j, Env::Open115, 12, &j.hash().unwrap())
            .unwrap();
        assert_eq!(d.snapshot().closed_revision, 13);
        assert_eq!(j.snapshot(), &original);
        assert!(ExecutionDisposition::restore(&j, Env::Open115, 13, d.snapshot().clone()).is_ok());
        assert!(
            ExecutionDisposition::abandon_remaining(&j, Env::Open115, -1, &j.hash().unwrap())
                .is_err()
        );
        assert!(
            ExecutionDisposition::abandon_remaining(&j, Env::Open115, i64::MAX, &j.hash().unwrap())
                .is_err()
        );
        assert!(
            ExecutionDisposition::abandon_remaining(&j, Env::Open115, 12, &"0".repeat(64)).is_err()
        );
    }
}

#[test]
fn disposition_allows_abandoning_inflight_commands_and_rejects_completed_journals() {
    use crate::{ExecutionDisposition, enums::OrganizerExecutionEnvironment as Env};
    let (_, mut j, mut world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    let mut kinds = std::collections::BTreeSet::new();
    while let Some(command) = j.current().cloned() {
        kinds.insert(match command {
            ExecutionCommand::CreateDirectory { .. } => "mkdir",
            ExecutionCommand::MoveFile { .. } => "move",
            ExecutionCommand::RenameFile { .. } => "rename",
            ExecutionCommand::Recycle { .. } => "recycle",
            ExecutionCommand::MoveToTrash { .. } => "trash",
        });
        j.dispatch().unwrap();
        let d = ExecutionDisposition::abandon_remaining(&j, Env::Open115, 0, &j.hash().unwrap())
            .unwrap();
        assert_eq!(d.snapshot().closed_revision, 1);
        let create = matches!(command, ExecutionCommand::CreateDirectory { .. });
        j.receipt(create.then(|| "900".into())).unwrap();
        let d2 = ExecutionDisposition::abandon_remaining(&j, Env::Open115, 1, &j.hash().unwrap())
            .unwrap();
        assert_eq!(d2.snapshot().closed_revision, 2);
        world = j.expected(true).unwrap();
        j.observe_after(&world).unwrap();
    }
    assert_eq!(
        kinds,
        std::collections::BTreeSet::from(["mkdir", "move", "rename"])
    );
    assert!(
        ExecutionDisposition::abandon_remaining(&j, Env::Open115, 0, &j.hash().unwrap()).is_err()
    );
}

#[test]
fn disposition_restore_authenticates_all_bindings_and_format() {
    use crate::{
        DispositionSnapshot, ExecutionDisposition, enums::OrganizerExecutionEnvironment as Env,
    };
    let (_, j, _) = fixture(&["旅行-old.mp4"]);
    let d =
        ExecutionDisposition::abandon_remaining(&j, Env::Open115, 7, &j.hash().unwrap()).unwrap();
    let original = serde_json::to_value(d.snapshot()).unwrap();
    for (field, forged) in [
        ("version", serde_json::json!(2)),
        ("kind", serde_json::json!("force_ignore")),
        ("execution_id", serde_json::json!(uuid::Uuid::now_v7())),
        ("preview_run_id", serde_json::json!(uuid::Uuid::now_v7())),
        ("rule_id", serde_json::json!(uuid::Uuid::now_v7())),
        ("environment", serde_json::json!("OFFLINE")),
        ("expected_revision", serde_json::json!(6)),
        ("closed_revision", serde_json::json!(9)),
        ("journal_hash", serde_json::json!("0".repeat(64))),
    ] {
        let mut value = original.clone();
        value[field] = forged;
        let snapshot: DispositionSnapshot = serde_json::from_value(value).unwrap();
        assert!(
            ExecutionDisposition::restore(&j, Env::Open115, 8, snapshot).is_err(),
            "{field}"
        );
    }
    assert!(ExecutionDisposition::restore(&j, Env::Open115, 7, d.snapshot().clone()).is_err());
    let mut unknown = original;
    unknown["extra"] = serde_json::json!(true);
    assert!(serde_json::from_value::<DispositionSnapshot>(unknown).is_err());
}

#[test]
fn automatic_candidates_exclude_conflicts_missing_identity_and_incomplete_subtitles() {
    let (plan, _, _) = fixture_with_auto(
        &[
            "Film-old.mkv",
            "Other-old.mkv",
            "Third-old.mkv",
            "Last-old.mkv",
        ],
        true,
    );
    let mut snapshot = plan.snapshot().clone();
    snapshot.existing_target_names.push("Film".into());
    snapshot
        .entries
        .iter_mut()
        .find(|e| e.file_id == "102")
        .unwrap()
        .sha1 = None;
    let mut sub = snapshot
        .entries
        .iter()
        .find(|e| e.file_id == "101")
        .unwrap()
        .clone();
    sub.file_id = "200".into();
    sub.name = "Other-old.zh.srt".into();
    sub.relative_path = sub.name.clone();
    snapshot.entries.push(sub);
    snapshot.config.inbox_baseline = Some(crate::InboxBaseline {
        revision: uuid::Uuid::now_v7(),
        protected: Default::default(),
        downloading: ["200".to_owned()].into(),
    });
    let plan = OrganizerEngine::new(snapshot.config.clone())
        .unwrap()
        .plan_from_snapshot(snapshot)
        .unwrap();
    assert!(
        plan.items()
            .iter()
            .any(|i| i.status() == ItemStatus::SkipDownloading)
    );
    let last = plan
        .items()
        .iter()
        .find(|i| i.source_id() == "103")
        .unwrap();
    assert_eq!(
        automatic_selection(&plan),
        Some(vec![last.item_id().to_owned()])
    );
}

#[test]
fn automatic_second_read_can_only_narrow_a_batch_and_keeps_shared_targets_together() {
    let (prior, _, _) = fixture_with_auto(&["Film-old.mkv", "Other-old.mkv"], true);
    let ids = automatic_selection(&prior).unwrap();
    let mut snapshot = prior.snapshot().clone();
    let engine = OrganizerEngine::new(snapshot.config.clone()).unwrap();
    snapshot.entries[0].sha1 = Some("b".repeat(40));
    let fresh = engine.plan_from_snapshot(snapshot.clone()).unwrap();
    assert_eq!(
        fresh.stable_selection(&prior, &ids).unwrap(),
        [fresh.items()[1].item_id()]
    );
    assert!(fresh.stable_selection(&prior, &ids[..1]).is_err());
    snapshot.entries[1].size_bytes = "12".into();
    assert!(
        engine
            .plan_from_snapshot(snapshot)
            .unwrap()
            .stable_selection(&prior, &ids)
            .is_err()
    );
    let (seed, _, _) = fixture_with_auto(
        &["ShowA.2024.S01E02.1080p.mkv", "ShowB.2025.S01E01.1080p.mkv"],
        true,
    );
    let mut snapshot = seed.snapshot().clone();
    snapshot.config =
        serde_json::from_str(include_str!("../../../web/src/pages/storage/series.json")).unwrap();
    snapshot.config.merge_existing_folders = true;
    snapshot.config.auto_execute = true;
    snapshot.existing_target_names = vec![
        "ShowA (2024)".into(),
        "ShowA (2024)/Season 01".into(),
        "ShowA (2024)/Season 01/ShowA - S01E01.mkv".into(),
    ];
    let engine = OrganizerEngine::new(snapshot.config.clone()).unwrap();
    let before = engine.plan_from_snapshot(snapshot.clone()).unwrap();
    let mut later = snapshot.entries[0].clone();
    later.file_id = "400".into();
    later.name = "ShowA - S01E01.zh.ass".into();
    later.relative_path = later.name.clone();
    snapshot.entries.push(later);
    let after = engine.plan_from_snapshot(snapshot).unwrap();
    assert_eq!(automatic_selection(&after).unwrap().len(), 3);
    let selected = after
        .stable_selection(&before, &automatic_selection(&before).unwrap())
        .unwrap();
    assert_eq!(
        selected,
        [after
            .items()
            .iter()
            .find(|i| i.source_id() == "101")
            .unwrap()
            .item_id()]
    );
}
