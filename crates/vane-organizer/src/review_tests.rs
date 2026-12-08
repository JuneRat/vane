use super::*;
use crate::enums::OrganizerExecutionEnvironment as Environment;
use crate::{
    DirectoryIdentitySource, ExecutionDisposition, ExecutionReview, ObservedWorld, ReviewError,
    ReviewPosition,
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

#[path = "review_service_tests.rs"]
mod service;
