use super::*;
use crate::ReviewOptions;

fn review(
    j: &ExecutionJournal,
    world: ExecutionWorld,
    id: Option<&str>,
) -> Result<ExecutionReview, ReviewError> {
    let at = OffsetDateTime::UNIX_EPOCH;
    ExecutionReview::observe_current_directory_location(
        j,
        Environment::Open115,
        4,
        ObservedWorld::new(world, at, at).unwrap(),
        id,
    )
}

fn scoped_fixture() -> (OrganizerPlan, ExecutionJournal, ExecutionWorld) {
    let (original, _, _) = fixture(&["旅行-old.mp4", "日记.mp4"]);
    let mut entries = original.snapshot().entries.clone();
    entries.push(InputEntry {
        file_id: "30".into(),
        parent_id: "10".into(),
        name: "已扫描".into(),
        relative_path: "已扫描".into(),
        is_dir: true,
        size_bytes: "0".into(),
        sha1: None,
        mtime: None,
    });
    let plan = OrganizerEngine::new(original.snapshot().config.clone())
        .unwrap()
        .plan(
            entries.clone(),
            vec!["未遍历归档".into()],
            original.snapshot().binding.clone(),
        )
        .unwrap();
    let mut world: ExecutionWorld = entries
        .iter()
        .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
        .collect();
    world.insert(
        "80".into(),
        ExecutionFact {
            parent_id: "20".into(),
            name: "未遍历归档".into(),
            is_dir: true,
            size_bytes: "0".into(),
            sha1: None,
            mtime: None,
        },
    );
    let selected = plan
        .items()
        .iter()
        .filter(|i| i.status() == ItemStatus::Ready)
        .map(|i| i.item_id().into())
        .collect();
    let j = ExecutionJournal::new(
        uuid::Uuid::now_v7().to_string(),
        uuid::Uuid::now_v7().to_string(),
        &plan,
        selected,
        world.clone(),
    )
    .unwrap();
    (plan, j, world)
}

#[test]
fn directory_location_scope_uses_the_checked_plan_and_verified_prefix() {
    for receipt in [false, true] {
        let (plan, mut j, mut before) = scoped_fixture();
        j.start(&before).unwrap();
        step(&mut j, &mut before, "900");
        while !matches!(j.current(), Some(ExecutionCommand::CreateDirectory { .. })) {
            step(&mut j, &mut before, "902");
        }
        j.dispatch().unwrap();
        if receipt {
            j.receipt(Some("901".into())).unwrap();
        }
        let id = (!receipt).then_some("901");
        let original = j.snapshot().clone();
        let hash = j.hash().unwrap();
        let j = ExecutionJournal::restore(&plan, original.clone()).unwrap();
        let planned = ExecutionReview::scan_subject(&j, id)
            .unwrap()
            .expected(true)
            .unwrap();
        for parent in ["10", "20", "30", "900", "80", "100", "901", "999", "0"] {
            let mut world = planned.clone();
            let candidate = world.get_mut("901").unwrap();
            candidate.parent_id = parent.into();
            candidate.name = "保留的空目录".into();
            let observed = review(&j, world, id);
            if !matches!(parent, "10" | "20" | "30" | "900") {
                assert_eq!(observed, Err(ReviewError::WorldChanged), "{parent}");
                continue;
            }
            let checked = observed.unwrap();
            assert_eq!(checked.snapshot().version, 4);
            assert_eq!(checked.mode(), ReviewMode::CurrentDirectoryLocation);
            assert_eq!(checked.snapshot().observed_mtime, None);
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
        }
        assert_eq!(j.snapshot(), &original);
        assert_eq!(j.hash().unwrap(), hash);
    }
}

#[test]
fn directory_location_binds_a_separate_mode_even_at_the_original_parent() {
    let (_, mut j, world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    j.receipt(Some("900".into())).unwrap();
    let world = j.expected(true).unwrap();
    let v1 = observe(&j, world.clone(), None).unwrap();
    let at = OffsetDateTime::UNIX_EPOCH;
    let v3 = ExecutionReview::observe_current_directory(
        &j,
        Environment::Open115,
        4,
        ObservedWorld::new(world.clone(), at, at).unwrap(),
        None,
    )
    .unwrap();
    let v4 = review(&j, world, None).unwrap();
    assert_ne!(v4.hash().unwrap(), v1.hash().unwrap());
    assert_ne!(v4.hash().unwrap(), v3.hash().unwrap());
    for parent in ["10", "20"] {
        let mut snapshot = v4.snapshot().clone();
        snapshot.version = 3;
        snapshot.position = ReviewPosition::CurrentDirectory;
        snapshot.location.as_mut().unwrap().parent_id = parent.into();
        if parent == "10" {
            assert!(ExecutionReview::restore(&j, Environment::Open115, 4, snapshot).is_err());
        } else {
            assert_eq!(
                ExecutionReview::restore(&j, Environment::Open115, 4, snapshot).unwrap(),
                v3
            );
        }
    }
}

#[test]
fn directory_location_rejects_nonempty_changed_world_identity_and_ineligible_steps() {
    let (_, mut j, before) = fixture(&["旅行-old.mp4"]);
    assert!(review(&j, before.clone(), Some("900")).is_err());
    j.start(&before).unwrap();
    j.dispatch().unwrap();
    assert_eq!(
        review(&j, before.clone(), None),
        Err(ReviewError::NeedsDirectoryIdentity)
    );
    for id in ["0", "0900", "10", "20", "100", "invalid"] {
        assert!(
            ExecutionReview::qualify_options(
                &j,
                ReviewOptions {
                    mode: ReviewMode::CurrentDirectoryLocation,
                    directory: Some(id)
                }
            )
            .is_err()
        );
    }
    let mut world = ExecutionReview::scan_subject(&j, Some("900"))
        .unwrap()
        .expected(true)
        .unwrap();
    world.get_mut("900").unwrap().parent_id = "10".into();
    for change in 0..10 {
        let mut changed = world.clone();
        match change {
            0 => changed.get_mut("900").unwrap().is_dir = false,
            1 => changed.get_mut("900").unwrap().size_bytes = "1".into(),
            2 => changed.get_mut("900").unwrap().sha1 = Some("b".repeat(40)),
            3 => changed.get_mut("900").unwrap().name = "../outside".into(),
            4 => changed.get_mut("900").unwrap().mtime = Some("invalid".into()),
            5 => {
                changed.remove("900");
            }
            6 => {
                changed.remove("100");
            }
            7 => changed.get_mut("100").unwrap().sha1 = Some("b".repeat(40)),
            8 => {
                let mut child = world["100"].clone();
                child.parent_id = "900".into();
                changed.insert("901".into(), child);
            }
            _ => changed.get_mut("900").unwrap().parent_id = "999".into(),
        }
        assert_eq!(
            review(&j, changed, Some("900")),
            Err(ReviewError::WorldChanged),
            "{change}"
        );
    }
    let mut stopped = j.clone();
    stopped
        .stop(Status::NeedsReview, "uncertain_write")
        .unwrap();
    assert!(review(&stopped, world, Some("900")).is_ok());
    j.receipt(Some("900".into())).unwrap();
    assert!(review(&j, j.expected(true).unwrap(), Some("901")).is_err());
    let world = j.expected(true).unwrap();
    j.observe_after(&world).unwrap();
    j.dispatch().unwrap();
    assert_eq!(review(&j, world, None), Err(ReviewError::Ineligible));
}

#[test]
fn directory_location_restore_rejects_rehashed_cross_scope_and_snapshot_corruption() {
    let (_, mut j, before) = scoped_fixture();
    j.start(&before).unwrap();
    j.dispatch().unwrap();
    let mut world = ExecutionReview::scan_subject(&j, Some("900"))
        .unwrap()
        .expected(true)
        .unwrap();
    world.get_mut("900").unwrap().parent_id = "30".into();
    let checked = review(&j, world.clone(), Some("900")).unwrap();
    for change in 0..10 {
        let mut snapshot = checked.snapshot().clone();
        match change {
            0 => snapshot.version = 3,
            1 => snapshot.position = ReviewPosition::CurrentDirectory,
            2 => snapshot.directory = None,
            3 => snapshot.location = None,
            4 => snapshot.directory.as_mut().unwrap().source = DirectoryIdentitySource::Receipt,
            5 => snapshot.directory.as_mut().unwrap().id = "100".into(),
            6 => snapshot.location.as_mut().unwrap().parent_id = "80".into(),
            7 => snapshot.location.as_mut().unwrap().name = "../invalid".into(),
            8 => snapshot.observed_mtime = Some("2026-12-10T00:00:00Z".into()),
            _ => snapshot.world_hash = "a".repeat(64),
        }
        assert!(
            ExecutionReview::restore(&j, Environment::Open115, 4, snapshot).is_err(),
            "{change}"
        );
    }
    for parent in ["80", "900", "999"] {
        let mut snapshot = checked.snapshot().clone();
        snapshot.location.as_mut().unwrap().parent_id = parent.into();
        world.get_mut("900").unwrap().parent_id = parent.into();
        snapshot.world_hash = crate::model::digest(&world).unwrap();
        assert!(
            ExecutionReview::restore(&j, Environment::Open115, 4, snapshot).is_err(),
            "{parent}"
        );
    }
}
