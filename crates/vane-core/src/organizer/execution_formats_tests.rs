use super::*;
use crate::organizer::{
    InputEntry, NamingInput, OrganizerEngine, OrganizerRuleConfig, PlanBinding, RenameOperation,
    RenamePipeline, RenameStep,
};

fn replace(pattern: &str, replacement: &str) -> RenameStep {
    RenameStep {
        name: "rename".into(),
        enabled: true,
        operation: RenameOperation::Replace {
            pattern: pattern.into(),
            replacement: replacement.into(),
            replace_all: true,
            require_match: false,
        },
    }
}

fn plan(names: &[&str], steps: Vec<RenameStep>) -> OrganizerPlan {
    let mut entries = vec![InputEntry {
        file_id: "50".into(),
        parent_id: "10".into(),
        name: "collection".into(),
        relative_path: "collection".into(),
        is_dir: true,
        size_bytes: "0".into(),
        sha1: None,
        mtime: None,
    }];
    entries.extend(names.iter().enumerate().map(|(i, name)| {
        InputEntry {
            file_id: (100 + i).to_string(),
            parent_id: "50".into(),
            name: (*name).into(),
            relative_path: format!("collection/{name}"),
            is_dir: false,
            size_bytes: if is_subtitle(name) {
                "128"
            } else {
                "104857600"
            }
            .into(),
            sha1: Some("a".repeat(40)),
            mtime: Some("2026-12-01T00:00:00Z".into()),
        }
    }));
    OrganizerEngine::new(OrganizerRuleConfig {
        folder_pipeline: RenamePipeline {
            input: NamingInput::DirectoryName,
            steps: vec![],
        },
        filename_pipeline: RenamePipeline {
            input: NamingInput::VideoStem,
            steps,
        },
        ..Default::default()
    })
    .unwrap()
    .plan(
        entries,
        vec![],
        Some(PlanBinding {
            rule_id: uuid::Uuid::now_v7().to_string(),
            rule_hash: "a".repeat(64),
            account_id: uuid::Uuid::now_v7().to_string(),
            source_dir_id: "10".into(),
            target_dir_id: "20".into(),
            trash_dir_id: None,
        }),
    )
    .unwrap()
}

fn journal(plan: &OrganizerPlan) -> Result<ExecutionJournal, Error> {
    ExecutionJournal::new(
        uuid::Uuid::now_v7().to_string(),
        uuid::Uuid::now_v7().to_string(),
        plan,
        plan.items().iter().map(|i| i.item_id().into()).collect(),
        plan.snapshot()
            .entries
            .iter()
            .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
            .collect(),
    )
}

/// Independent provider simulation rejects name collisions before changing any fact.
fn apply(command: &ExecutionCommand, world: &mut ExecutionWorld) -> Option<String> {
    let occupied = |parent: &str, name: &str, excluding: &str| {
        world.iter().any(|(id, f)| {
            id != excluding
                && f.parent_id == parent
                && f.name.nfc().collect::<String>().to_lowercase()
                    == name.nfc().collect::<String>().to_lowercase()
        })
    };
    match command {
        ExecutionCommand::CreateDirectory { parent_id, name } => {
            assert!(!occupied(parent_id, name, "900"));
            assert!(
                world
                    .insert(
                        "900".into(),
                        ExecutionFact {
                            parent_id: parent_id.clone(),
                            name: name.clone(),
                            is_dir: true,
                            size_bytes: "0".into(),
                            sha1: None,
                            mtime: None
                        }
                    )
                    .is_none()
            );
            Some("900".into())
        }
        ExecutionCommand::MoveFile {
            file_id,
            directory_step,
        } => {
            assert_eq!(*directory_step, 0);
            assert!(!occupied("900", &world[file_id].name, file_id));
            world.get_mut(file_id).unwrap().parent_id = "900".into();
            None
        }
        ExecutionCommand::RenameFile {
            file_id,
            directory_step,
            name,
        } => {
            assert_eq!(*directory_step, 0);
            assert_eq!(world[file_id].parent_id, "900");
            assert!(!occupied("900", name, file_id));
            world.get_mut(file_id).unwrap().name = name.clone();
            None
        }
    }
}

#[test]
fn mixed_videos_and_localized_subtitles_keep_residue_and_recover_every_checkpoint() {
    let p = plan(
        &[
            "part1-old.MKV",
            "part1-old.chs.SRT",
            "part1-old.en.ass",
            "part2-old.mp4",
            "part2-old.idx",
            "part2-old.sub",
            "unbound.srt",
            "readme.txt",
        ],
        vec![replace("-old$", "")],
    );
    assert_eq!(p.items().len(), 1);
    assert_eq!(p.items()[0].files().len(), 6);
    let mut j = journal(&p).unwrap();
    assert_eq!(j.snapshot().version, 2);
    let mut world = j.snapshot().baseline.clone();
    let residue = [
        world["106"].clone(),
        world["107"].clone(),
        world["50"].clone(),
    ];
    j.start(&world).unwrap();
    while let Some(command) = j.current().cloned() {
        j.dispatch().unwrap();
        j = ExecutionJournal::restore(&p, j.snapshot().clone()).unwrap();
        let receipt = apply(&command, &mut world);
        j.receipt(receipt).unwrap();
        j = ExecutionJournal::restore(&p, j.snapshot().clone()).unwrap();
        j.observe_after(&world).unwrap();
        j = ExecutionJournal::restore(&p, j.snapshot().clone()).unwrap();
    }
    assert_eq!(j.snapshot().status, Status::Completed);
    for (i, name) in [
        "part1.MKV",
        "part1.chs.SRT",
        "part1.en.ass",
        "part2.mp4",
        "part2.idx",
        "part2.sub",
    ]
    .iter()
    .enumerate()
    {
        let f = &world[&(100 + i).to_string()];
        assert_eq!(f.name, *name);
        assert_eq!(f.parent_id, "900");
        assert_eq!(f.sha1.as_deref(), Some("a".repeat(40).as_str()));
    }
    assert_eq!(
        [
            world["106"].clone(),
            world["107"].clone(),
            world["50"].clone()
        ],
        residue
    );
}

#[test]
fn every_supported_subtitle_preserves_language_extension_and_case() {
    for ext in ["srt", "ASS", "ssa", "VTT", "sub", "SUP", "idx"] {
        let name = format!("movie-old.zh-cn.{ext}");
        let p = plan(&["movie-old.mkv", &name], vec![replace("-old$", "")]);
        let j = journal(&p).unwrap();
        assert!(j.commands().iter().any(|c| matches!(c, ExecutionCommand::RenameFile { name, .. } if name == &format!("movie.zh-cn.{ext}"))));
    }
    for ext in ["mp4", "MP4", "mkv", "MKV"] {
        assert!(
            journal(&plan(
                &[&format!("movie-old.{ext}")],
                vec![replace("-old$", "")]
            ))
            .is_ok()
        );
    }
}

#[test]
fn legacy_journals_keep_their_original_commands_and_cannot_gain_new_types() {
    let p = plan(&["a-old.mp4", "b-old.mp4"], vec![replace("-old$", "")]);
    let modern = journal(&p).unwrap();
    let mut old = modern.snapshot().clone();
    old.version = 1;
    let mut legacy = ExecutionJournal::restore(&p, old).unwrap();
    assert_eq!(legacy.commands(), modern.commands());
    assert!(matches!(
        legacy.commands(),
        [
            ExecutionCommand::CreateDirectory { .. },
            ExecutionCommand::MoveFile { .. },
            ExecutionCommand::MoveFile { .. },
            ExecutionCommand::RenameFile { .. },
            ExecutionCommand::RenameFile { .. }
        ]
    ));
    let world = legacy.snapshot().baseline.clone();
    legacy.start(&world).unwrap();
    legacy.dispatch().unwrap();
    let restored = ExecutionJournal::restore(&p, legacy.snapshot().clone()).unwrap();
    assert_eq!(restored.snapshot().version, 1);
    let mut upgraded = legacy.snapshot().clone();
    upgraded.version = 2;
    assert!(
        legacy
            .validate_successor(&ExecutionJournal::restore(&p, upgraded).unwrap())
            .is_err()
    );
    for names in [&["a.mkv"][..], &["a.mp4", "a.srt"][..], &["a.MP4"][..]] {
        let p = plan(names, vec![]);
        let mut snapshot = journal(&p).unwrap().snapshot().clone();
        snapshot.version = 1;
        assert!(matches!(
            ExecutionJournal::restore(&p, snapshot.clone()),
            Err(Error::UnsupportedExecution(
                ExecutionBlockReason::UnsupportedFileType
            ))
        ));
        snapshot.version = 3;
        assert!(ExecutionJournal::restore(&p, snapshot).is_err());
    }
}

#[test]
fn supported_format_does_not_bypass_identity_or_keep_requirements() {
    let p = plan(&["a.mkv", "a.srt"], vec![]);
    for missing_hash in [false, true] {
        let mut entries = p.snapshot().entries.clone();
        let subtitle = entries.iter_mut().find(|e| e.name == "a.srt").unwrap();
        if missing_hash {
            subtitle.sha1 = None;
        } else {
            subtitle.size_bytes = "0".into();
        }
        let invalid = OrganizerEngine::new(p.snapshot().config.clone())
            .unwrap()
            .plan(entries, vec![], p.snapshot().binding.clone())
            .unwrap();
        assert!(matches!(
            journal(&invalid),
            Err(Error::UnsupportedExecution(
                ExecutionBlockReason::MissingFileIdentity
            ))
        ));
    }
    let mut config = p.snapshot().config.clone();
    config.cleanup_mode = CleanupMode::Delete;
    let cleanup = OrganizerEngine::new(config)
        .unwrap()
        .plan(
            p.snapshot().entries.clone(),
            vec![],
            p.snapshot().binding.clone(),
        )
        .unwrap();
    assert!(matches!(
        journal(&cleanup),
        Err(Error::UnsupportedExecution(
            ExecutionBlockReason::KeepRequired
        ))
    ));
}

#[test]
fn execution_uses_preview_extensions_including_custom_types_and_preserves_other_files() {
    let template = plan(
        &["movie-old.mkv", "movie-old.chs.srt", "notes.bin"],
        vec![replace("-old$", "")],
    );
    for ext in crate::config::DEFAULT_VIDEO_EXTS
        .iter()
        .copied()
        .chain(["vanevid"])
    {
        for ext in [ext.to_owned(), ext.to_uppercase()] {
            let mut entries = template.snapshot().entries.clone();
            let video = entries.iter_mut().find(|e| e.file_id == "100").unwrap();
            video.name = format!("movie-old.{ext}");
            video.relative_path = format!("collection/{}", video.name);
            let p = OrganizerEngine::with_video_extensions(
                template.snapshot().config.clone(),
                &[ext.to_lowercase()],
            )
            .unwrap()
            .plan(entries, vec![], template.snapshot().binding.clone())
            .unwrap();
            assert_eq!(p.items()[0].files().len(), 2);
            let mut j = journal(&p).unwrap();
            let mut world = j.snapshot().baseline.clone();
            let residue = world["102"].clone();
            j.start(&world).unwrap();
            while let Some(command) = j.current().cloned() {
                j.dispatch().unwrap();
                let receipt = apply(&command, &mut world);
                j.receipt(receipt).unwrap();
                j.observe_after(&world).unwrap();
                j = ExecutionJournal::restore(&p, j.snapshot().clone()).unwrap();
            }
            assert_eq!(j.snapshot().status, Status::Completed);
            assert_eq!(world["100"].name, format!("movie.{ext}"));
            assert_eq!(world["101"].name, "movie.chs.srt");
            assert_eq!(world["102"], residue);
        }
    }
}

#[test]
fn multipart_video_and_subtitle_rename_dependencies_never_overwrite_another_source() {
    let p = plan(
        &["clip-a.mkv", "clip-a.en.srt", "clip-b.mkv", "clip-b.en.srt"],
        vec![
            replace("-a$", "-temp"),
            replace("-b$", "-c"),
            replace("-temp$", "-b"),
        ],
    );
    let mut j = journal(&p).unwrap();
    let mut world = j.snapshot().baseline.clone();
    j.start(&world).unwrap();
    while let Some(command) = j.current().cloned() {
        j.dispatch().unwrap();
        let receipt = apply(&command, &mut world);
        j.receipt(receipt).unwrap();
        j.observe_after(&world).unwrap();
    }
    assert_eq!(world["100"].name, "clip-b.mkv");
    assert_eq!(world["101"].name, "clip-b.en.srt");
    assert_eq!(world["102"].name, "clip-c.mkv");
    assert_eq!(world["103"].name, "clip-c.en.srt");
    let cycle = plan(
        &["clip-a.mkv", "clip-a.en.srt", "clip-b.mkv", "clip-b.en.srt"],
        vec![
            replace("-a$", "-temp"),
            replace("-b$", "-a"),
            replace("-temp$", "-b"),
        ],
    );
    assert!(matches!(
        journal(&cycle),
        Err(Error::UnsupportedExecution(
            ExecutionBlockReason::RenameCycle
        ))
    ));
}
