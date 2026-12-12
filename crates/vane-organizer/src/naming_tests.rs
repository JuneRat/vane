use super::*;
use std::collections::BTreeMap;
fn profile() -> NamingProfile {
    NamingProfile {
        name: "code".into(),
        instructions: "extract".into(),
        fields: vec!["code".into()],
        required_fields: vec!["code".into()],
        folder_template: "{code}".into(),
        filename_template: "{code}".into(),
        folder_pattern: Some("^[A-Z]+-[0-9]+$".into()),
        filename_pattern: None,
    }
}
fn entries() -> Vec<InputEntry> {
    vec![InputEntry {
        file_id: "101".into(),
        parent_id: "99".into(),
        name: "site_abc123.mp4".into(),
        relative_path: "site_abc123.mp4".into(),
        is_dir: false,
        size_bytes: "104857600".into(),
        sha1: Some("a".repeat(40)),
        mtime: None,
    }]
}
fn plan() -> OrganizerPlan {
    OrganizerEngine::new(OrganizerRuleConfig {
        naming_profile: Some(profile()),
        ai_fallback_enabled: true,
        ..Default::default()
    })
    .unwrap()
    .plan(entries(), vec![], None)
    .unwrap()
}
fn ai() -> NamingCandidate {
    NamingCandidate {
        file_id: "101".into(),
        folder_name: "ABC-123".into(),
        file_stem: "ABC-123".into(),
        origin: NamingOrigin::Ai,
        fields: BTreeMap::from([(
            "code".into(),
            NamingField {
                value: "ABC-123".into(),
                evidence: Some(NamingEvidence {
                    source_id: "101".into(),
                    quote: "abc123".into(),
                }),
            },
        )]),
        model: Some("fixture".into()),
        prompt_hash: Some("a".repeat(64)),
    }
}
fn manual(id: &str, folder: &str, name: &str) -> NamingCandidate {
    NamingCandidate {
        file_id: id.into(),
        folder_name: folder.into(),
        file_stem: name.into(),
        origin: NamingOrigin::Manual,
        fields: Default::default(),
        model: None,
        prompt_hash: None,
    }
}
#[test]
fn naming_ai_freezes_evidence_and_restores_without_provider() {
    let original = plan();
    assert_eq!(original.items()[0].status(), ItemStatus::SkipUnmatched);
    let next = original.with_naming_candidates(vec![ai()]).unwrap();
    assert_eq!(next.items()[0].status(), ItemStatus::Ready);
    assert_eq!(next.items()[0].files()[0].target_name(), "ABC-123.mp4");
    let restored = OrganizerPlan::restore(next.snapshot().clone(), next.hash()).unwrap();
    assert_eq!(restored.hash(), next.hash());
    let mut tampered = next.snapshot().clone();
    tampered.naming_candidates[0].file_stem = "ABC-124".into();
    assert!(OrganizerPlan::restore(tampered, next.hash()).is_err());
}
#[test]
fn naming_rejects_invented_fields_duplicate_ids_and_unknown_sources() {
    let p = plan();
    let mut c = ai();
    c.fields.get_mut("code").unwrap().value = "ABC-124".into();
    assert!(p.with_naming_candidates(vec![c]).is_err());
    assert!(p.with_naming_candidates(vec![ai(), ai()]).is_err());
    let mut c = ai();
    c.file_id = "999".into();
    assert!(p.with_naming_candidates(vec![c]).is_err());
    let mut c = ai();
    c.fields
        .get_mut("code")
        .unwrap()
        .evidence
        .as_mut()
        .unwrap()
        .source_id = "999".into();
    assert!(p.with_naming_candidates(vec![c]).is_err());
}
#[test]
fn naming_rejects_cross_group_evidence_even_when_name_contains_quote() {
    let mut rows = entries();
    let mut other = rows[0].clone();
    other.file_id = "102".into();
    other.relative_path = "other_abc123.mkv".into();
    other.name = other.relative_path.clone();
    rows.push(other);
    let p = OrganizerEngine::new(OrganizerRuleConfig {
        naming_profile: Some(profile()),
        ..Default::default()
    })
    .unwrap()
    .plan(rows, vec![], None)
    .unwrap();
    let mut c = ai();
    c.fields
        .get_mut("code")
        .unwrap()
        .evidence
        .as_mut()
        .unwrap()
        .source_id = "102".into();
    assert!(p.with_naming_candidates(vec![c.clone()]).is_err());
    let mut snapshot = p.snapshot().clone();
    snapshot.naming_candidates.push(c);
    assert!(
        OrganizerEngine::new(snapshot.config.clone())
            .unwrap()
            .plan_with_candidates(
                snapshot.entries,
                snapshot.existing_target_names,
                None,
                snapshot.naming_candidates,
                Default::default()
            )
            .is_err()
    );
}
#[test]
fn naming_profile_checks_result_without_requiring_changed_name() {
    let mut rows = entries();
    rows[0].name = "ABC-123.mp4".into();
    rows[0].relative_path = rows[0].name.clone();
    let e = OrganizerEngine::new(OrganizerRuleConfig {
        naming_profile: Some(profile()),
        ..Default::default()
    })
    .unwrap();
    let p = e.plan(rows, vec![], None).unwrap();
    assert_eq!(p.items()[0].status(), ItemStatus::Ready);
    let mut cfg = e.config().clone();
    cfg.naming_profile.as_mut().unwrap().folder_pattern = Some("^XYZ-".into());
    let p = OrganizerEngine::new(cfg)
        .unwrap()
        .plan(p.snapshot().entries.clone(), vec![], None)
        .unwrap();
    assert_eq!(p.items()[0].status(), ItemStatus::SkipNamingRequired);
}
#[test]
fn naming_manual_preserves_exact_subtitle_mapping_and_extension() {
    let mut rows = entries();
    let mut subtitle = rows[0].clone();
    subtitle.file_id = "102".into();
    subtitle.name = "site_abc123.chs.srt".into();
    subtitle.relative_path = subtitle.name.clone();
    subtitle.size_bytes = "100".into();
    rows.push(subtitle);
    let mut orphan = rows[1].clone();
    orphan.file_id = "103".into();
    orphan.name = "site_abc123_other.srt".into();
    orphan.relative_path = orphan.name.clone();
    rows.push(orphan);
    let p = OrganizerEngine::new(Default::default())
        .unwrap()
        .plan(rows, vec![], None)
        .unwrap()
        .with_naming_candidates(vec![manual("101", "影片", "影片")])
        .unwrap();
    assert_eq!(
        p.items()[0]
            .files()
            .iter()
            .map(|f| f.target_name())
            .collect::<Vec<_>>(),
        vec!["影片.mp4", "影片.chs.srt"]
    );
    assert!(p.items()[0].cleanup().is_empty());
}
#[test]
fn naming_group_requires_all_members_and_rechecks_collisions() {
    let mut root = entries()[0].clone();
    root.file_id = "100".into();
    root.is_dir = true;
    root.name = "downloads".into();
    root.relative_path = "downloads".into();
    root.size_bytes = "0".into();
    let mut a = entries()[0].clone();
    a.parent_id = "100".into();
    a.relative_path = "downloads/site_abc123.mp4".into();
    let mut b = a.clone();
    b.file_id = "102".into();
    b.name = "another.MKV".into();
    b.relative_path = "downloads/another.MKV".into();
    let p = OrganizerEngine::new(Default::default())
        .unwrap()
        .plan(vec![root, a, b], vec![], None)
        .unwrap();
    let p = p
        .with_naming_candidates(vec![manual("101", "影片", "影片-CD1")])
        .unwrap();
    assert_ne!(p.items()[0].status(), ItemStatus::Ready);
    let p = p
        .with_naming_candidates(vec![manual("102", "影片", "影片-CD2")])
        .unwrap();
    assert_eq!(p.items()[0].status(), ItemStatus::Ready);
    assert_eq!(
        p.items()[0]
            .files()
            .iter()
            .find(|f| f.source().file_id == "102")
            .unwrap()
            .target_name(),
        "影片-CD2.MKV"
    );
    let p = p
        .with_naming_candidates(vec![manual("102", "影片", "影片-CD1")])
        .unwrap();
    assert_eq!(p.items()[0].status(), ItemStatus::SkipFilenameConflict);
}
#[test]
fn naming_custom_numeric_profiles_and_template_validation() {
    let mut p = profile();
    p.fields = vec!["title".into()];
    p.required_fields = vec!["title".into()];
    p.folder_template = "{title}".into();
    p.filename_template = "{title}".into();
    p.folder_pattern = None;
    assert_eq!(
        p.render(&BTreeMap::from([("title".into(), "1917".into())]))
            .unwrap(),
        ("1917".into(), "1917".into())
    );
    p.folder_template = "{missing}".into();
    assert!(
        OrganizerEngine::new(OrganizerRuleConfig {
            naming_profile: Some(p),
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        OrganizerEngine::new(OrganizerRuleConfig {
            ai_fallback_enabled: true,
            ..Default::default()
        })
        .is_err()
    );
}

#[test]
fn corrected_group_clears_old_ai_issue_and_keeps_restore_deterministic() {
    let s = plan().snapshot().clone();
    let p = OrganizerEngine::new(s.config)
        .unwrap()
        .plan_with_candidates(
            s.entries,
            s.existing_target_names,
            s.binding,
            s.naming_candidates,
            BTreeMap::from([("101".into(), "unknown".into())]),
        )
        .unwrap();
    let next = p
        .with_naming_candidates(vec![manual("101", "ABC-123", "ABC-123")])
        .unwrap();
    assert!(next.snapshot().naming_issues.is_empty());
    assert_eq!(
        OrganizerPlan::restore(next.snapshot().clone(), next.hash())
            .unwrap()
            .hash(),
        next.hash()
    );
}

#[test]
fn naming_issue_http_status_is_validated_and_bound_to_the_plan_hash() {
    let s = plan().snapshot().clone();
    let engine = OrganizerEngine::new(s.config).unwrap();
    let issue = NamingIssue::from("provider_bad_request").with_http_status(400);
    let p = engine
        .plan_with_candidates(
            s.entries.clone(),
            vec![],
            None,
            vec![],
            BTreeMap::from([("101".into(), issue)]),
        )
        .unwrap();
    assert_eq!(
        OrganizerPlan::restore(p.snapshot().clone(), p.hash())
            .unwrap()
            .hash(),
        p.hash()
    );
    let mut altered = p.snapshot().clone();
    altered.naming_issues.get_mut("101").unwrap().http_status = Some(401);
    assert!(OrganizerPlan::restore(altered, p.hash()).is_err());
    for issue in [
        NamingIssue::from("provider_bad_request").with_http_status(600),
        NamingIssue::from("PRIVATE raw upstream error"),
    ] {
        assert!(
            engine
                .plan_with_candidates(
                    s.entries.clone(),
                    vec![],
                    None,
                    vec![],
                    BTreeMap::from([("101".into(), issue)])
                )
                .is_err()
        );
    }
}
