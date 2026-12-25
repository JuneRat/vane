use super::*;

fn entries(rows: &[(&str, u64)]) -> Vec<InputEntry> {
    let mut result = Vec::<InputEntry>::new();
    for (path, size) in rows {
        let name = path.rsplit('/').next().unwrap();
        let parent = path.rsplit_once('/').map(|(p, _)| p);
        let parent_id = parent.map_or("99".into(), |p| {
            result
                .iter()
                .find(|e| e.relative_path == p)
                .unwrap()
                .file_id
                .clone()
        });
        result.push(InputEntry {
            file_id: (100 + result.len()).to_string(),
            parent_id,
            name: name.into(),
            relative_path: (*path).into(),
            is_dir: *size == 0,
            size_bytes: size.to_string(),
            sha1: None,
            mtime: None,
        });
    }
    result
}

fn plan(rows: &[(&str, u64)], config: OrganizerRuleConfig) -> OrganizerPlan {
    OrganizerEngine::new(config)
        .unwrap()
        .plan(entries(rows), vec![], None)
        .unwrap()
}

const BIG: u64 = 4 * 1024 * 1024 * 1024;

#[test]
fn live_preview_protects_unarchived_video_and_its_directory() {
    let engine = OrganizerEngine::new(OrganizerRuleConfig {
        cleanup_mode: CleanupMode::Delete,
        ..Default::default()
    })
    .unwrap();
    let (items, _) = engine
        .live_preview(
            entries(&[
                ("MUKD-586", 0),
                ("MUKD-586/MUKD-586.mp4", BIG),
                ("MUKD-586/sample.mp4", 1024),
                ("MUKD-586/readme.txt", 100),
            ]),
            vec![],
        )
        .unwrap();
    assert_eq!(items[0].status(), ItemStatus::Ready);
    assert!(items[0].cleanup().is_empty());
    assert!(!items[0].remove_source_dir());
}

#[test]
fn design_truth_table_single_video_subtitle_and_advertisements() {
    let p = plan(
        &[("ABP-123-ch.mp4", BIG), ("ABP-123-ch.srt", 100)],
        OrganizerRuleConfig::default(),
    );
    assert_eq!(p.items().len(), 1);
    assert_eq!(p.items()[0].status(), ItemStatus::Ready);
    assert_eq!(p.items()[0].folder_name(), Some("ABP-123"));
    assert_eq!(
        p.items()[0]
            .files()
            .iter()
            .map(|f| f.target_name())
            .collect::<Vec<_>>(),
        ["ABP-123-C.mp4", "ABP-123-C.srt"]
    );
    let p = plan(
        &[
            ("489155.com@MUKD-586-LTX", 0),
            ("489155.com@MUKD-586-LTX/489155.com@MUKD-586-LTX.mp4", BIG),
            ("489155.com@MUKD-586-LTX/ad.mp4", 8 * 1024 * 1024),
            ("489155.com@MUKD-586-LTX/readme.txt", 100),
        ],
        OrganizerRuleConfig {
            cleanup_mode: CleanupMode::Delete,
            ..Default::default()
        },
    );
    let item = &p.items()[0];
    assert_eq!(item.folder_name(), Some("MUKD-586"));
    assert_eq!(item.files()[0].target_name(), "MUKD-586-LTX.mp4");
    assert_eq!(item.cleanup().len(), 2);
    assert!(item.remove_source_dir());
    let p = plan(
        &[("Heyzo-1245 奥手....mp4", BIG)],
        OrganizerRuleConfig::default(),
    );
    assert_eq!(p.items()[0].files()[0].target_name(), "HEYZO-1245.mp4");
}

#[test]
fn multipart_truth_table_preserves_language_markers() {
    let p = plan(
        &[
            ("SSIS-001", 0),
            ("SSIS-001/SSIS-001-ch-cd1.mp4", BIG),
            ("SSIS-001/SSIS-001-ch-cd2.mp4", BIG),
            ("SSIS-001/SSIS-001-ch-cd1.chs.srt", 100),
        ],
        OrganizerRuleConfig {
            cleanup_mode: CleanupMode::MoveToTrashDir,
            ..Default::default()
        },
    );
    assert_eq!(p.items()[0].status(), ItemStatus::Ready);
    assert_eq!(
        p.items()[0]
            .files()
            .iter()
            .map(|f| f.target_name())
            .collect::<Vec<_>>(),
        [
            "SSIS-001-C-CD1.mp4",
            "SSIS-001-C-CD1.chs.srt",
            "SSIS-001-C-CD2.mp4"
        ]
    );
    assert!(p.items()[0].remove_source_dir());
}

#[test]
fn ambiguous_and_unmatched_items_have_no_actions() {
    for (rows, status) in [
        (
            vec![
                ("download", 0),
                ("download/ABP-123.mp4", BIG),
                ("download/MUKD-586.mp4", BIG),
            ],
            ItemStatus::SkipAmbiguousFolder,
        ),
        (
            vec![
                ("download", 0),
                ("download/ABP-123.mp4", BIG),
                ("download/ABP-123.mkv", BIG),
            ],
            ItemStatus::SkipFilenameConflict,
        ),
        (
            vec![
                ("download", 0),
                ("download/ABP-123-cd1.mp4", BIG),
                ("download/ABP-123-part1.mkv", BIG),
            ],
            ItemStatus::SkipFilenameConflict,
        ),
        (
            vec![("random_video_01.mp4", BIG)],
            ItemStatus::SkipUnmatched,
        ),
        (
            vec![("ABP-123-MUKD-586.mp4", BIG)],
            ItemStatus::SkipAmbiguousFolder,
        ),
    ] {
        let p = plan(
            &rows,
            OrganizerRuleConfig {
                cleanup_mode: CleanupMode::Delete,
                ..Default::default()
            },
        );
        assert_eq!(p.items()[0].status(), status);
        assert!(p.items()[0].files().is_empty());
        assert!(p.items()[0].cleanup().is_empty());
        assert!(!p.items()[0].remove_source_dir());
    }
}

#[test]
fn target_and_internal_plan_collisions_fail_closed_for_every_item() {
    let engine = OrganizerEngine::new(Default::default()).unwrap();
    for name in ["ABP-123", "abp-123"] {
        let p = engine
            .plan(entries(&[("ABP-123.mp4", BIG)]), vec![name.into()], None)
            .unwrap();
        assert_eq!(p.items()[0].status(), ItemStatus::SkipTargetExists);
        assert!(p.items()[0].files().is_empty());
    }
    let p = plan(
        &[("ABP-123.mp4", BIG), ("ABP-123-ch.mkv", BIG)],
        Default::default(),
    );
    assert!(
        p.items()
            .iter()
            .all(|i| i.status() == ItemStatus::SkipPlanConflict && i.files().is_empty())
    );
}

#[test]
fn editable_preset_preserves_source_suffix_order_and_threshold() {
    let p = plan(
        &[
            ("ABP-123-ch-LTX", 0),
            ("ABP-123-ch-LTX/video.mp4", 104_857_600),
        ],
        Default::default(),
    );
    assert_eq!(p.items()[0].files()[0].target_name(), "ABP-123-C-LTX.mp4");
    let p = plan(&[("ABP-123.mp4", 104_857_599)], Default::default());
    assert_eq!(p.items()[0].status(), ItemStatus::SkipUnmatched);
    let p = plan(
        &[("abp-123-chinese-CH-c-ltx-U-UC-4k.MP4", BIG)],
        Default::default(),
    );
    assert_eq!(
        p.items()[0].files()[0].target_name(),
        "ABP-123-C-LTX-U-UC-4K.MP4"
    );
}

#[test]
fn multipart_numbers_letters_and_preserved_suffixes_are_distinguished() {
    for names in [
        ["ABP-123-a.mp4", "ABP-123-b.mp4"],
        ["ABP-123-01.mp4", "ABP-123-02.mp4"],
        ["ABP-123-pt_1.mp4", "ABP-123-disk-2.mp4"],
    ] {
        let rows = [
            ("folder", 0),
            ("folder/ABP-123-a.mp4", BIG),
            ("folder/ABP-123-b.mp4", BIG),
        ];
        let mut input = entries(&rows);
        for (e, n) in input.iter_mut().skip(1).zip(names) {
            e.name = n.into();
            e.relative_path = format!("folder/{n}");
        }
        let p = OrganizerEngine::new(Default::default())
            .unwrap()
            .plan(input, vec![], None)
            .unwrap();
        assert_eq!(p.items()[0].status(), ItemStatus::Ready);
        assert!(
            p.items()[0]
                .files()
                .iter()
                .any(|f| f.target_name() == "ABP-123-CD1.mp4")
        );
        assert!(
            p.items()[0]
                .files()
                .iter()
                .any(|f| f.target_name() == "ABP-123-CD2.mp4")
        );
    }
    // The engine accepts any distinct final stems; it does not infer CD numbers.
    let p = plan(
        &[
            ("folder", 0),
            ("folder/ABP-123-C.mp4", BIG),
            ("folder/ABP-123-U.mp4", BIG),
        ],
        Default::default(),
    );
    assert_eq!(p.items()[0].status(), ItemStatus::Ready);
}

#[test]
fn subtitle_binding_is_exact_local_and_never_claims_an_ad_subtitle() {
    let localized = plan(
        &[
            ("ABP-123", 0),
            ("ABP-123/video.mp4", BIG),
            ("ABP-123/unique.en.srt", 100),
        ],
        Default::default(),
    );
    assert_eq!(
        localized.items()[0].files()[1].target_name(),
        "ABP-123.en.srt"
    );
    let p = plan(
        &[
            ("ABP-123", 0),
            ("ABP-123/video.mp4", BIG),
            ("ABP-123/unique.srt", 100),
        ],
        Default::default(),
    );
    assert_eq!(p.items()[0].files().len(), 2);
    let p = plan(
        &[
            ("ABP-123", 0),
            ("ABP-123/video.mp4", BIG),
            ("ABP-123/ad.mp4", 100),
            ("ABP-123/ad.srt", 100),
        ],
        OrganizerRuleConfig {
            cleanup_mode: CleanupMode::Delete,
            ..Default::default()
        },
    );
    assert_eq!(p.items()[0].files().len(), 1);
    assert_eq!(p.items()[0].cleanup().len(), 2);
    let p = plan(
        &[
            ("ABP-123.mp4", BIG),
            ("other.srt", 100),
            ("ABP-123.en.ass", 100),
        ],
        Default::default(),
    );
    assert_eq!(p.items()[0].files().len(), 2);
    assert_eq!(p.items()[0].files()[1].target_name(), "ABP-123.en.ass");
    let p = plan(
        &[
            ("ABP-123", 0),
            ("ABP-123/video.mp4", BIG),
            ("ABP-123/video.srt", 100),
            ("ABP-123/video.SRT", 100),
        ],
        Default::default(),
    );
    assert_eq!(p.items()[0].status(), ItemStatus::SkipAmbiguousSubtitles);
}

#[test]
fn keep_preserves_all_residue_and_nested_directory_topology() {
    let p = plan(
        &[
            ("ABP-123", 0),
            ("ABP-123/nested", 0),
            ("ABP-123/nested/video.mp4", BIG),
            ("ABP-123/readme.txt", 100),
        ],
        Default::default(),
    );
    assert_eq!(p.items()[0].status(), ItemStatus::Ready);
    assert!(p.items()[0].cleanup().is_empty());
    assert!(!p.items()[0].remove_source_dir());
}

#[test]
fn hashes_bind_metadata_config_target_and_topology_but_ignore_listing_order() {
    let engine = OrganizerEngine::new(Default::default()).unwrap();
    let input = entries(&[("ABP-123.mp4", BIG), ("ABP-123.srt", 100)]);
    let p = engine.plan(input.clone(), vec![], None).unwrap();
    let mut reverse = input.clone();
    reverse.reverse();
    assert_eq!(p.hash(), engine.plan(reverse, vec![], None).unwrap().hash());
    for (key, value) in [
        ("size_bytes", "9007199254740993"),
        ("sha1", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ("mtime", "2026-12-06T00:00:00Z"),
        ("parent_id", "98"),
    ] {
        let mut json = serde_json::to_value(&input).unwrap();
        json[0][key] = serde_json::json!(value);
        let modified: Vec<InputEntry> = serde_json::from_value(json).unwrap();
        assert_ne!(
            p.hash(),
            engine.plan(modified, vec![], None).unwrap().hash()
        );
    }
    assert_ne!(
        p.hash(),
        engine
            .plan(input.clone(), vec!["other".into()], None)
            .unwrap()
            .hash()
    );
    let mut snapshot = p.snapshot().clone();
    assert_eq!(
        p.hash(),
        OrganizerPlan::restore(snapshot.clone(), p.hash())
            .unwrap()
            .hash()
    );
    snapshot.entries[0].size_bytes = "1".into();
    assert_eq!(
        OrganizerPlan::restore(snapshot, p.hash()).unwrap_err(),
        OrganizerError::HashMismatch
    );
    let mut config = OrganizerRuleConfig::default();
    config.folder_pipeline.steps.last_mut().unwrap().enabled = false;
    let p2 = OrganizerEngine::new(config)
        .unwrap()
        .plan(input, vec![], None)
        .unwrap();
    assert_ne!(p.hash(), p2.hash());
}

fn replace(pattern: &str, replacement: &str) -> RenameStep {
    RenameStep {
        name: "replace".into(),
        enabled: true,
        operation: RenameOperation::Replace {
            pattern: pattern.into(),
            replacement: replacement.into(),
            replace_all: true,
            require_match: false,
        },
    }
}
fn extract(pattern: &str, replacement: &str) -> RenameStep {
    RenameStep {
        name: "extract".into(),
        enabled: true,
        operation: RenameOperation::Extract {
            pattern: pattern.into(),
            replacement: replacement.into(),
        },
    }
}
fn generic_config(steps: Vec<RenameStep>) -> OrganizerRuleConfig {
    OrganizerRuleConfig {
        folder_pipeline: RenamePipeline {
            input: NamingInput::DirectoryName,
            steps: vec![],
        },
        filename_pipeline: RenamePipeline {
            input: NamingInput::VideoStem,
            steps,
        },
        folder_fallback_to_directory: false,
        ..Default::default()
    }
}

#[test]
fn regex_pipeline_is_ordered_editable_and_business_neutral() {
    let input = [
        ("自定义归档目录", 0),
        ("自定义归档目录/ad-系列_42_ch_part01.mp4", BIG),
        ("自定义归档目录/ad-系列_42_ch_part01.zh.srt", 100),
    ];
    let config = generic_config(vec![
        replace("^ad-", ""),
        replace("_ch_", "_字幕_"),
        replace(r"part0*([0-9]+)$", "片段${1}"),
        replace("_", "-"),
    ]);
    let p = plan(&input, config.clone());
    assert_eq!(p.items()[0].folder_name(), Some("自定义归档目录"));
    assert_eq!(
        p.items()[0].files()[0].target_name(),
        "系列-42-字幕-片段1.mp4"
    );
    assert_eq!(
        p.items()[0].files()[1].target_name(),
        "系列-42-字幕-片段1.zh.srt"
    );
    let mut reordered = config.clone();
    reordered.filename_pipeline.steps.swap(1, 3);
    let reversed = plan(&input, reordered);
    assert_eq!(
        reversed.items()[0].files()[0].target_name(),
        "系列-42-ch-片段1.mp4"
    );
    assert_ne!(p.hash(), reversed.hash());
    let mut disabled = config;
    disabled.filename_pipeline.steps[0].enabled = false;
    assert_eq!(
        plan(&input, disabled).items()[0].files()[0].target_name(),
        "ad-系列-42-字幕-片段1.mp4"
    );
}

#[test]
fn capture_templates_support_multiple_named_optional_groups_and_literal_dollars() {
    let config = generic_config(vec![extract(
        r"^(?P<title>.+)_(?P<year>[0-9]{4})(?:_(x))?$",
        "${year}-${title}-${3}-$$",
    )]);
    let p = plan(&[("电影", 0), ("电影/中文标题_2026.mp4", BIG)], config);
    assert_eq!(
        p.items()[0].files()[0].target_name(),
        "2026-中文标题--$.mp4"
    );
    let p = plan(
        &[("dir", 0), ("dir/aa-aa.mp4", BIG)],
        generic_config(vec![extract("(aa)", "$0")]),
    );
    assert_eq!(p.items()[0].files()[0].target_name(), "aa.mp4");
}

#[test]
fn replace_first_all_required_and_empty_matches_have_explicit_semantics() {
    let mut step = replace("a", "x");
    if let RenameOperation::Replace { replace_all, .. } = &mut step.operation {
        *replace_all = false;
    }
    let input = [("dir", 0), ("dir/aaa.mp4", BIG)];
    assert_eq!(
        plan(&input, generic_config(vec![step])).items()[0].files()[0].target_name(),
        "xaa.mp4"
    );
    assert_eq!(
        plan(&input, generic_config(vec![replace("a", "x")])).items()[0].files()[0].target_name(),
        "xxx.mp4"
    );
    assert_eq!(
        plan(&input, generic_config(vec![replace("b", "x")])).items()[0].status(),
        ItemStatus::Ready
    );
    let mut required = replace("b", "x");
    if let RenameOperation::Replace { require_match, .. } = &mut required.operation {
        *require_match = true;
    }
    let p = plan(&input, generic_config(vec![required]));
    assert_eq!(p.items()[0].status(), ItemStatus::SkipUnmatched);
    assert!(p.items()[0].files().is_empty());
    assert_eq!(
        plan(&input, generic_config(vec![replace("^|$", "-")])).items()[0].files()[0].target_name(),
        "-aaa-.mp4"
    );
}

#[test]
fn empty_pipelines_case_steps_and_all_input_sources_are_supported() {
    let input = [("名字", 0), ("名字/MiXeD.mp4", BIG)];
    assert_eq!(
        plan(&input, generic_config(vec![])).items()[0].files()[0].target_name(),
        "MiXeD.mp4"
    );
    let lower = RenameStep {
        name: "lower".into(),
        enabled: true,
        operation: RenameOperation::Lowercase {},
    };
    assert_eq!(
        plan(&input, generic_config(vec![lower])).items()[0].files()[0].target_name(),
        "mixed.mp4"
    );
    for source in [
        NamingInput::FolderName,
        NamingInput::MatchedSource,
        NamingInput::DirectoryName,
    ] {
        let mut config = generic_config(vec![]);
        config.filename_pipeline.input = source;
        assert_eq!(
            plan(&input, config).items()[0].files()[0].target_name(),
            "名字.mp4"
        );
    }
    let mut config = generic_config(vec![]);
    config.folder_pipeline.input = NamingInput::VideoStem;
    assert_eq!(
        plan(&[("任意标题.mp4", BIG)], config).items()[0].folder_name(),
        Some("任意标题")
    );
}

#[test]
fn traces_describe_failures_and_do_not_change_saved_plan_hashes() {
    let config = generic_config(vec![
        replace("ad-", ""),
        replace("missing", ""),
        extract("(title)", "${1}"),
    ]);
    let engine = OrganizerEngine::new(config).unwrap();
    let input = entries(&[("folder", 0), ("folder/ad-title.mp4", BIG)]);
    let preview = engine.preview(input.clone(), vec![]).unwrap();
    assert_eq!(
        preview.plan.hash(),
        engine.plan(input, vec![], None).unwrap().hash()
    );
    assert_eq!(preview.traces.len(), 2);
    let trace = &preview.traces[1];
    assert_eq!(trace.steps[0].input, "ad-title");
    assert_eq!(trace.steps[0].output.as_deref(), Some("title"));
    assert_eq!(trace.steps[1].status, StepStatus::NoMatch);
    assert_eq!(trace.steps[2].status, StepStatus::Applied);
    assert_eq!(
        OrganizerPlan::restore(preview.plan.snapshot().clone(), preview.plan.hash())
            .unwrap()
            .hash(),
        preview.plan.hash()
    );
    let engine = OrganizerEngine::new(generic_config(vec![extract("(x)", "${1}")])).unwrap();
    let preview = engine
        .preview(entries(&[("dir", 0), ("dir/aaa.mp4", BIG)]), vec![])
        .unwrap();
    assert_eq!(
        preview.traces[1].steps[0].status,
        StepStatus::RequiredMatchMissing
    );
    assert!(preview.traces[1].output.is_none());
    assert!(preview.plan.items()[0].files().is_empty());
    let engine = OrganizerEngine::new(generic_config(vec![extract("([0-9]+)", "$1")])).unwrap();
    let preview = engine
        .preview(entries(&[("dir", 0), ("dir/a1b2.mp4", BIG)]), vec![])
        .unwrap();
    assert_eq!(
        preview.plan.items()[0].status(),
        ItemStatus::SkipFilenameConflict
    );
    assert_eq!(preview.traces[1].steps[0].status, StepStatus::Ambiguous);
}

#[test]
fn generic_outputs_still_reject_paths_overflow_and_ambiguous_multi_video_names() {
    for value in [
        "../escape",
        "a/b",
        "",
        ".",
        "..",
        "trailing.",
        " spaced ",
        &"界".repeat(86),
    ] {
        let p = plan(
            &[("dir", 0), ("dir/video.mp4", BIG)],
            generic_config(vec![replace("^.*$", value)]),
        );
        assert_eq!(p.items()[0].status(), ItemStatus::SkipInvalidName);
        assert!(p.items()[0].files().is_empty());
    }
    let p = plan(
        &[("dir", 0), ("dir/video.mp4", BIG)],
        generic_config(vec![replace(".", &"a".repeat(256))]),
    );
    assert_eq!(p.items()[0].status(), ItemStatus::SkipInvalidName);
    // Intermediate separators may be removed by later stages.
    let p = plan(
        &[("dir", 0), ("dir/video.mp4", BIG)],
        generic_config(vec![replace("^", "../"), replace(r"^\.\./", "")]),
    );
    assert_eq!(p.items()[0].status(), ItemStatus::Ready);
    let p = plan(
        &[("dir", 0), ("dir/One.mp4", BIG), ("dir/one.mkv", BIG)],
        generic_config(vec![]),
    );
    assert_eq!(p.items()[0].status(), ItemStatus::SkipFilenameConflict);
    let p = plan(
        &[("dir", 0), ("dir/第一部.mp4", BIG), ("dir/第二部.mkv", BIG)],
        generic_config(vec![]),
    );
    assert_eq!(p.items()[0].status(), ItemStatus::Ready);
    let p = plan(
        &[("ABP-123", 0), ("ABP-123/MUKD-586.mp4", BIG)],
        Default::default(),
    );
    assert_eq!(p.items()[0].status(), ItemStatus::SkipAmbiguousFolder);
}

#[test]
fn hostile_regex_and_unbounded_configuration_are_rejected() {
    for pattern in ["(", r"(?<=x)(foo)", r"(a{999999999})", &"a".repeat(257)] {
        assert!(OrganizerEngine::new(generic_config(vec![replace(pattern, "")])).is_err());
    }
    for template in [
        "$2",
        "$missing",
        "${1",
        "$",
        "$1suffix",
        "${}",
        &"x".repeat(1025),
        "a\nb",
    ] {
        assert!(OrganizerEngine::new(generic_config(vec![extract("(x)", template)])).is_err());
    }
    assert!(OrganizerEngine::new(generic_config(vec![replace("a", ""); 33])).is_err());
    let mut config = generic_config(vec![]);
    config.version = 1;
    assert!(OrganizerEngine::new(config).is_err());
    let mut config = generic_config(vec![]);
    config.min_video_bytes = u64::MAX;
    assert!(OrganizerEngine::new(config).is_err());
    let mut config = generic_config(vec![]);
    config.folder_pipeline.input = NamingInput::FolderName;
    assert!(OrganizerEngine::new(config).is_err());
    assert!(OrganizerEngine::new(generic_config(vec![replace(r"(a+)+$", "")])).is_ok());
    for json in [
        serde_json::json!({"unexpected":"secret"}),
        serde_json::json!({"code_patterns":["(x)"]}),
        serde_json::json!({"strip_patterns":[]}),
    ] {
        assert!(serde_json::from_value::<OrganizerRuleConfig>(json).is_err());
    }
    assert!(
        serde_json::from_value::<RenameOperation>(
            serde_json::json!({"kind":"UPPERCASE","pattern":"x"})
        )
        .is_err()
    );
}

#[test]
fn sample_trace_memory_and_entry_budgets_are_bounded() {
    let engine = OrganizerEngine::new(generic_config(vec![replace("a", "a"); 32])).unwrap();
    let rows: Vec<_> = (0..256)
        .map(|i| InputEntry {
            file_id: (100 + i).to_string(),
            parent_id: "99".into(),
            name: format!("{}-{i}.mp4", "a".repeat(230)),
            relative_path: format!("{}-{i}.mp4", "a".repeat(230)),
            is_dir: false,
            size_bytes: BIG.to_string(),
            sha1: None,
            mtime: None,
        })
        .collect();
    let mut config = engine.config().clone();
    config.folder_pipeline.input = NamingInput::VideoStem;
    let engine = OrganizerEngine::new(config).unwrap();
    assert_eq!(
        engine.preview(rows.clone(), vec![]).unwrap_err(),
        OrganizerError::WorkLimit
    );
    assert!(engine.plan(rows.clone(), vec![], None).is_ok());
    let mut overflow = rows;
    overflow.push(overflow[0].clone());
    assert_eq!(
        engine.preview(overflow, vec![]).unwrap_err(),
        OrganizerError::WorkLimit
    );
}

#[test]
fn invalid_snapshots_do_not_become_partial_plans() {
    let engine = OrganizerEngine::new(Default::default()).unwrap();
    for name in ["../bad.mp4", "a\\b.mp4", "a\n.mp4", &"界".repeat(86)] {
        let mut input = entries(&[("ABP-123.mp4", BIG)]);
        input[0].name = name.into();
        input[0].relative_path = name.into();
        assert!(engine.plan(input, vec![], None).is_err());
    }
    let mut input = entries(&[("ABP-123.mp4", BIG)]);
    input.push(input[0].clone());
    assert!(engine.plan(input, vec![], None).is_err());
    let mut input = entries(&[("folder", 0), ("folder/ABP-123.mp4", BIG)]);
    input.remove(0);
    assert!(engine.plan(input, vec![], None).is_err());
    let mut input = entries(&[("ABP-123.mp4", BIG)]);
    input[0].size_bytes = "18446744073709551615".into();
    let p = engine.plan(input, vec![], None).unwrap();
    assert_eq!(
        p.items()[0].files()[0].source().size_bytes,
        "18446744073709551615"
    );
}

#[test]
fn rule_restoration_validates_ids_and_cleanup_contract() {
    let params = OrganizerRuleParams {
        id: uuid::Uuid::now_v7().to_string(),
        name: "Inbox".into(),
        account_id: uuid::Uuid::now_v7().to_string(),
        source_dir_id: "9007199254740993".into(),
        source_dir_path: "/Inbox".into(),
        target_dir_id: "9007199254740994".into(),
        target_dir_path: "/Archive".into(),
        trash_dir_id: None,
        trash_dir_path: None,
        config: Default::default(),
        auto_trigger_sync: true,
    };
    let rule = OrganizerRule::new(params.clone()).unwrap();
    assert_eq!(rule.params().source_dir_id, "9007199254740993");
    let retired_at = time::OffsetDateTime::UNIX_EPOCH;
    for retirement in [None, Some(retired_at)] {
        let inactive = OrganizerRule::restore_lifecycle(params.clone(), false, retirement).unwrap();
        assert!(!inactive.runnable());
        assert_eq!(inactive.binding().unwrap(), rule.binding().unwrap());
        assert_eq!(inactive.retired_at(), retirement);
    }
    assert!(OrganizerRule::restore_lifecycle(params.clone(), true, Some(retired_at)).is_err());
    let mut p = params.clone();
    p.source_dir_id = "00".into();
    assert!(OrganizerRule::new(p).is_err());
    let mut p = params.clone();
    p.target_dir_id = p.source_dir_id.clone();
    assert!(OrganizerRule::new(p).is_err());
    let mut p = params;
    p.config.cleanup_mode = CleanupMode::MoveToTrashDir;
    assert!(OrganizerRule::new(p).is_err());
}

#[test]
fn full_work_budget_and_shared_root_subtitles_are_bounded_and_fail_closed() {
    let engine = OrganizerEngine::new(Default::default()).unwrap();
    let rows: Vec<_> = (0..MAX_ENTRIES)
        .map(|i| InputEntry {
            file_id: (100 + i).to_string(),
            parent_id: "99".into(),
            name: format!("folder{i}"),
            relative_path: format!("folder{i}"),
            is_dir: true,
            size_bytes: "0".into(),
            sha1: None,
            mtime: None,
        })
        .collect();
    let p = engine.plan(rows, vec![], None).unwrap();
    assert_eq!(p.items().len(), MAX_ENTRIES);
    assert!(
        p.items()
            .iter()
            .all(|i| i.status() == ItemStatus::SkipUnmatched)
    );
    let mut overflow = p.snapshot().entries.clone();
    overflow.push(InputEntry {
        file_id: "999999".into(),
        name: "overflow".into(),
        relative_path: "overflow".into(),
        ..overflow[0].clone()
    });
    assert_eq!(
        engine.plan(overflow, vec![], None).unwrap_err(),
        OrganizerError::WorkLimit
    );
    let p = plan(
        &[
            ("ABP-123.mp4", BIG),
            ("ABP-123.en.mp4", BIG),
            ("ABP-123.en.srt", 100),
        ],
        Default::default(),
    );
    assert!(
        p.items()
            .iter()
            .all(|i| i.status() == ItemStatus::SkipPlanConflict && i.files().is_empty())
    );
}

#[test]
fn web_code_versions_preserves_plain_original_and_groups_tags() {
    let config: OrganizerRuleConfig = serde_json::from_str(include_str!(
        "../../../web/src/pages/storage/codeVersions.json"
    ))
    .unwrap();
    let p = plan(
        &[
            ("SSIS-001", 0),
            ("SSIS-001/ssis-001 - Original.mp4", BIG),
            ("SSIS-001/SSIS-001-c-u-vr.mp4", BIG),
            ("SSIS-001/SSIS-001-UC-LTX-2160p-C-part01.mkv", BIG),
            ("SSIS-001/SSIS-001-UC-LTX-2160p-C-part01.zh.srt", 100),
            ("SSIS-001/SSIS-001-cd2.mp4", BIG),
        ],
        config.clone(),
    );
    let item = &p.items()[0];
    assert_eq!(item.status(), ItemStatus::Ready);
    let mut names = item
        .files()
        .iter()
        .map(|f| f.target_name())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(
        names,
        [
            "SSIS-001 - 4K-LTX-C-cd1.mkv",
            "SSIS-001 - 4K-LTX-C-cd1.zh.srt",
            "SSIS-001 - UC-VR.mp4",
            "SSIS-001-cd2.mp4",
            "SSIS-001.mp4"
        ]
    );
    for name in ["SSIS-001-unknown.mp4", "SSIS-001-cd1-cd2.mp4"] {
        assert_ne!(
            plan(&[(name, BIG)], config.clone()).items()[0].status(),
            ItemStatus::Ready
        );
    }
    let duplicate = plan(
        &[
            ("SSIS-001", 0),
            ("SSIS-001/SSIS-001.mp4", BIG),
            ("SSIS-001/SSIS-001-Original.mkv", BIG),
        ],
        config,
    );
    assert_ne!(duplicate.items()[0].status(), ItemStatus::Ready);
}

#[test]
fn movie_and_studio_presets_reserve_distinct_names() {
    let movie: OrganizerRuleConfig =
        serde_json::from_str(include_str!("../../../web/src/pages/storage/movie.json")).unwrap();
    let studio: OrganizerRuleConfig =
        serde_json::from_str(include_str!("../../../web/src/pages/storage/studio.json")).unwrap();
    for (config, name, folder, target) in [
        (
            &movie,
            "The.Original.2014.Original.mp4",
            "The Original (2014)",
            "The Original (2014).mp4",
        ),
        (
            &movie,
            "1917 (2019) - 2160p DV-pt1.mkv",
            "1917 (2019)",
            "1917 (2019) - 2160p DV-pt1.mkv",
        ),
        (
            &movie,
            "Film.2024.CD02.mkv",
            "Film (2024)",
            "Film (2024)-pt2.mkv",
        ),
        (
            &studio,
            "Studio.2025.01.01.The.Title.mp4",
            "Studio",
            "Studio - 2025-01-01 - The Title.mp4",
        ),
    ] {
        let p = plan(&[(name, BIG)], config.clone());
        let item = &p.items()[0];
        assert_eq!(item.status(), ItemStatus::Ready, "{name}");
        assert_eq!(item.folder_name(), Some(folder));
        assert_eq!(item.files()[0].target_name(), target);
    }
    for (config, name) in [
        (movie, "Film.2024.Unknown.mp4"),
        (studio, "Studio.2025.13.01.Title.mp4"),
    ] {
        assert_ne!(
            plan(&[(name, BIG)], config).items()[0].status(),
            ItemStatus::Ready
        );
    }
}

#[test]
fn preserve_layout_keeps_same_named_videos_in_distinct_subdirectories() {
    let config:OrganizerRuleConfig=serde_json::from_str(r#"{"layout":"PRESERVE","folder_pipeline":{"input":"DIRECTORY_NAME","steps":[]},"filename_pipeline":{"input":"VIDEO_STEM","steps":[]}}"#).unwrap();
    let p = plan(
        &[
            ("Home", 0),
            ("Home/A", 0),
            ("Home/A/clip.mp4", BIG),
            ("Home/B", 0),
            ("Home/B/clip.mp4", BIG),
        ],
        config,
    );
    assert_eq!(p.items()[0].status(), ItemStatus::Ready);
    assert_eq!(p.items()[0].files()[0].directories(), ["A"]);
    assert_eq!(p.items()[0].files()[1].directories(), ["B"]);
}

#[test]
fn isolation_excludes_whole_groups_from_naming_and_actions() {
    let rows = [
        ("ABP-123", 0),
        ("ABP-123/ABP-123.mp4", BIG),
        ("ABP-123/ABP-123.srt", 123),
        ("XYZ-456.mp4", BIG),
    ];
    let cfg = OrganizerRuleConfig {
        isolated_sources: ["100".into()].into(),
        ..Default::default()
    };
    let p = plan(&rows, cfg.clone());
    let group = &p.items()[0];
    assert_eq!(group.status(), ItemStatus::SkipIsolated);
    assert!(group.files().is_empty() && group.cleanup().is_empty());
    assert_eq!(p.items()[1].status(), ItemStatus::Ready);
    assert_eq!(p.naming_groups().len(), 1);
    assert_eq!(p.naming_groups()[0].source_id, "103");
    assert_eq!(
        OrganizerPlan::restore(p.snapshot().clone(), p.hash())
            .unwrap()
            .hash(),
        p.hash()
    );
    assert_ne!(plan(&rows, Default::default()).hash(), p.hash());
    assert!(
        OrganizerEngine::new(OrganizerRuleConfig {
            isolated_sources: ["01".into()].into(),
            ..cfg
        })
        .is_err()
    );
}

#[test]
fn inbox_presets_handle_release_tags_without_guessing_versions_or_episodes() {
    let movie: OrganizerRuleConfig =
        serde_json::from_str(include_str!("../../../web/src/pages/storage/movie.json")).unwrap();
    let series: OrganizerRuleConfig =
        serde_json::from_str(include_str!("../../../web/src/pages/storage/series.json")).unwrap();
    let movies = plan(
        &[
            ("pack", 0),
            ("pack/Film.2024.Original.x264-Team.mkv", BIG),
            ("pack/Film.2024.2160p.WEB-DL.DDP5.1.H.265-Team.mkv", BIG),
        ],
        movie.clone(),
    );
    let item = &movies.items()[0];
    assert_eq!(item.status(), ItemStatus::Ready);
    let mut names: Vec<_> = item.files().iter().map(|f| f.target_name()).collect();
    names.sort();
    assert_eq!(names, ["Film (2024) - 2160p WEB-DL.mkv", "Film (2024).mkv"]);
    let episodes = plan(
        &[("Show.2024.S1E2.1080p.WEB-DL.DDP5.1.x265-Group.mkv", BIG)],
        series.clone(),
    );
    let file = &episodes.items()[0].files()[0];
    assert_eq!(episodes.items()[0].folder_name(), Some("Show (2024)"));
    assert_eq!(file.directories(), ["Season 01"]);
    assert_eq!(file.target_name(), "Show - S01E02.mkv");
    for name in [
        "Show.S01E02E03.1080p.mkv",
        "Show.S01E02.Unknown.x265-Group.mkv",
    ] {
        assert_ne!(
            plan(&[(name, BIG)], series.clone()).items()[0].status(),
            ItemStatus::Ready
        );
    }
    let duplicate = plan(
        &[
            ("pack", 0),
            ("pack/Film.2024.x264-Aaa.mkv", BIG),
            ("pack/Film.2024.x265-Bbb.mkv", BIG),
        ],
        movie,
    );
    assert_ne!(duplicate.items()[0].status(), ItemStatus::Ready);
}

#[test]
fn seasonal_append_and_late_subtitles_match_existing_videos_and_reject_orphans() {
    let mut series: OrganizerRuleConfig =
        serde_json::from_str(include_str!("../../../web/src/pages/storage/series.json")).unwrap();
    series.append_folder = Some("Show (2024)".into());
    series.cleanup_mode = CleanupMode::MoveToTrashDir;
    let engine = OrganizerEngine::new(series).unwrap();
    let existing = vec![
        "tvshow.nfo".into(),
        "Season 01".into(),
        "Season 01/Show - S01E01.mkv".into(),
    ];
    let p = engine
        .plan(
            entries(&[
                ("Show.2024.S01E02.1080p.WEB-DL.mkv", BIG),
                ("Show.2024.S01E02.1080p.WEB-DL.zh.srt", 100),
                ("Show.2024.S02E01.1080p.WEB-DL.mkv", BIG),
                ("Show - S01E01.zh.ass", 100),
                ("Show.2024.S01E01.1080p.en.srt", 100),
                ("Show.2024.S01E09.zh.srt", 100),
                ("Show.2024.S01E01.mp4", BIG),
                ("Other.2024.S01E02.mkv", BIG),
                ("SubsPack", 0),
                ("SubsPack/Show.2024.S01E01.sc.ass", 100),
                ("SubsPack/readme.txt", 20),
            ]),
            existing.clone(),
            None,
        )
        .unwrap();
    let by_name: std::collections::BTreeMap<_, _> = p
        .items()
        .iter()
        .map(|i| (i.source().source_name.as_str(), i))
        .collect();
    // Paired video + subtitle stays a single item (never double-claimed).
    assert!(!by_name.contains_key("Show.2024.S01E02.1080p.WEB-DL.zh.srt"));
    assert_eq!(
        by_name["Show.2024.S01E02.1080p.WEB-DL.mkv"].status(),
        ItemStatus::Ready
    );
    assert_eq!(
        by_name["Show.2024.S01E02.1080p.WEB-DL.mkv"].files().len(),
        2
    );
    assert_eq!(
        by_name["Show.2024.S01E02.1080p.WEB-DL.mkv"].files()[0].directories(),
        ["Season 01"]
    );
    assert_eq!(
        by_name["Show.2024.S02E01.1080p.WEB-DL.mkv"].status(),
        ItemStatus::Ready
    );
    assert_eq!(
        by_name["Show.2024.S02E01.1080p.WEB-DL.mkv"].files()[0].directories(),
        ["Season 02"]
    );
    // Late standalone subtitles matching existing S01E01 are accepted (both Emby and release names).
    assert_eq!(by_name["Show - S01E01.zh.ass"].status(), ItemStatus::Ready);
    assert_eq!(
        by_name["Show - S01E01.zh.ass"].files()[0].target_name(),
        "Show - S01E01.zh.ass"
    );
    assert_eq!(
        by_name["Show.2024.S01E01.1080p.en.srt"].status(),
        ItemStatus::Ready
    );
    assert_eq!(
        by_name["Show.2024.S01E01.1080p.en.srt"].files()[0].target_name(),
        "Show - S01E01.en.srt"
    );
    assert_eq!(by_name["SubsPack"].status(), ItemStatus::Ready);
    assert_eq!(
        by_name["SubsPack"].files()[0].target_name(),
        "Show - S01E01.sc.ass"
    );
    assert!(by_name["SubsPack"].remove_source_dir());
    assert_eq!(by_name["SubsPack"].cleanup().len(), 1);
    // Orphan subtitle (S01E09 has no existing video), duplicate episode stem, and other show skip.
    assert_eq!(
        by_name["Show.2024.S01E09.zh.srt"].status(),
        ItemStatus::SkipTargetExists
    );
    assert_eq!(
        by_name["Show.2024.S01E01.mp4"].status(),
        ItemStatus::SkipTargetExists
    );
    assert_eq!(
        by_name["Other.2024.S01E02.mkv"].status(),
        ItemStatus::SkipTargetExists
    );
    // Existing colliding subtitle is never overwritten.
    let mut with_sub = existing;
    with_sub.push("Season 01/Show - S01E01.zh.ass".into());
    let collided = engine
        .plan(entries(&[("Show - S01E01.zh.ass", 100)]), with_sub, None)
        .unwrap();
    assert_eq!(collided.items()[0].status(), ItemStatus::SkipTargetExists);

    // Flat movie append also accepts late standalone subtitles matching an existing video stem.
    let mut movie: OrganizerRuleConfig =
        serde_json::from_str(include_str!("../../../web/src/pages/storage/movie.json")).unwrap();
    movie.append_folder = Some("Film (2024)".into());
    let movie_engine = OrganizerEngine::new(movie).unwrap();
    let movie_plan = movie_engine
        .plan(
            entries(&[("Film.2024.zh.srt", 100), ("Film.2024.1080p.zh.srt", 100)]),
            vec!["Film (2024).mkv".into()],
            None,
        )
        .unwrap();
    let movie_by_name: std::collections::BTreeMap<_, _> = movie_plan
        .items()
        .iter()
        .map(|i| (i.source().source_name.as_str(), i))
        .collect();
    assert_eq!(
        movie_by_name["Film.2024.zh.srt"].status(),
        ItemStatus::Ready
    );
    assert_eq!(
        movie_by_name["Film.2024.zh.srt"].files()[0].target_name(),
        "Film (2024).zh.srt"
    );
    assert_eq!(
        movie_by_name["Film.2024.1080p.zh.srt"].status(),
        ItemStatus::SkipTargetExists
    );
}

#[test]
fn merge_existing_folders_handles_existing_shows_new_shows_and_late_subtitles_in_one_library() {
    let mut series: OrganizerRuleConfig =
        serde_json::from_str(include_str!("../../../web/src/pages/storage/series.json")).unwrap();
    series.merge_existing_folders = true;
    let engine = OrganizerEngine::new(series).unwrap();
    let existing = vec![
        "OtherShow (2020)".into(),
        "Remake (2000)".into(),
        "Remake (2000)/Season 01".into(),
        "Remake (2000)/Season 01/Remake - S01E01.mkv".into(),
        "Remake (2024)".into(),
        "Remake (2024)/Season 01".into(),
        "Remake (2024)/Season 01/Remake - S01E01.mkv".into(),
        "ShowA (2024)".into(),
        "ShowA (2024)/tvshow.nfo".into(),
        "ShowA (2024)/Season 01".into(),
        "ShowA (2024)/Season 01/ShowA - S01E01.mkv".into(),
    ];
    let p = engine
        .plan(
            entries(&[
                ("ShowA.2024.S01E02.1080p.mkv", BIG),
                ("ShowA.2024.S02E01.1080p.mkv", BIG),
                ("ShowA - S01E01.zh.ass", 100),
                ("ShowA.2024.S01E09.zh.srt", 100),
                ("ShowB.2025.S01E01.1080p.mkv", BIG),
                ("ShowB.2025.S01E02.1080p.mkv", BIG),
                ("Ghost.2025.S01E01.zh.srt", 100),
                ("Remake - S01E01.zh.ass", 100),
            ]),
            existing,
            None,
        )
        .unwrap();
    let by_name: std::collections::BTreeMap<_, _> = p
        .items()
        .iter()
        .map(|i| (i.source().source_name.as_str(), i))
        .collect();
    assert_eq!(
        by_name["ShowA.2024.S01E02.1080p.mkv"].status(),
        ItemStatus::Ready
    );
    assert_eq!(
        by_name["ShowA.2024.S01E02.1080p.mkv"].files()[0].directories(),
        ["Season 01"]
    );
    assert_eq!(
        by_name["ShowA.2024.S02E01.1080p.mkv"].status(),
        ItemStatus::Ready
    );
    assert_eq!(
        by_name["ShowA.2024.S02E01.1080p.mkv"].files()[0].directories(),
        ["Season 02"]
    );
    assert_eq!(by_name["ShowA - S01E01.zh.ass"].status(), ItemStatus::Ready);
    assert_eq!(
        by_name["ShowA - S01E01.zh.ass"].folder_name(),
        Some("ShowA (2024)")
    );
    assert_eq!(
        by_name["ShowB.2025.S01E01.1080p.mkv"].status(),
        ItemStatus::Ready
    );
    assert_eq!(
        by_name["ShowB.2025.S01E02.1080p.mkv"].status(),
        ItemStatus::Ready
    );
    assert_eq!(
        by_name["ShowA.2024.S01E09.zh.srt"].status(),
        ItemStatus::SkipTargetExists
    );
    assert_eq!(
        by_name["Ghost.2025.S01E01.zh.srt"].status(),
        ItemStatus::SkipTargetExists
    );
    assert_eq!(
        by_name["Remake - S01E01.zh.ass"].status(),
        ItemStatus::SkipTargetExists
    );
}

#[test]
fn sidecars_follow_only_the_selected_owner_and_protect_leftovers() {
    let rows = [
        ("ABP-123", 0),
        ("ABP-123/ABP-123-ch.mp4", BIG),
        ("ABP-123/ABP-123-ch.nfo", 123),
        ("ABP-123/ABP-123-ch.JPG", 543),
        ("ABP-123/poster.jpg", 321),
        ("ABP-123/ABP-123-ch.chs.srt", 80),
    ];
    let p = plan(
        &rows,
        OrganizerRuleConfig {
            keep_subtitles: true,
            follow_images: true,
            follow_nfo: true,
            cleanup_mode: CleanupMode::MoveToTrashDir,
            ..Default::default()
        },
    );
    let item = &p.items()[0];
    assert_eq!(item.status(), ItemStatus::Ready);
    assert!(!item.remove_source_dir());
    assert_eq!(item.files().len(), 3);
    assert!(
        item.files()
            .iter()
            .any(|f| f.target_name() == "ABP-123-C.nfo")
    );
    assert!(
        item.files()
            .iter()
            .any(|f| f.target_name() == "ABP-123-C.JPG")
    );
    let p = plan(&rows, Default::default());
    assert_eq!(p.items()[0].files().len(), 2);
    assert!(
        p.items()[0]
            .files()
            .iter()
            .any(|f| f.target_name() == "ABP-123-C.chs.srt")
    );
    let p = plan(
        &[("ABP-123.mp4", BIG), ("ABP-123.nfo", 12)],
        OrganizerRuleConfig {
            follow_nfo: true,
            ..Default::default()
        },
    );
    assert_eq!(p.items()[0].files().len(), 2);
}
