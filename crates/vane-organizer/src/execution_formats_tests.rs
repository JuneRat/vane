use super::*;
use crate::{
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
            manual_source_path: None,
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
        ExecutionCommand::CreateDirectory {
            parent_id, name, ..
        } => {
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
            ..
        } => {
            assert_eq!(*directory_step, Some(0));
            assert!(!occupied("900", &world[file_id].name, file_id));
            world.get_mut(file_id).unwrap().parent_id = "900".into();
            None
        }
        ExecutionCommand::RenameFile {
            file_id,
            directory_step,
            name,
            ..
        } => {
            assert_eq!(*directory_step, Some(0));
            assert_eq!(world[file_id].parent_id, "900");
            assert!(!occupied("900", name, file_id));
            world.get_mut(file_id).unwrap().name = name.clone();
            None
        }
        ExecutionCommand::Recycle { file_id, .. } => {
            world.remove(file_id).unwrap();
            None
        }
        ExecutionCommand::MoveToTrash {
            file_id,
            trash_dir_id,
        } => {
            assert!(world[file_id].is_dir);
            assert!(!occupied(trash_dir_id, &world[file_id].name, file_id));
            world.get_mut(file_id).unwrap().parent_id = trash_dir_id.clone();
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
fn unsupported_journal_versions_are_rejected() {
    let p = plan(&["a.mp4"], vec![]);
    for version in [0, 1, 3] {
        let mut snapshot = journal(&p).unwrap().snapshot().clone();
        snapshot.version = version;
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
            ExecutionBlockReason::DeleteUnsupported
        ))
    ));
}

#[test]
fn move_to_trash_dir_moves_leftover_source_folder_and_blocks_trash_name_collision() {
    let base = plan(
        &["movie-old.mkv", "movie-old.chs.srt", "notes.txt"],
        vec![replace("-old$", "")],
    );
    let mut config = base.snapshot().config.clone();
    config.cleanup_mode = CleanupMode::MoveToTrashDir;
    let mut binding = base.snapshot().binding.clone().unwrap();
    binding.trash_dir_id = None;
    let missing_trash = OrganizerEngine::new(config.clone())
        .unwrap()
        .plan(
            base.snapshot().entries.clone(),
            vec![],
            Some(binding.clone()),
        )
        .unwrap();
    assert!(matches!(
        journal(&missing_trash),
        Err(Error::UnsupportedExecution(
            ExecutionBlockReason::TrashDirRequired
        ))
    ));

    binding.trash_dir_id = Some("30".into());
    let collided = OrganizerEngine::new(config.clone())
        .unwrap()
        .plan_with_trash(
            base.snapshot().entries.clone(),
            vec![],
            vec!["COLLECTION".into()],
            Some(binding.clone()),
        )
        .unwrap();
    assert!(matches!(
        ExecutionJournal::validate_selection(
            &collided,
            &[collided.items()[0].item_id().to_owned()]
        ),
        Err(Error::UnsupportedExecution(
            ExecutionBlockReason::TrashNameConflict
        ))
    ));

    let p = OrganizerEngine::new(config)
        .unwrap()
        .plan_with_trash(
            base.snapshot().entries.clone(),
            vec![],
            vec!["OtherTrash".into()],
            Some(binding),
        )
        .unwrap();
    assert_eq!(p.items()[0].cleanup().len(), 1);
    assert!(p.items()[0].remove_source_dir());
    let mut baseline: ExecutionWorld = p
        .snapshot()
        .entries
        .iter()
        .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
        .collect();
    baseline.insert(
        "999".into(),
        ExecutionFact {
            parent_id: "30".into(),
            name: "OtherTrash".into(),
            is_dir: true,
            size_bytes: "0".into(),
            sha1: None,
            mtime: None,
        },
    );
    let mut j = ExecutionJournal::new(
        uuid::Uuid::now_v7().to_string(),
        uuid::Uuid::now_v7().to_string(),
        &p,
        vec![p.items()[0].item_id().to_owned()],
        baseline.clone(),
    )
    .unwrap();
    assert!(matches!(
        j.commands().last(),
        Some(ExecutionCommand::MoveToTrash {
            file_id,
            trash_dir_id
        }) if file_id == "50" && trash_dir_id == "30"
    ));
    let mut world = baseline;
    j.start(&world).unwrap();
    while let Some(command) = j.current().cloned() {
        j.dispatch().unwrap();
        let receipt = apply(&command, &mut world);
        j.receipt(receipt).unwrap();
        j.observe_after(&world).unwrap();
        j = ExecutionJournal::restore(&p, j.snapshot().clone()).unwrap();
    }
    assert_eq!(j.snapshot().status, Status::Completed);
    // Videos and subtitles moved to archive ("900"), while source dir ("50") and leftover notes ("102") moved to trash ("30").
    assert_eq!(world["100"].parent_id, "900");
    assert_eq!(world["101"].parent_id, "900");
    assert_eq!(world["50"].parent_id, "30");
    assert_eq!(world["102"].parent_id, "50");
}

#[test]
fn execution_uses_preview_extensions_including_custom_types_and_preserves_other_files() {
    let template = plan(
        &["movie-old.mkv", "movie-old.chs.srt", "notes.bin"],
        vec![replace("-old$", "")],
    );
    for ext in vane_core::config::DEFAULT_VIDEO_EXTS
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

#[test]
fn seasons_reuse_verified_parent_and_restore_nested_receipts() {
    let base = plan(
        &[
            "Show.2024.S1E2.mp4",
            "Show.2024.S1E2.zh.srt",
            "Show.2024.S2E1.mp4",
        ],
        vec![],
    );
    let config =
        serde_json::from_str(include_str!("../../../web/src/pages/storage/series.json")).unwrap();
    let p = OrganizerEngine::new(config)
        .unwrap()
        .plan(
            base.snapshot().entries.clone(),
            vec![],
            base.snapshot().binding.clone(),
        )
        .unwrap();
    let item = &p.items()[0];
    assert_eq!(item.folder_name(), Some("Show (2024)"));
    assert_eq!(item.files()[0].target_name(), "Show - S01E02.mp4");
    let mut j = journal(&p).unwrap();
    j.start(&j.snapshot().baseline.clone()).unwrap();
    let mut id = 900;
    while let Some(command) = j.current().cloned() {
        j.dispatch().unwrap();
        let created = matches!(command, ExecutionCommand::CreateDirectory { .. }).then(|| {
            id += 1;
            id.to_string()
        });
        j.receipt(created).unwrap();
        j = ExecutionJournal::restore(&p, j.snapshot().clone()).unwrap();
        j.observe_after(&j.expected(true).unwrap()).unwrap();
    }
    let w = j.expected(false).unwrap();
    assert_eq!(w["902"].parent_id, "901");
    assert_eq!(w["902"].name, "Season 01");
    assert_eq!(w["100"].parent_id, "902");
    assert_eq!(w["101"].parent_id, "902");
    assert_eq!(w["102"].parent_id, "903");
    assert_eq!(w["903"].name, "Season 02");
}

#[test]
fn manual_recycle_requires_verified_media_empty_directory_and_positive_receipt() {
    let base = plan(&["movie.mkv", "movie.srt", "ad.txt"], vec![]);
    let mut config = base.snapshot().config.clone();
    config.cleanup_mode = CleanupMode::Delete;
    let mut binding = base.snapshot().binding.clone().unwrap();
    binding.manual_source_path = Some("/Inbox".into());
    let p = OrganizerEngine::new(config)
        .unwrap()
        .plan(base.snapshot().entries.clone(), vec![], Some(binding))
        .unwrap();
    let mut j = journal(&p).unwrap();
    let mut world = j.expected(false).unwrap();
    j.start(&world).unwrap();
    let mut recycled = vec![];
    while let Some(command) = j.current().cloned() {
        j.check_before(&world).unwrap();
        j.dispatch().unwrap();
        let receipt = apply(&command, &mut world);
        if let ExecutionCommand::Recycle { file_id, .. } = command {
            assert_eq!(world["100"].parent_id, "900");
            assert_eq!(world["101"].parent_id, "900");
            assert!(j.observe_after(&world).is_err());
            assert!(j.dispatch().is_err());
            recycled.push(file_id);
        }
        j.receipt(receipt).unwrap();
        j.observe_after(&world).unwrap();
        j = ExecutionJournal::restore(&p, j.snapshot().clone()).unwrap();
    }
    assert_eq!(recycled, ["102", "50"]);
    assert_eq!(j.snapshot().status, Status::Completed);
}

#[test]
fn manual_recycle_protects_retained_files_and_unarchived_videos() {
    let base = plan(
        &[
            "movie.mkv",
            "poster.jpg",
            "ad.txt",
            "unknown.xyz",
            "movie.nfo",
        ],
        vec![],
    );
    let mut config = base.snapshot().config.clone();
    config.cleanup_mode = CleanupMode::Delete;
    config.preserve_sidecars = true;
    let mut binding = base.snapshot().binding.clone().unwrap();
    binding.manual_source_path = Some("/Inbox".into());
    let engine = OrganizerEngine::new(config).unwrap();
    let mut entries = base.snapshot().entries.clone();
    let p = engine
        .plan(entries.clone(), vec![], Some(binding.clone()))
        .unwrap();
    assert_eq!(p.items()[0].cleanup().len(), 1);
    assert_eq!(p.items()[0].cleanup()[0].name, "ad.txt");
    assert!(!p.items()[0].remove_source_dir());
    let extra = entries
        .iter_mut()
        .find(|e| e.name == "unknown.xyz")
        .unwrap();
    extra.name = "sample.mp4".into();
    extra.relative_path = "collection/sample.mp4".into();
    extra.size_bytes = "2000".into();
    let p = engine.plan(entries, vec![], Some(binding)).unwrap();
    assert!(p.items()[0].cleanup().is_empty());
    assert!(!p.items()[0].remove_source_dir());
}

fn addon_config(base: &OrganizerPlan) -> OrganizerRuleConfig {
    let mut config = base.snapshot().config.clone();
    config.addons=serde_json::from_value(serde_json::json!([
        {"name":"LTX","position":"SUFFIX","text":"LTX","separator":"-","file":true,"folder":false},
        {"name":"4K","position":"SUFFIX","text":"4K","separator":"_","file":true,"folder":true},
        {"name":"收藏","position":"PREFIX","text":"收藏","separator":" · ","file":false,"folder":true}
    ])).unwrap();
    config.addon_order = vec!["LTX".into(), "4K".into(), "收藏".into()];
    config
}

#[test]
fn addons_apply_once_to_final_names_and_matching_subtitles() {
    let base = plan(
        &[
            "ABP-123-old.MKV",
            "ABP-123-old.zh.SRT",
            "ABP-123-old.en.ass",
        ],
        vec![replace("-old$", "")],
    );
    let config = addon_config(&base);
    let render = |cfg| {
        OrganizerEngine::new(cfg)
            .unwrap()
            .plan(
                base.snapshot().entries.clone(),
                vec![],
                base.snapshot().binding.clone(),
            )
            .unwrap()
    };
    let p = render(config.clone());
    let item = &p.items()[0];
    assert_eq!(item.folder_name(), Some("收藏 · collection_4K"));
    let mut names: Vec<_> = item.files().iter().map(|file| file.target_name()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "ABP-123-LTX_4K.MKV",
            "ABP-123-LTX_4K.en.ass",
            "ABP-123-LTX_4K.zh.SRT"
        ]
    );
    let j = journal(&p).unwrap();
    assert_eq!(
        j.commands()
            .iter()
            .filter(|c| matches!(c, ExecutionCommand::RenameFile { .. }))
            .count(),
        3
    );
    assert_eq!(config.decorate("ABP-123-ltx_4K", false), "ABP-123-ltx_4K");
    assert_eq!(
        config.decorate("ABP-123-LTX2", false),
        "ABP-123-LTX2-LTX_4K"
    );
    let mut joined = config.clone();
    for a in &mut joined.addons {
        a.separator.clear();
    }
    assert_eq!(joined.decorate("ABP-123LTX4K", false), "ABP-123LTX4K");
    let mut flipped = config;
    flipped.addon_order.swap(0, 1);
    let other = render(flipped);
    assert_ne!(p.hash(), other.hash());
    assert!(
        other.items()[0]
            .files()
            .iter()
            .all(|f| f.target_name().starts_with("ABP-123_4K-LTX."))
    );
}

#[test]
fn addons_check_final_collisions_bounds_and_invalid_definitions() {
    let base = plan(&["ABP-123.mp4", "ABP-123-ltx.mp4"], vec![]);
    let config = addon_config(&base);
    let p = OrganizerEngine::new(config.clone())
        .unwrap()
        .plan(
            base.snapshot().entries.clone(),
            vec![],
            base.snapshot().binding.clone(),
        )
        .unwrap();
    assert_eq!(p.items()[0].status(), ItemStatus::SkipFilenameConflict);
    for field in [
        "duplicate",
        "unknown",
        "separator",
        "empty_scope",
        "text",
        "duplicate_name",
    ] {
        let mut bad = config.clone();
        match field {
            "duplicate" => bad.addon_order.push("LTX".into()),
            "unknown" => bad.addon_order[0] = "unknown".into(),
            "separator" => bad.addons[0].separator = "/".into(),
            "empty_scope" => bad.addons[0].file = false,
            "text" => bad.addons[0].text = "../x".into(),
            _ => bad.addons[1].name = "ltx".into(),
        }
        assert!(OrganizerEngine::new(bad).is_err());
    }
    let base = plan(&[&format!("{}.mp4", "x".repeat(250))], vec![]);
    let p = OrganizerEngine::new(addon_config(&base))
        .unwrap()
        .plan(
            base.snapshot().entries.clone(),
            vec![],
            base.snapshot().binding.clone(),
        )
        .unwrap();
    assert_eq!(p.items()[0].status(), ItemStatus::SkipInvalidName);
}

#[test]
fn addons_numbered_preset_preserves_code_and_version() {
    for (input, expected) in [
        ("ABP-123-ch.mp4", "ABP-123-C-LTX.mp4"),
        ("ABP-123-ltx.mp4", "ABP-123-LTX.mp4"),
    ] {
        let base = plan(&[input], vec![]);
        let config = OrganizerRuleConfig {
            addons: addon_config(&base).addons,
            addon_order: vec!["LTX".into()],
            ..Default::default()
        };
        let p = OrganizerEngine::new(config)
            .unwrap()
            .plan(
                base.snapshot().entries.clone(),
                vec![],
                base.snapshot().binding.clone(),
            )
            .unwrap();
        assert_eq!(p.items()[0].folder_name(), Some("ABP-123"));
        assert_eq!(p.items()[0].files()[0].target_name(), expected);
    }
}

#[test]
fn persisted_move_batch_verifies_all_members_and_never_replays_partial_effects() {
    let p = plan(&["movie.mkv", "movie.zh.srt", "movie.en.ass"], vec![]);
    let mut j = journal(&p).unwrap();
    let mut world = j.expected(false).unwrap();
    j.start(&world).unwrap();
    j.dispatch_batch().unwrap();
    let receipt = apply(j.current().unwrap(), &mut world);
    j.receipt(receipt).unwrap();
    j.observe_after(&world).unwrap();
    let ready = j.clone();
    j.dispatch_batch().unwrap();
    ready.validate_successor(&j).unwrap();
    assert_eq!(j.in_flight().len(), 3);
    let mut corrupt = j.snapshot().clone();
    corrupt.steps[2].accepted = true;
    assert!(ExecutionJournal::restore(&p, corrupt).is_err());
    let mut truncated = j.snapshot().clone();
    truncated.steps[3] = ExecutionStep::default();
    assert!(ExecutionJournal::restore(&p, truncated).is_err());
    let mut old = ready.clone();
    old.dispatch().unwrap();
    let old = ExecutionJournal::restore(&p, old.snapshot().clone()).unwrap();
    assert_eq!(old.in_flight().len(), 1);
    let mut refused = j.clone();
    refused.rate_limited().unwrap();
    let mut resumed = ExecutionJournal::restore(&p, refused.snapshot().clone()).unwrap();
    resumed.start(&world).unwrap();
    assert_eq!(resumed.snapshot(), ready.snapshot());
    let mut withdrawn = j.clone();
    withdrawn.not_sent(&world, true).unwrap();
    withdrawn.start(&world).unwrap();
    assert_eq!(withdrawn.snapshot(), ready.snapshot());
    let mut restored = ExecutionJournal::restore(&p, j.snapshot().clone()).unwrap();
    let batch = restored.in_flight().to_vec();
    apply(&batch[0], &mut world);
    assert!(restored.observe_after(&world).is_err());
    assert!(restored.dispatch_batch().is_err());
    assert!(restored.start(&world).is_err());
    for c in &batch[1..] {
        apply(c, &mut world);
    }
    for id in ["100", "101", "102"] {
        world.get_mut(id).unwrap().mtime = Some("2026-12-20T10:00:00Z".into());
    }
    restored.observe_after(&world).unwrap();
    j.validate_successor(&restored).unwrap();
    assert_eq!(restored.expected(false).unwrap(), world);
    assert_eq!(restored.snapshot().status, Status::Completed);
}

#[test]
fn only_unrelated_directories_are_reused_until_the_last_write() {
    let p = plan(
        &["movie.mkv", "movie.zh.srt"],
        vec![replace("movie", "renamed")],
    );
    let mut j = journal(&p).unwrap();
    let mut world = j.expected(false).unwrap();
    j.start(&world).unwrap();
    let mut reused = false;
    while j.current().is_some() {
        j.dispatch_batch().unwrap();
        let mut receipt = None;
        for cmd in j.in_flight() {
            receipt = apply(cmd, &mut world);
        }
        j.receipt(receipt).unwrap();
        if matches!(j.current(), Some(ExecutionCommand::MoveFile { .. })) {
            assert_eq!(j.archive_child_for_rename(), Some(("900", "collection")));
        } else {
            assert!(j.archive_child_for_rename().is_none());
        }
        let dirs = j.reusable_directories().unwrap();
        assert!(!dirs.contains("900"));
        if j.current_index().unwrap() + j.in_flight().len() == j.commands().len() {
            assert!(dirs.is_empty());
            let mut changed = world.clone();
            let mut foreign = world["100"].clone();
            foreign.parent_id = "50".into();
            foreign.name = "outside.txt".into();
            changed.insert("999".into(), foreign);
            assert!(j.clone().observe_after(&changed).is_err());
        } else if matches!(j.current(), Some(ExecutionCommand::RenameFile { .. })) {
            assert!(dirs.contains("50"));
            reused = true;
        } else {
            assert!(!dirs.contains("50"));
        }
        j.observe_after(&world).unwrap();
    }
    assert!(reused);
}

#[test]
fn recycle_batch_waits_only_for_unchanged_survivors_and_requires_a_receipt() {
    let base = plan(&["movie.mkv", "ad.txt", "ad2.txt"], vec![]);
    let mut config = base.snapshot().config.clone();
    config.cleanup_mode = CleanupMode::Delete;
    let mut binding = base.snapshot().binding.clone().unwrap();
    binding.manual_source_path = Some("/Inbox".into());
    let p = OrganizerEngine::new(config)
        .unwrap()
        .plan(base.snapshot().entries.clone(), vec![], Some(binding))
        .unwrap();
    let mut j = journal(&p).unwrap();
    let mut world = j.expected(false).unwrap();
    j.start(&world).unwrap();
    while !matches!(j.current(), Some(ExecutionCommand::Recycle { .. })) {
        j.dispatch_batch().unwrap();
        let receipt = apply(j.current().unwrap(), &mut world);
        j.receipt(receipt).unwrap();
        if matches!(
            j.commands().get(j.current_index().unwrap() + 1),
            Some(ExecutionCommand::Recycle { .. })
        ) {
            assert!(j.reusable_directories().unwrap().is_empty());
            let mut changed = world.clone();
            let mut foreign = world["100"].clone();
            foreign.parent_id = "50".into();
            foreign.name = "outside.txt".into();
            changed.insert("999".into(), foreign);
            assert!(j.clone().observe_after(&changed).is_err());
        }
        j.observe_after(&world).unwrap();
    }
    j.dispatch_batch().unwrap();
    assert_eq!(j.in_flight().len(), 2);
    let mut no_receipt = j.clone();
    j.receipt(None).unwrap();
    j = ExecutionJournal::restore(&p, j.snapshot().clone()).unwrap();
    assert!(j.recycle_pending(&world));
    world.remove("101");
    assert!(j.recycle_pending(&world));
    assert!(j.observe_after(&world).is_err());
    let mut drift = world.clone();
    drift.get_mut("102").unwrap().name = "foreign.txt".into();
    assert!(!j.recycle_pending(&drift));
    assert!(j.observe_after(&drift).is_err());
    world.remove("102");
    assert!(!j.recycle_pending(&world));
    assert!(no_receipt.observe_after(&world).is_err());
    j.observe_after(&world).unwrap();
    assert!(j.recycling_directory());
    assert_eq!(j.in_flight().len(), 0);
}

#[test]
fn batch_boundaries_respect_destinations_parents_and_local_cap() {
    let mut commands: Vec<_> = (1..=21)
        .map(|id| ExecutionCommand::MoveFile {
            file_id: id.to_string(),
            directory_step: Some(0),
            target_dir_id: None,
        })
        .collect();
    assert_eq!(batch_len(&commands), 20);
    commands.push(ExecutionCommand::MoveFile {
        file_id: "22".into(),
        directory_step: Some(1),
        target_dir_id: None,
    });
    assert_eq!(batch_len(&commands[20..]), 1);
    let recycle = |id: &str, parent: &str| ExecutionCommand::Recycle {
        file_id: id.into(),
        parent_id: parent.into(),
    };
    assert_eq!(batch_len(&[recycle("10", "11"), recycle("11", "12")]), 1);
}
