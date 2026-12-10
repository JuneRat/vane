use super::*;
use crate::enums::OrganizerExecutionEnvironment as Environment;
use crate::{
    DirectoryIdentitySource, ExecutionDisposition, ExecutionReview, ObservedWorld, ReviewError,
    ReviewMode, ReviewPosition,
};
use time::OffsetDateTime;

fn observe(
    j: &ExecutionJournal,
    world: ExecutionWorld,
    directory: Option<&str>,
) -> Result<ExecutionReview, ReviewError> {
    let at = OffsetDateTime::UNIX_EPOCH;
    ExecutionReview::observe(
        j,
        Environment::Open115,
        4,
        ObservedWorld::new(world, at, at).unwrap(),
        directory,
    )
}

fn current_location(
    j: &ExecutionJournal,
    world: ExecutionWorld,
) -> Result<ExecutionReview, ReviewError> {
    let at = OffsetDateTime::UNIX_EPOCH;
    ExecutionReview::observe_current_location(
        j,
        Environment::Open115,
        4,
        ObservedWorld::new(world, at, at).unwrap(),
    )
}

#[test]
fn current_location_binds_mode_even_at_planned_positions_and_preserves_history() {
    let (plan, mut j, mut world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    assert_eq!(
        current_location(&j, world.clone()),
        Err(ReviewError::Ineligible)
    );
    j.dispatch().unwrap();
    assert_eq!(
        current_location(&j, world.clone()),
        Err(ReviewError::Ineligible)
    );
    j.receipt(Some("900".into())).unwrap();
    world = j.expected(true).unwrap();
    j.observe_after(&world).unwrap();
    for index in 1..=2 {
        j.dispatch().unwrap();
        let original = j.snapshot().clone();
        let hash = j.hash().unwrap();
        for observed in [world.clone(), j.expected(true).unwrap()] {
            let planned = observe(&j, observed.clone(), None).unwrap();
            let review = current_location(&j, observed).unwrap();
            assert_eq!(review.mode(), ReviewMode::CurrentLocation);
            assert_eq!(review.snapshot().version, 2);
            assert_eq!(review.snapshot().position, ReviewPosition::CurrentLocation);
            assert_ne!(planned.hash().unwrap(), review.hash().unwrap());
            assert_eq!(
                ExecutionReview::restore(&j, Environment::Open115, 4, review.snapshot().clone())
                    .unwrap(),
                review
            );
        }
        let mut moved = world.clone();
        let file = moved.get_mut("100").unwrap();
        file.parent_id = "20".into();
        file.name = "管理员保留.mp4".into();
        file.mtime = Some("2026-12-10T00:00:00Z".into());
        assert_eq!(
            observe(&j, moved.clone(), None),
            Err(ReviewError::WorldChanged)
        );
        let restored = ExecutionJournal::restore(&plan, original.clone()).unwrap();
        let review = current_location(&restored, moved).unwrap();
        let closed = ExecutionDisposition::abandon_reviewed(
            &restored,
            Environment::Open115,
            4,
            &hash,
            &review,
        )
        .unwrap();
        assert_eq!(
            ExecutionDisposition::restore(
                &restored,
                Environment::Open115,
                5,
                closed.snapshot().clone()
            )
            .unwrap(),
            closed
        );
        assert_eq!(j.snapshot(), &original);
        assert_eq!(j.hash().unwrap(), hash);
        assert_eq!(j.snapshot().steps[index].status, StepStatus::InFlight);
        world = j.expected(true).unwrap();
        j.observe_after(&world).unwrap();
    }
    assert_eq!(current_location(&j, world), Err(ReviewError::Ineligible));
}

#[test]
fn current_location_requires_original_content_and_all_other_objects() {
    let (_, mut j, mut world) = fixture(&["旅行-old.mp4", "日记.mp4"]);
    j.start(&world).unwrap();
    step(&mut j, &mut world, "900");
    j.dispatch().unwrap();
    for field in ["parent_id", "name", "is_dir", "size_bytes", "sha1", "mtime"] {
        let mut changed = world.clone();
        let fact = changed.get_mut("100").unwrap();
        match field {
            "parent_id" => fact.parent_id = "999".into(),
            "name" => fact.name = "../invalid".into(),
            "is_dir" => fact.is_dir = true,
            "size_bytes" => fact.size_bytes = "1".into(),
            "sha1" => fact.sha1 = Some("b".repeat(40)),
            _ => fact.mtime = Some("invalid".into()),
        }
        assert_eq!(
            current_location(&j, changed),
            Err(ReviewError::WorldChanged),
            "{field}"
        );
    }
    for change in 0..4 {
        let mut changed = world.clone();
        match change {
            0 => {
                changed.remove("100");
            }
            1 => {
                changed.insert("999".into(), world["100"].clone());
            }
            2 => {
                changed.get_mut("101").unwrap().name = "changed.mp4".into();
            }
            _ => {
                changed.get_mut("900").unwrap().parent_id = "10".into();
            }
        }
        assert_eq!(
            current_location(&j, changed),
            Err(ReviewError::WorldChanged)
        );
    }
    assert!(j.stop(Status::Cancelled, "uncertain_write").is_err());
    j.stop(Status::NeedsReview, "uncertain_write").unwrap();
    assert!(current_location(&j, world).is_ok());
}

#[test]
fn current_location_parent_scope_comes_from_scanned_plan_and_verified_directories() {
    let (original, _, _) = fixture(&["旅行-old.mp4"]);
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
    let mut j = ExecutionJournal::new(
        uuid::Uuid::now_v7().to_string(),
        uuid::Uuid::now_v7().to_string(),
        &plan,
        selected,
        world.clone(),
    )
    .unwrap();
    j.start(&world).unwrap();
    step(&mut j, &mut world, "900");
    j.dispatch().unwrap();
    let j = ExecutionJournal::restore(&plan, j.snapshot().clone()).unwrap();
    for parent in ["10", "20", "30", "900", "80", "100", "999", "0"] {
        let mut observed = world.clone();
        observed.get_mut("100").unwrap().parent_id = parent.into();
        assert_eq!(
            current_location(&j, observed).is_ok(),
            matches!(parent, "10" | "20" | "30" | "900"),
            "{parent}"
        );
    }
}

#[test]
fn current_location_restore_rechecks_version_location_identity_and_world_hash() {
    let (_, mut j, mut world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    step(&mut j, &mut world, "900");
    j.dispatch().unwrap();
    world.get_mut("100").unwrap().name = "保留.mp4".into();
    let review = current_location(&j, world.clone()).unwrap();
    for change in 0..7 {
        let mut snapshot = review.snapshot().clone();
        match change {
            0 => snapshot.version = 1,
            1 => snapshot.position = ReviewPosition::Before,
            2 => snapshot.location = None,
            3 => snapshot.location.as_mut().unwrap().parent_id = "999".into(),
            4 => snapshot.location.as_mut().unwrap().name = "../invalid".into(),
            5 => snapshot.world_hash = "a".repeat(64),
            _ => {
                snapshot.directory = Some(crate::ReviewedDirectory {
                    id: "900".into(),
                    source: DirectoryIdentitySource::Operator,
                })
            }
        }
        assert!(
            ExecutionReview::restore(&j, Environment::Open115, 4, snapshot).is_err(),
            "{change}"
        );
    }
    let mut forged = review.snapshot().clone();
    forged.location.as_mut().unwrap().parent_id = "999".into();
    world.get_mut("100").unwrap().parent_id = "999".into();
    forged.world_hash = crate::model::digest(&world).unwrap();
    assert!(ExecutionReview::restore(&j, Environment::Open115, 4, forged).is_err());
    let planned = observe(&j, j.expected(false).unwrap(), None).unwrap();
    assert!(
        serde_json::to_value(planned.snapshot())
            .unwrap()
            .get("location")
            .is_none()
    );
    let s = planned.snapshot();
    let legacy_identity = format!(
        r#"{{"version":1,"execution":"{}","preview":"{}","rule":"{}","environment":"OPEN115","revision":4,"journal":"{}","step":1,"position":"before","directory":null,"mtime":null,"world":"{}"}}"#,
        s.execution_id, s.preview_run_id, s.rule_id, s.journal_hash, s.world_hash
    );
    assert_eq!(
        planned.hash().unwrap(),
        blake3::hash(legacy_identity.as_bytes())
            .to_hex()
            .to_string()
    );
    let mut forged = planned.snapshot().clone();
    forged.location = review.snapshot().location.clone();
    assert!(ExecutionReview::restore(&j, Environment::Open115, 4, forged).is_err());
}

#[test]
fn review_unknown_mkdir_requires_explicit_identity_and_keeps_original_journal() {
    let (_, mut j, world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    let original = j.snapshot().clone();
    let before = observe(&j, world.clone(), None).unwrap();
    assert_eq!(before.snapshot().position, ReviewPosition::Before);
    let after = ExecutionReview::scan_subject(&j, Some("900"))
        .unwrap()
        .expected(true)
        .unwrap();
    assert_eq!(
        observe(&j, after.clone(), None),
        Err(ReviewError::NeedsDirectoryIdentity)
    );
    let review = observe(&j, after, Some("900")).unwrap();
    assert_eq!(
        review.snapshot().directory.as_ref().unwrap().source,
        DirectoryIdentitySource::Operator
    );
    let closed = ExecutionDisposition::abandon_reviewed(
        &j,
        Environment::Open115,
        4,
        &j.hash().unwrap(),
        &review,
    )
    .unwrap();
    assert_eq!(closed.snapshot().version, 2);
    assert_eq!(
        ExecutionDisposition::restore(&j, Environment::Open115, 5, closed.snapshot().clone())
            .unwrap(),
        closed
    );
    assert_eq!(j.snapshot(), &original);
    assert!(
        ExecutionDisposition::abandon_remaining(&j, Environment::Open115, 4, &j.hash().unwrap())
            .is_err()
    );
    for id in ["0", "0900", "100", "10", "20", "not-id"] {
        assert_eq!(
            ExecutionReview::scan_subject(&j, Some(id)).unwrap_err(),
            ReviewError::InvalidIdentity
        );
    }
    assert!(observe(&j, world, Some("900")).is_err());
}

#[test]
fn review_receipt_cannot_be_replaced_and_complete_contents_are_required() {
    let (_, mut j, world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    j.receipt(Some("900".into())).unwrap();
    let after = j.expected(true).unwrap();
    let review = observe(&j, after.clone(), None).unwrap();
    assert_eq!(
        review.snapshot().directory.as_ref().unwrap().source,
        DirectoryIdentitySource::Receipt
    );
    assert!(ExecutionReview::scan_subject(&j, Some("900")).is_err());
    assert!(ExecutionReview::scan_subject(&j, Some("901")).is_err());
    let mut changed = after.clone();
    changed.remove("100");
    assert_eq!(observe(&j, changed, None), Err(ReviewError::WorldChanged));
    let mut changed = after;
    let mut intruder = changed["100"].clone();
    intruder.parent_id = "900".into();
    changed.insert("999".into(), intruder);
    assert_eq!(observe(&j, changed, None), Err(ReviewError::WorldChanged));
    // Even an accepted receipt does not rewrite history when its object is now absent.
    assert_eq!(
        observe(&j, world, None).unwrap().snapshot().position,
        ReviewPosition::Before
    );
}

#[test]
fn review_move_and_rename_match_exact_effects_and_preserve_unknown_steps() {
    let (_, mut j, mut world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    step(&mut j, &mut world, "900");
    for index in 1..=2 {
        assert_eq!(j.current_index(), Some(index));
        j.dispatch().unwrap();
        let before = observe(&j, world.clone(), None).unwrap();
        assert_eq!(before.snapshot().position, ReviewPosition::Before);
        assert!(ExecutionReview::scan_subject(&j, Some("901")).is_err());
        world = j.expected(true).unwrap();
        world.get_mut("100").unwrap().mtime = Some("2026-12-08T00:00:00Z".into());
        let review = observe(&j, world.clone(), None).unwrap();
        assert_eq!(review.snapshot().position, ReviewPosition::After);
        assert_eq!(
            ExecutionReview::restore(&j, Environment::Open115, 4, review.snapshot().clone())
                .unwrap(),
            review
        );
        assert_eq!(j.snapshot().steps[index].status, StepStatus::InFlight);
        let mut wrong = world.clone();
        wrong.get_mut("100").unwrap().sha1 = Some("b".repeat(40));
        assert_eq!(observe(&j, wrong, None), Err(ReviewError::WorldChanged));
        j.observe_after(&world).unwrap();
    }
    assert!(observe(&j, world, None).is_err());
}

#[test]
fn review_restore_rejects_forged_bindings_layout_and_times() {
    let (_, mut j, world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    let review = observe(&j, world.clone(), None).unwrap();
    for field in [
        "version",
        "execution_id",
        "preview_run_id",
        "rule_id",
        "environment",
        "revision",
        "journal_hash",
        "step",
        "world_hash",
        "observed_mtime",
        "position",
    ] {
        let mut value = serde_json::to_value(review.snapshot()).unwrap();
        value[field] = match field {
            "version" | "revision" | "step" => serde_json::json!(99),
            "position" => serde_json::json!("after"),
            _ => serde_json::json!("invalid"),
        };
        let snapshot = serde_json::from_value(value).unwrap();
        assert!(
            ExecutionReview::restore(&j, Environment::Open115, 4, snapshot).is_err(),
            "{field}"
        );
    }
    let mut timed = review.snapshot().clone();
    timed.observed_started_at += time::Duration::seconds(1);
    assert!(ExecutionReview::restore(&j, Environment::Open115, 4, timed).is_err());
    let later = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1);
    let rechecked = ExecutionReview::observe(
        &j,
        Environment::Open115,
        4,
        ObservedWorld::new(world, later, later).unwrap(),
        None,
    )
    .unwrap();
    assert_ne!(review.snapshot(), rechecked.snapshot());
    assert_eq!(review.hash().unwrap(), rechecked.hash().unwrap());
}

#[path = "review_directory_tests.rs"]
mod directory;
#[path = "review_directory_location_tests.rs"]
mod directory_location;

#[path = "review_contents_tests.rs"]
mod contents;
#[path = "review_service_tests.rs"]
mod service;
