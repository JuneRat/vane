use super::*;
use crate::enums::{AccountStatus, IpScope};
use crate::{
    account::{AccountFacts, AccountInfo, RateLimits},
    quota::PolicyRevision,
    recovery_journal::{Observation, SourceSnapshot},
};
use vane_core::{enums::DriverKind, ids::AccountId};

fn prepared() -> Preparation {
    let account_id = Uuid::now_v7();
    let epoch = Uuid::now_v7();
    let directory = DirectoryIdentity {
        parent_device: "0".into(),
        parent_inode: "1".into(),
        device: "0".into(),
        inode: "9007199254740993".into(),
        owner: "1000".into(),
        mode: 0o700,
    };
    let source = SourceSnapshot {
        name: format!("{account_id}.pending"),
        expected_version: "99".into(),
        ciphertext_digest: blake3::hash(b"ciphertext").to_hex().to_string(),
        object: FileIdentity {
            device: "0".into(),
            inode: "9007199254740994".into(),
            owner: "1000".into(),
            size: "10".into(),
            mode: 0o600,
            links: 1,
            modified_seconds: "-1".into(),
            modified_nanos: 0,
            changed_seconds: "0".into(),
            changed_nanos: 0,
        },
    };
    let mut other = source.clone();
    other.name = format!("{account_id}.complete.tmp");
    other.object.inode = "9007199254740995".into();
    let s = ReviewSnapshot {
        version: 1,
        epoch,
        account_id,
        authorization: AuthorizationSnapshot {
            version: 1,
            epoch,
            account_id,
            auth_session_id: Uuid::now_v7(),
            token_version: "2".into(),
            user_id: "90071992547409931234".into(),
            credential_digest: "a".repeat(64),
        },
        binding_digest: "b".repeat(64),
        observation: Observation {
            directory,
            sources: vec![other, source],
        },
    };
    let review = Review::restore(s).unwrap();
    Preparation::new(
        Uuid::now_v7(),
        &review,
        &review.hash().unwrap(),
        Action::SupersedeByReauthorization,
    )
    .unwrap()
}
fn input(prep: &Preparation, new_epoch: bool) -> Input {
    let mut proof = prep.snapshot.review.authorization.clone();
    if new_epoch {
        proof.epoch = Uuid::now_v7();
        proof.auth_session_id = Uuid::now_v7();
        proof.token_version = "3".into();
        proof.credential_digest = "c".repeat(64);
    }
    Input::new(
        proof.epoch,
        AccountInfo::from_facts(AccountFacts {
            id: AccountId::from_uuid(proof.account_id),
            driver_kind: DriverKind::Open115,
            status: AccountStatus::Active,
            limits: RateLimits::default(),
            quota_revision: PolicyRevision::new(1).unwrap(),
            ip_scope: IpScope::Global,
            sync_cooldown_until: None,
            playback_cooldown_until: None,
        }),
        proof.token_version.parse().unwrap(),
        Some(proof.auth_session_id),
        &proof.user_id,
        &proof.credential_digest,
        "d".repeat(64),
        Authorization::restore(proof.clone()).unwrap(),
    )
    .unwrap()
}
fn original_layout(prep: &Preparation) -> Layout {
    Layout {
        directory: prep.snapshot.review.observation.directory.clone(),
        sources: prep
            .snapshot
            .review
            .observation
            .sources
            .iter()
            .enumerate()
            .map(|(i, s)| CopyObservation {
                index: i as u32,
                object: Some(s.object.clone()),
                ciphertext_digest: Some(s.ciphertext_digest.clone()),
            })
            .collect(),
        attempts: vec![],
    }
}
fn observed(
    attempt: &Attempt,
    prep: &Preparation,
    lengths: &[Option<usize>],
) -> AttemptObservation {
    AttemptObservation {
        attempt_id: attempt.snapshot.id,
        attempt_hash: attempt.hash().unwrap(),
        copies: lengths
            .iter()
            .enumerate()
            .map(|(i, size)| {
                let source = &prep.snapshot.review.observation.sources[i];
                let mut object = source.object.clone();
                object.inode = format!("{}", 100 + attempt.snapshot.ordinal * 10 + i as u32);
                object.size = size.unwrap_or(0).to_string();
                CopyObservation {
                    index: i as u32,
                    object: size.map(|_| object),
                    ciphertext_digest: size
                        .map(|n| blake3::hash(&b"ciphertext"[..n]).to_hex().to_string()),
                }
            })
            .collect(),
    }
}
fn first(prep: &Preparation) -> Attempt {
    let review = CopyReview::new(&input(prep, false), prep, &[], original_layout(prep)).unwrap();
    Attempt::new(Uuid::now_v7(), &review, prep, &[]).unwrap()
}

#[test]
fn settlement_review_binds_current_epoch_and_layout_without_replacing_terminal_receipt() {
    use crate::recovery_journal::service::SettlementReview;
    let prep = prepared();
    let attempt = first(&prep);
    let mut layout = original_layout(&prep);
    layout
        .attempts
        .push(observed(&attempt, &prep, &[Some(10), Some(10)]));
    let review = CopyReview::new(
        &input(&prep, false),
        &prep,
        std::slice::from_ref(&attempt),
        layout.clone(),
    )
    .unwrap();
    let completion = Completion::new(
        Uuid::now_v7(),
        &review,
        &prep,
        std::slice::from_ref(&attempt),
    )
    .unwrap();
    let protocol = Protocol::restore(ProtocolSnapshot {
        preparation: prep.snapshot().clone(),
        attempts: vec![attempt.snapshot().clone()],
        completion: Some(completion.snapshot().clone()),
    })
    .unwrap();
    let old = SettlementReview::new(&input(&prep, false), &protocol, layout.clone()).unwrap();
    let current = input(&prep, true);
    layout.directory.device = "2".into();
    layout.directory.inode = "9999".into();
    for s in &mut layout.sources {
        s.object = None;
        s.ciphertext_digest = None;
    }
    for c in &mut layout.attempts[0].copies {
        c.object.as_mut().unwrap().device = "2".into();
    }
    let restored = SettlementReview::new(&current, &protocol, layout).unwrap();
    assert_eq!(
        restored.snapshot().epoch,
        current.authorization().snapshot().epoch
    );
    assert_ne!(restored.hash().unwrap(), old.hash().unwrap());
    assert_eq!(
        restored.snapshot().completion_hash,
        completion.hash().unwrap()
    );
    assert_eq!(protocol.completion(), Some(&completion));
}

#[test]
fn settlement_review_rejects_changed_retained_copies_even_with_complete_original_coverage() {
    use crate::recovery_journal::service::SettlementReview;
    let prep = prepared();
    let attempt = first(&prep);
    let mut layout = original_layout(&prep);
    layout
        .attempts
        .push(observed(&attempt, &prep, &[Some(10), Some(10)]));
    let review = CopyReview::new(
        &input(&prep, false),
        &prep,
        std::slice::from_ref(&attempt),
        layout.clone(),
    )
    .unwrap();
    let completion = Completion::new(
        Uuid::now_v7(),
        &review,
        &prep,
        std::slice::from_ref(&attempt),
    )
    .unwrap();
    let protocol = Protocol::restore(ProtocolSnapshot {
        preparation: prep.snapshot().clone(),
        attempts: vec![attempt.snapshot().clone()],
        completion: Some(completion.snapshot().clone()),
    })
    .unwrap();
    layout.attempts[0] = observed(&attempt, &prep, &[Some(5), Some(10)]);
    assert!(
        CopyReview::new(
            &input(&prep, false),
            &prep,
            std::slice::from_ref(&attempt),
            layout.clone()
        )
        .is_ok()
    );
    assert_eq!(
        SettlementReview::new(&input(&prep, false), &protocol, layout).unwrap_err(),
        Error::Changed
    );
}

#[test]
fn preparation_binds_confirmation_original_identity_and_exact_retained_sources() {
    let prep = prepared();
    assert_eq!(Preparation::restore(prep.snapshot.clone()).unwrap(), prep);
    let review = Review::restore(prep.snapshot.review.clone()).unwrap();
    assert_eq!(
        Preparation::new(
            Uuid::now_v7(),
            &review,
            &"f".repeat(64),
            Action::SupersedeByReauthorization
        )
        .unwrap_err(),
        Error::Changed
    );
    for bad in ["id", "format", "hash", "owner", "alias"] {
        let mut s = prep.snapshot.clone();
        match bad {
            "id" => s.id = Uuid::nil(),
            "format" => s.version = 2,
            "hash" => s.review_hash = "f".repeat(64),
            "owner" => s.review.observation.sources[0].object.owner = "1001".into(),
            "alias" => {
                s.review.observation.sources[0].object =
                    s.review.observation.sources[1].object.clone()
            }
            _ => unreachable!(),
        }
        if matches!(bad, "owner" | "alias") {
            s.review_hash = Review::restore(s.review.clone()).unwrap().hash().unwrap();
        }
        assert!(Preparation::restore(s).is_err(), "{bad}");
    }
}
#[test]
fn partial_attempts_require_a_complete_basis_and_cannot_become_credentials_or_completion() {
    let prep = prepared();
    let mut ordinary = prep.snapshot.review.observation.sources[0].object.clone();
    ordinary.size = "0".into();
    assert!(
        ordinary.validate().is_err(),
        "ordinary logs still refuse empty files"
    );
    let a = first(&prep);
    let attempts = vec![a.clone()];
    for lengths in [
        vec![None, None],
        vec![Some(0), Some(3)],
        vec![Some(10), Some(5)],
    ] {
        let mut layout = original_layout(&prep);
        layout.attempts.push(observed(&a, &prep, &lengths));
        let review =
            CopyReview::new(&input(&prep, false), &prep, &attempts, layout.clone()).unwrap();
        assert!(Completion::new(Uuid::now_v7(), &review, &prep, &attempts).is_err());
        layout.sources[1] = CopyObservation {
            index: 1,
            object: None,
            ciphertext_digest: None,
        };
        assert!(
            CopyReview::new(&input(&prep, false), &prep, &attempts, layout).is_err(),
            "{lengths:?}"
        );
    }
    let mut layout = original_layout(&prep);
    layout.sources[0].object.as_mut().unwrap().size = "3".into();
    layout.sources[0].ciphertext_digest = Some(blake3::hash(b"cip").to_hex().to_string());
    assert!(
        CopyReview::new(&input(&prep, false), &prep, &[], layout).is_err(),
        "original sources must be complete"
    );
}

#[test]
fn repeated_incomplete_attempts_remain_bounded_without_dropping_durable_references() {
    let prep = prepared();
    let mut attempts = Vec::new();
    let mut layout = original_layout(&prep);
    for _ in 0..MAX_ARCHIVE_ATTEMPTS {
        let review =
            CopyReview::new(&input(&prep, false), &prep, &attempts, layout.clone()).unwrap();
        let attempt = Attempt::new(Uuid::now_v7(), &review, &prep, &attempts).unwrap();
        layout
            .attempts
            .push(observed(&attempt, &prep, &[None, None]));
        attempts.push(attempt);
    }
    let review = CopyReview::new(&input(&prep, false), &prep, &attempts, layout.clone()).unwrap();
    assert!(Attempt::new(Uuid::now_v7(), &review, &prep, &attempts).is_err());
    let mut snapshot = ProtocolSnapshot {
        preparation: prep.snapshot.clone(),
        attempts: attempts.iter().map(|a| a.snapshot.clone()).collect(),
        completion: None,
    };
    assert_eq!(
        Protocol::restore(snapshot.clone())
            .unwrap()
            .attempts()
            .len(),
        MAX_ARCHIVE_ATTEMPTS
    );
    snapshot.attempts.push(snapshot.attempts[0].clone());
    assert!(Protocol::restore(snapshot).is_err());
    layout.attempts.pop();
    assert!(CopyReview::new(&input(&prep, false), &prep, &attempts, layout).is_err());
}
#[test]
fn a_new_attempt_preserves_the_partial_attempt_and_completion_records_both() {
    let prep = prepared();
    let a = first(&prep);
    let mut layout = original_layout(&prep);
    layout.attempts.push(observed(&a, &prep, &[Some(3), None]));
    let resumed = CopyReview::new(
        &input(&prep, false),
        &prep,
        std::slice::from_ref(&a),
        layout.clone(),
    )
    .unwrap();
    let b = Attempt::new(Uuid::now_v7(), &resumed, &prep, std::slice::from_ref(&a)).unwrap();
    let attempts = vec![a.clone(), b.clone()];
    layout
        .attempts
        .push(observed(&b, &prep, &[Some(10), Some(10)]));
    let final_review = CopyReview::new(&input(&prep, false), &prep, &attempts, layout).unwrap();
    let complete = Completion::new(Uuid::now_v7(), &final_review, &prep, &attempts).unwrap();
    assert_eq!(complete.snapshot.final_attempt_id, b.snapshot.id);
    assert_eq!(
        complete.snapshot.review.layout.attempts[0].copies[0]
            .object
            .as_ref()
            .unwrap()
            .size,
        "3"
    );
    assert!(
        Attempt::new(Uuid::now_v7(), &final_review, &prep, &attempts).is_err(),
        "complete copies require finalization, not another write"
    );
    let s = ProtocolSnapshot {
        preparation: prep.snapshot.clone(),
        attempts: attempts.iter().map(|a| a.snapshot.clone()).collect(),
        completion: Some(complete.snapshot.clone()),
    };
    assert_eq!(Protocol::restore(s.clone()).unwrap().snapshot(), s);
    let mut stale = s.clone();
    stale.attempts.remove(0);
    assert!(Protocol::restore(stale).is_err());
    let mut stale = s.clone();
    stale.completion.as_mut().unwrap().final_attempt_id = a.snapshot.id;
    assert!(
        Protocol::restore(stale).is_err(),
        "a partial attempt is not the final copy set"
    );
    let mut stale = s;
    stale.attempts[0].id = Uuid::now_v7();
    assert!(Protocol::restore(stale).is_err());
}
#[test]
fn restored_objects_need_a_new_review_and_same_identity_proof_without_rewriting_preparation() {
    let prep = prepared();
    let a = first(&prep);
    let old = prep.snapshot.clone();
    let mut layout = original_layout(&prep);
    layout.directory.device = "2".into();
    layout.directory.inode = "51".into();
    layout.directory.parent_inode = "50".into();
    for (i, s) in layout.sources.iter_mut().enumerate() {
        s.object.as_mut().unwrap().device = "2".into();
        s.object.as_mut().unwrap().inode = (52 + i).to_string();
    }
    layout
        .attempts
        .push(observed(&a, &prep, &[Some(10), Some(10)]));
    for s in &mut layout.sources {
        *s = CopyObservation {
            index: s.index,
            object: None,
            ciphertext_digest: None,
        };
    }
    let new_input = input(&prep, true);
    let review = CopyReview::new(&new_input, &prep, std::slice::from_ref(&a), layout).unwrap();
    let completion =
        Completion::new(Uuid::now_v7(), &review, &prep, std::slice::from_ref(&a)).unwrap();
    assert_ne!(completion.snapshot.review.epoch, prep.snapshot.review.epoch);
    assert_eq!(prep.snapshot, old);
    let mut bad = review.snapshot.clone();
    bad.authorization.user_id = "67890".into();
    assert!(CopyReview::restore(bad, &prep, std::slice::from_ref(&a)).is_err());
    let mut bad = review.snapshot.clone();
    bad.epoch = prep.snapshot.review.epoch;
    assert!(CopyReview::restore(bad, &prep, std::slice::from_ref(&a)).is_err());
}
#[test]
fn exact_attempt_references_private_objects_and_full_copy_digests_are_required() {
    let prep = prepared();
    let a = first(&prep);
    let mut layout = original_layout(&prep);
    layout
        .attempts
        .push(observed(&a, &prep, &[Some(10), Some(10)]));
    let s = CopyReview::new(
        &input(&prep, false),
        &prep,
        std::slice::from_ref(&a),
        layout,
    )
    .unwrap()
    .snapshot
    .clone();
    for bad in [
        "attempt", "hash", "order", "missing", "size", "digest", "owner", "links", "mode", "alias",
        "half",
    ] {
        let mut s = s.clone();
        let copy = &mut s.layout.attempts[0].copies[0];
        match bad {
            "attempt" => s.layout.attempts[0].attempt_id = Uuid::now_v7(),
            "hash" => s.layout.attempts[0].attempt_hash = "a".repeat(64),
            "order" => copy.index = 1,
            "missing" => s.layout.attempts[0].copies.pop().map(|_| ()).unwrap(),
            "size" => copy.object.as_mut().unwrap().size = "11".into(),
            "digest" => copy.ciphertext_digest = Some("f".repeat(64)),
            "owner" => copy.object.as_mut().unwrap().owner = "1001".into(),
            "links" => copy.object.as_mut().unwrap().links = 2,
            "mode" => copy.object.as_mut().unwrap().mode = 0o644,
            "half" => copy.ciphertext_digest = None,
            "alias" => copy.object = s.layout.sources[0].object.clone(),
            _ => unreachable!(),
        }
        assert!(
            CopyReview::restore(s, &prep, std::slice::from_ref(&a)).is_err(),
            "{bad}"
        );
    }
}
#[test]
fn empty_prefix_digest_and_retained_prefix_changes_are_bound_to_confirmation() {
    let prep = prepared();
    let a = first(&prep);
    let mut layout = original_layout(&prep);
    layout
        .attempts
        .push(observed(&a, &prep, &[Some(0), Some(3)]));
    let review = CopyReview::new(
        &input(&prep, false),
        &prep,
        std::slice::from_ref(&a),
        layout,
    )
    .unwrap();
    let mut s = review.snapshot.clone();
    s.layout.attempts[0].copies[0].ciphertext_digest = Some("a".repeat(64));
    assert!(CopyReview::restore(s, &prep, std::slice::from_ref(&a)).is_err());
    for field in ["prefix", "inode", "epoch", "quota"] {
        let mut s = review.snapshot.clone();
        match field {
            "prefix" => s.layout.attempts[0].copies[1].ciphertext_digest = Some("a".repeat(64)),
            "inode" => {
                s.layout.attempts[0].copies[1]
                    .object
                    .as_mut()
                    .unwrap()
                    .inode = "999".into()
            }
            "epoch" => {
                let epoch = Uuid::now_v7();
                s.epoch = epoch;
                s.authorization.epoch = epoch;
            }
            "quota" => s.binding_digest = "f".repeat(64),
            _ => unreachable!(),
        }
        assert_ne!(
            CopyReview::restore(s, &prep, std::slice::from_ref(&a))
                .unwrap()
                .hash()
                .unwrap(),
            review.hash().unwrap(),
            "{field}"
        );
    }
}
#[test]
fn attempt_names_are_derived_from_durable_ids_and_snapshot_deserialization_rejects_extra_fields() {
    let prep = prepared();
    let a = first(&prep);
    let name = a.target_name(0).unwrap();
    assert_eq!(
        name,
        format!(
            "{}.{}.{}.00.archive",
            prep.snapshot.review.account_id, prep.snapshot.id, a.snapshot.id
        )
    );
    assert!(!name.contains('/'));
    assert!(a.target_name(2).is_err());
    let mut extra = serde_json::to_value(a.snapshot()).unwrap();
    extra["path"] = serde_json::json!("../outside");
    assert!(serde_json::from_value::<AttemptSnapshot>(extra).is_err());
    let mut s = a.snapshot.clone();
    s.ordinal = 1;
    assert!(Attempt::restore(s, &prep, &[]).is_err());
}

#[test]
fn catalogue_checks_global_names_ids_open_accounts_and_untrusted_indexes() {
    use crate::recovery_journal::{Catalogue, catalogue::Reference};
    let prep = prepared();
    let a = first(&prep);
    let p = Protocol::restore(ProtocolSnapshot {
        preparation: prep.snapshot.clone(),
        attempts: vec![a.snapshot.clone()],
        completion: None,
    })
    .unwrap();
    let catalogue = Catalogue::new(vec![p.clone()]).unwrap();
    assert_eq!(
        catalogue.reference(&a.target_name(1).unwrap()),
        Some(&Reference::Archive {
            protocol: 0,
            attempt: 0,
            index: 1
        })
    );
    assert_eq!(
        catalogue.account(&Reference::Source {
            protocol: usize::MAX,
            index: 0
        }),
        None
    );
    assert!(Catalogue::new(vec![p.clone(), p.clone()]).is_err());
    assert!(Catalogue::new(vec![p.clone(); 4097]).is_err());
    let mut different = prep.snapshot.clone();
    different.id = Uuid::now_v7();
    let mut same_account = different.clone();
    for (i, s) in same_account
        .review
        .observation
        .sources
        .iter_mut()
        .enumerate()
    {
        s.name = format!("{}.other{i}.tmp", same_account.review.account_id);
    }
    same_account.review_hash = Review::restore(same_account.review.clone())
        .unwrap()
        .hash()
        .unwrap();
    for s in [different, same_account] {
        let other = Protocol::restore(ProtocolSnapshot {
            preparation: s,
            attempts: vec![],
            completion: None,
        })
        .unwrap();
        assert!(Catalogue::new(vec![p.clone(), other]).is_err());
    }
}

#[test]
fn catalogue_extension_preserves_other_accounts_attempts_and_terminal_receipts() {
    use crate::recovery_journal::Catalogue;
    let prep = prepared();
    let a = first(&prep);
    let start = Protocol::restore(ProtocolSnapshot {
        preparation: prep.snapshot.clone(),
        attempts: vec![],
        completion: None,
    })
    .unwrap();
    let mut s = start.snapshot();
    s.attempts.push(a.snapshot.clone());
    let partial = Protocol::restore(s.clone()).unwrap();
    let mut layout = original_layout(&prep);
    layout
        .attempts
        .push(observed(&a, &prep, &[Some(10), Some(10)]));
    let review = CopyReview::new(
        &input(&prep, false),
        &prep,
        std::slice::from_ref(&a),
        layout,
    )
    .unwrap();
    let c = Completion::new(Uuid::now_v7(), &review, &prep, std::slice::from_ref(&a)).unwrap();
    s.completion = Some(c.snapshot.clone());
    let complete = Protocol::restore(s.clone()).unwrap();
    let old = Catalogue::new(vec![start]).unwrap();
    let mid = Catalogue::new(vec![partial]).unwrap();
    let final_catalogue = Catalogue::new(vec![complete.clone()]).unwrap();
    assert!(mid.extends(&old));
    assert!(final_catalogue.extends(&mid));
    assert!(!mid.extends(&final_catalogue));
    let other = prepared();
    let other = Protocol::restore(ProtocolSnapshot {
        preparation: other.snapshot,
        attempts: vec![],
        completion: None,
    })
    .unwrap();
    let both = Catalogue::new(vec![complete, other]).unwrap();
    assert!(both.extends(&final_catalogue));
    assert!(!final_catalogue.extends(&both));
    s.completion.as_mut().unwrap().id = Uuid::now_v7();
    let changed = Catalogue::new(vec![Protocol::restore(s).unwrap()]).unwrap();
    assert!(!changed.extends(&final_catalogue));
}
