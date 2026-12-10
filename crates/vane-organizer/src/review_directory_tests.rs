use super::*;
use crate::{ReviewOptions, ReviewedDirectory};

fn directory_review(
    j: &ExecutionJournal,
    world: ExecutionWorld,
    id: Option<&str>,
) -> Result<ExecutionReview, ReviewError> {
    let at = OffsetDateTime::UNIX_EPOCH;
    ExecutionReview::observe_current_directory(
        j,
        Environment::Open115,
        4,
        ObservedWorld::new(world, at, at).unwrap(),
        id,
    )
}

#[test]
fn current_directory_binds_identity_name_and_mode_without_changing_unknown_facts() {
    for receipt in [false, true] {
        let (plan, mut j, before) = fixture(&["旅行-old.mp4"]);
        j.start(&before).unwrap();
        j.dispatch().unwrap();
        if receipt {
            j.receipt(Some("900".into())).unwrap();
        }
        let id = (!receipt).then_some("900");
        let original = j.snapshot().clone();
        let hash = j.hash().unwrap();
        let restored = ExecutionJournal::restore(&plan, original.clone()).unwrap();
        let planned = ExecutionReview::scan_subject(&restored, id)
            .unwrap()
            .expected(true)
            .unwrap();
        for renamed in [false, true] {
            let mut world = planned.clone();
            if renamed {
                world.get_mut("900").unwrap().name = "管理员保留的目录".into();
            }
            world.get_mut("900").unwrap().mtime = Some("2026-12-10T00:00:00Z".into());
            let review = directory_review(&restored, world.clone(), id).unwrap();
            assert_eq!(review.snapshot().version, 3);
            assert_eq!(review.snapshot().position, ReviewPosition::CurrentDirectory);
            assert_eq!(review.mode(), ReviewMode::CurrentDirectory);
            assert_eq!(
                review.snapshot().directory,
                Some(ReviewedDirectory {
                    id: "900".into(),
                    source: if receipt {
                        DirectoryIdentitySource::Receipt
                    } else {
                        DirectoryIdentitySource::Operator
                    }
                })
            );
            assert_eq!(review.snapshot().observed_mtime, None);
            if renamed {
                assert!(observe(&j, world, id).is_err());
            } else {
                assert_ne!(
                    observe(&j, world, id).unwrap().hash().unwrap(),
                    review.hash().unwrap()
                );
            }
            assert_eq!(
                ExecutionReview::restore(
                    &restored,
                    Environment::Open115,
                    4,
                    review.snapshot().clone()
                )
                .unwrap(),
                review
            );
            let closed = ExecutionDisposition::abandon_reviewed(
                &restored,
                Environment::Open115,
                4,
                &hash,
                &review,
            )
            .unwrap();
            assert_eq!(closed.snapshot().version, 2);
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
        }
    }
}

#[test]
fn current_directory_rejects_changed_parent_content_other_objects_and_missing_identity() {
    let (_, mut j, before) = fixture(&["旅行-old.mp4"]);
    j.start(&before).unwrap();
    j.dispatch().unwrap();
    assert_eq!(
        directory_review(&j, before.clone(), None),
        Err(ReviewError::NeedsDirectoryIdentity)
    );
    let world = ExecutionReview::scan_subject(&j, Some("900"))
        .unwrap()
        .expected(true)
        .unwrap();
    for change in 0..10 {
        let mut changed = world.clone();
        match change {
            0 => changed.get_mut("900").unwrap().parent_id = "10".into(),
            1 => changed.get_mut("900").unwrap().is_dir = false,
            2 => changed.get_mut("900").unwrap().size_bytes = "1".into(),
            3 => changed.get_mut("900").unwrap().sha1 = Some("b".repeat(40)),
            4 => changed.get_mut("900").unwrap().name = "../outside".into(),
            5 => changed.get_mut("900").unwrap().mtime = Some("invalid".into()),
            6 => {
                changed.remove("900");
            }
            7 => {
                changed.remove("100");
            }
            8 => changed.get_mut("100").unwrap().name = "other.mp4".into(),
            _ => {
                let mut child = world["100"].clone();
                child.parent_id = "900".into();
                changed.insert("901".into(), child);
            }
        }
        assert_eq!(
            directory_review(&j, changed, Some("900")),
            Err(ReviewError::WorldChanged),
            "{change}"
        );
    }
    j.stop(Status::NeedsReview, "uncertain_write").unwrap();
    assert!(directory_review(&j, world, Some("900")).is_ok());
}

#[test]
fn current_directory_restore_rechecks_full_version_identity_location_and_digest() {
    let (_, mut j, before) = fixture(&["旅行-old.mp4"]);
    j.start(&before).unwrap();
    j.dispatch().unwrap();
    let mut world = ExecutionReview::scan_subject(&j, Some("900"))
        .unwrap()
        .expected(true)
        .unwrap();
    world.get_mut("900").unwrap().name = "保留目录".into();
    let review = directory_review(&j, world.clone(), Some("900")).unwrap();
    for change in 0..10 {
        let mut snapshot = review.snapshot().clone();
        match change {
            0 => snapshot.version = 2,
            1 => snapshot.position = ReviewPosition::CurrentLocation,
            2 => snapshot.directory = None,
            3 => snapshot.location = None,
            4 => snapshot.directory.as_mut().unwrap().source = DirectoryIdentitySource::Receipt,
            5 => snapshot.directory.as_mut().unwrap().id = "100".into(),
            6 => snapshot.location.as_mut().unwrap().parent_id = "10".into(),
            7 => snapshot.location.as_mut().unwrap().name = "../invalid".into(),
            8 => snapshot.observed_mtime = Some("2026-12-10T00:00:00Z".into()),
            _ => snapshot.world_hash = "a".repeat(64),
        }
        assert!(
            ExecutionReview::restore(&j, Environment::Open115, 4, snapshot).is_err(),
            "{change}"
        );
    }
    let mut forged = review.snapshot().clone();
    forged.location.as_mut().unwrap().parent_id = "10".into();
    world.get_mut("900").unwrap().parent_id = "10".into();
    forged.world_hash = crate::model::digest(&world).unwrap();
    assert!(ExecutionReview::restore(&j, Environment::Open115, 4, forged).is_err());
}

#[test]
fn current_directory_cannot_reuse_roots_baseline_receipts_or_file_steps() {
    let (_, mut j, mut world) = fixture(&["旅行-old.mp4", "日记.mp4"]);
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    for id in ["0", "0900", "10", "20", "100", "101", "invalid"] {
        assert!(matches!(
            ExecutionReview::qualify_options(
                &j,
                ReviewOptions {
                    mode: ReviewMode::CurrentDirectory,
                    directory: Some(id)
                }
            ),
            Err(ReviewError::InvalidIdentity)
        ));
    }
    j.receipt(Some("900".into())).unwrap();
    assert!(directory_review(&j, j.expected(true).unwrap(), Some("900")).is_err());
    assert!(directory_review(&j, j.expected(true).unwrap(), Some("901")).is_err());
    world = j.expected(true).unwrap();
    j.observe_after(&world).unwrap();
    j.dispatch().unwrap();
    assert_eq!(
        directory_review(&j, world.clone(), None),
        Err(ReviewError::Ineligible)
    );
    world = j.expected(true).unwrap();
    j.observe_after(&world).unwrap();
    while !matches!(j.current(), Some(ExecutionCommand::CreateDirectory { .. })) {
        step(&mut j, &mut world, "902");
    }
    j.dispatch().unwrap();
    assert!(
        directory_review(&j, world, Some("900")).is_err(),
        "verified identity remains reserved"
    );
}
