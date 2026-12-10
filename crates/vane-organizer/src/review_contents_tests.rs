use super::*;
use crate::{NamingInput, RenamePipeline};

fn grouped(receipt: bool) -> (OrganizerPlan, ExecutionJournal, ExecutionWorld) {
    let mut entries = vec![InputEntry {
        file_id: "50".into(),
        parent_id: "10".into(),
        name: "Collection".into(),
        relative_path: "Collection".into(),
        is_dir: true,
        size_bytes: "0".into(),
        sha1: None,
        mtime: None,
    }];
    for (id, name, parent, relative) in [
        ("100", "Movie.mp4", "50", "Collection/Movie.mp4"),
        ("101", "Movie.srt", "50", "Collection/Movie.srt"),
        ("102", "Other.mp4", "10", "Other.mp4"),
    ] {
        entries.push(InputEntry {
            file_id: id.into(),
            parent_id: parent.into(),
            name: name.into(),
            relative_path: relative.into(),
            is_dir: false,
            size_bytes: "9007199254740993".into(),
            sha1: Some("a".repeat(40)),
            mtime: Some("2026-12-01T00:00:00Z".into()),
        });
    }
    let config = OrganizerRuleConfig {
        folder_pipeline: RenamePipeline {
            input: NamingInput::DirectoryName,
            steps: vec![],
        },
        filename_pipeline: RenamePipeline {
            input: NamingInput::VideoStem,
            steps: vec![],
        },
        ..Default::default()
    };
    let plan = OrganizerEngine::new(config)
        .unwrap()
        .plan(
            entries.clone(),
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
        .unwrap();
    let selected = plan
        .items()
        .iter()
        .filter(|i| i.files().iter().any(|f| f.source().file_id == "100"))
        .map(|i| i.item_id().into())
        .collect();
    let baseline = entries
        .iter()
        .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
        .collect();
    let mut j = ExecutionJournal::new(
        uuid::Uuid::now_v7().to_string(),
        uuid::Uuid::now_v7().to_string(),
        &plan,
        selected,
        baseline,
    )
    .unwrap();
    j.start(&j.expected(false).unwrap()).unwrap();
    j.dispatch().unwrap();
    if receipt {
        j.receipt(Some("900".into())).unwrap();
    }
    let world = ExecutionReview::scan_subject(&j, (!receipt).then_some("900"))
        .unwrap()
        .expected(true)
        .unwrap();
    (plan, j, world)
}
fn moved(mut world: ExecutionWorld, ids: &[&str]) -> ExecutionWorld {
    for id in ids {
        let file = world.get_mut(*id).unwrap();
        file.parent_id = "900".into();
        file.mtime = Some("2026-12-10T00:00:00Z".into());
    }
    world
}
fn review(
    j: &ExecutionJournal,
    world: ExecutionWorld,
    receipt: bool,
) -> Result<ExecutionReview, ReviewError> {
    let at = OffsetDateTime::UNIX_EPOCH;
    ExecutionReview::observe_current_directory_contents(
        j,
        Environment::Open115,
        4,
        ObservedWorld::new(world, at, at).unwrap(),
        (!receipt).then_some("900"),
    )
}

#[test]
fn contents_accepts_only_original_planned_direct_file_subsets_and_preserves_unknown_history() {
    for receipt in [false, true] {
        let (plan, mut j, world) = grouped(receipt);
        let original = j.snapshot().clone();
        let hash = j.hash().unwrap();
        for ids in [&["100"][..], &["101"][..], &["100", "101"][..]] {
            let observation = moved(world.clone(), ids);
            let checked = review(&j, observation.clone(), receipt).unwrap();
            assert_eq!(checked.mode(), ReviewMode::CurrentDirectoryContents);
            assert_eq!(checked.snapshot().version, 5);
            assert_eq!(
                checked
                    .snapshot()
                    .files
                    .as_ref()
                    .unwrap()
                    .iter()
                    .map(|f| f.id.as_str())
                    .collect::<Vec<_>>(),
                ids
            );
            assert_eq!(
                checked.snapshot().files.as_ref().unwrap()[0].size_bytes,
                "9007199254740993"
            );
            assert_eq!(
                ExecutionReview::restore(&j, Environment::Open115, 4, checked.snapshot().clone())
                    .unwrap(),
                checked
            );
            let closed = ExecutionDisposition::abandon_reviewed(
                &j,
                Environment::Open115,
                4,
                &hash,
                &checked,
            )
            .unwrap();
            assert_eq!(
                ExecutionDisposition::restore(
                    &j,
                    Environment::Open115,
                    5,
                    closed.snapshot().clone()
                )
                .unwrap(),
                closed
            );
            assert!(
                ExecutionReview::observe_current_directory(
                    &j,
                    Environment::Open115,
                    4,
                    ObservedWorld::new(
                        observation,
                        OffsetDateTime::UNIX_EPOCH,
                        OffsetDateTime::UNIX_EPOCH
                    )
                    .unwrap(),
                    (!receipt).then_some("900")
                )
                .is_err()
            );
            assert_eq!(j.snapshot(), &original);
            assert_eq!(j.hash().unwrap(), hash);
        }
        let restored = ExecutionJournal::restore(&plan, original).unwrap();
        assert_eq!(restored.hash().unwrap(), hash);
        j.stop(Status::NeedsReview, "uncertain_write").unwrap();
        assert!(review(&j, moved(world, &["100"]), receipt).is_ok());
    }
}

#[test]
fn contents_rejects_empty_foreign_nested_changed_and_out_of_group_objects() {
    let (_, j, world) = grouped(false);
    assert_eq!(
        review(&j, world.clone(), false),
        Err(ReviewError::WorldChanged)
    );
    let valid = moved(world.clone(), &["100"]);
    for change in 0..12 {
        let mut bad = valid.clone();
        match change {
            0 => {
                let child = bad["100"].clone();
                bad.insert("901".into(), child);
            }
            1 => {
                bad.get_mut("101").unwrap().parent_id = "900".into();
                bad.get_mut("101").unwrap().is_dir = true;
            }
            2 => bad.get_mut("102").unwrap().parent_id = "900".into(),
            3 => bad.get_mut("100").unwrap().name = "Other.mp4".into(),
            4 => bad.get_mut("100").unwrap().sha1 = Some("b".repeat(40)),
            5 => bad.get_mut("100").unwrap().size_bytes = "42".into(),
            6 => bad.get_mut("100").unwrap().mtime = Some("invalid".into()),
            7 => bad.get_mut("900").unwrap().name = "renamed".into(),
            8 => bad.get_mut("900").unwrap().parent_id = "10".into(),
            9 => {
                bad.remove("101");
            }
            10 => bad.get_mut("102").unwrap().mtime = None,
            _ => bad.get_mut("50").unwrap().parent_id = "900".into(),
        }
        assert_eq!(
            review(&j, bad, false),
            Err(ReviewError::WorldChanged),
            "{change}"
        );
    }
    assert_eq!(
        review(&j, valid.clone(), true),
        Err(ReviewError::NeedsDirectoryIdentity)
    );
    let mut file = j.clone();
    file.receipt(Some("900".into())).unwrap();
    file.observe_after(&world).unwrap();
    file.dispatch().unwrap();
    assert_eq!(review(&file, valid, false), Err(ReviewError::Ineligible));
}

#[test]
fn contents_restore_rederives_membership_and_rejects_rehashed_forgery_and_old_mode_downgrades() {
    let (_, j, world) = grouped(false);
    let valid = moved(world.clone(), &["100", "101"]);
    let checked = review(&j, valid.clone(), false).unwrap();
    for change in 0..11 {
        let mut bad = checked.snapshot().clone();
        match change {
            0 => bad.files = None,
            1 => bad.files.as_mut().unwrap().clear(),
            2 => bad.files.as_mut().unwrap().reverse(),
            3 => {
                let member = bad.files.as_ref().unwrap()[0].clone();
                bad.files.as_mut().unwrap().push(member);
            }
            4 => bad.files.as_mut().unwrap()[0].name = "Other.mp4".into(),
            5 => bad.files.as_mut().unwrap()[0].sha1 = "b".repeat(40),
            6 => bad.files.as_mut().unwrap()[0].size_bytes = "1".into(),
            7 => bad.files.as_mut().unwrap()[0].mtime = Some("invalid".into()),
            8 => {
                bad.version = 4;
                bad.position = ReviewPosition::CurrentDirectoryLocation;
            }
            9 => bad.location.as_mut().unwrap().parent_id = "10".into(),
            _ => {
                let fact = &world["102"];
                let members = bad.files.as_mut().unwrap();
                members[0].id = "102".into();
                members[0].name = fact.name.clone();
                let mut forged = world.clone();
                for member in members {
                    let f = forged.get_mut(&member.id).unwrap();
                    f.parent_id = "900".into();
                    f.mtime = member.mtime.clone();
                }
                bad.world_hash = blake3::hash(&serde_json::to_vec(&forged).unwrap())
                    .to_hex()
                    .to_string();
            }
        }
        assert!(
            ExecutionReview::restore(&j, Environment::Open115, 4, bad).is_err(),
            "{change}"
        );
    }
    let empty = ExecutionReview::observe_current_directory(
        &j,
        Environment::Open115,
        4,
        ObservedWorld::new(
            world,
            OffsetDateTime::UNIX_EPOCH,
            OffsetDateTime::UNIX_EPOCH,
        )
        .unwrap(),
        Some("900"),
    )
    .unwrap();
    assert!(
        !serde_json::to_value(empty.snapshot())
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("files")
    );
    assert_ne!(empty.hash().unwrap(), checked.hash().unwrap());
    let mut legacy = empty.snapshot().clone();
    legacy.files = checked.snapshot().files.clone();
    assert!(ExecutionReview::restore(&j, Environment::Open115, 4, legacy).is_err());
}
