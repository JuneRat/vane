//! Expanded formats use the ordinary API against a disposable database and loopback HTTP.
use super::*;
use vane_organizer::{NamingInput, RenamePipeline};

pub(super) async fn setup_formats(fx: &Fixture) -> (Uuid, Uuid, String, Vec<String>) {
    let (_, rule, _, _, _) = setup(fx).await;
    let config = OrganizerRuleConfig {
        folder_pipeline: RenamePipeline {
            input: NamingInput::DirectoryName,
            steps: vec![],
        },
        filename_pipeline: RenamePipeline {
            input: NamingInput::VideoStem,
            steps: vec![RenameStep {
                name: "去尾缀".into(),
                enabled: true,
                operation: RenameOperation::Replace {
                    pattern: "-old$".into(),
                    replacement: "".into(),
                    replace_all: true,
                    require_match: false,
                },
            }],
        },
        ..Default::default()
    };
    assert_eq!(
        admin_call(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/organizer/rules/{rule}"),
            Some(TOKEN),
            Some(json!({"config":config}))
        )
        .await
        .0,
        200
    );
    set_dir(
        &fx.storage,
        "10",
        vec![SimpleEntry {
            id: "50",
            name: "collection".into(),
            is_dir: true,
            size: 0,
            pc: None,
            sha1: None,
        }],
    );
    let subtitle = |id, name: &str| {
        let mut e = hashed(id, name);
        e.size = 128;
        e
    };
    set_dir(
        &fx.storage,
        "50",
        vec![
            hashed("100", "clip-a-old.MKV"),
            subtitle("101", "clip-a-old.chs.srt"),
            hashed("102", "clip-b-old.mp4"),
            subtitle("103", "clip-b-old.en.ass"),
            subtitle("104", "orphan.srt"),
            sfile("105", "readme.txt", 100, "keep"),
        ],
    );
    let (code, preview) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/organizer/rules/{rule}/plan"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(code, 200, "{preview}");
    assert_eq!(preview["items"].as_array().unwrap().len(), 1);
    assert_eq!(preview["items"][0]["files"].as_array().unwrap().len(), 4);
    assert_eq!(preview["execution_block_reasons"], json!({}));
    let selected = preview["execution_supported_item_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(selected.len(), 1);
    (
        rule,
        Uuid::parse_str(preview["run_id"].as_str().unwrap()).unwrap(),
        preview["plan_hash"].as_str().unwrap().into(),
        selected,
    )
}

fn assert_archived(fx: &Fixture) {
    let dirs = fx.storage.dirs.lock().unwrap();
    assert_eq!(dirs["10"].iter().map(|e| e.id).collect::<Vec<_>>(), ["50"]);
    assert_eq!(
        dirs["50"].iter().map(|e| e.id).collect::<Vec<_>>(),
        ["104", "105"]
    );
    let actual = dirs["900"]
        .iter()
        .map(|e| (e.id, e.name.as_str()))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        actual,
        BTreeMap::from([
            ("100", "clip-a.MKV"),
            ("101", "clip-a.chs.srt"),
            ("102", "clip-b.mp4"),
            ("103", "clip-b.en.ass")
        ])
    );
    assert!(dirs["900"].iter().all(|e| e.sha1 == Some("a".repeat(40))));
    assert!(fx.storage.download_calls().is_empty());
}

#[tokio::test]
#[ignore]
async fn organizer_formats_execute_configured_video_extensions_without_a_second_allowlist() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (rule, _, _, _) = setup_formats(&fx).await;
        fx.env.set("VANE_VIDEO_EXTENSIONS", "avi,vanevid");
        fx.app.reload_config().unwrap();
        {
            let mut dirs = fx.storage.dirs.lock().unwrap();
            for entry in dirs.get_mut("50").unwrap() {
                match entry.id {
                    "100" => entry.name = "clip-a-old.AVI".into(),
                    "102" => entry.name = "clip-b-old.VANEVID".into(),
                    _ => {}
                }
            }
        }
        let (code, preview) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/rules/{rule}/plan"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200, "{preview}");
        assert_eq!(preview["execution_block_reasons"], json!({}));
        let selected = preview["execution_supported_item_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(selected.len(), 1);
        let p = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;
        enable_live(&fx, true);
        let id = start_live(
            &fx,
            Uuid::parse_str(preview["run_id"].as_str().unwrap()).unwrap(),
            preview["plan_hash"].as_str().unwrap(),
            selected,
        )
        .await;
        let completed = wait_execution(&fx, id).await;
        assert_eq!(completed.journal.snapshot().status, Status::Completed);
        assert_eq!(p.calls.load(SeqCst), 9);
        {
            let dirs = fx.storage.dirs.lock().unwrap();
            let files = dirs["900"]
                .iter()
                .map(|e| (e.id, e.name.as_str()))
                .collect::<BTreeMap<_, _>>();
            assert_eq!(
                files,
                BTreeMap::from([
                    ("100", "clip-a.AVI"),
                    ("101", "clip-a.chs.srt"),
                    ("102", "clip-b.VANEVID"),
                    ("103", "clip-b.en.ass")
                ])
            );
            assert_eq!(
                dirs["50"].iter().map(|e| e.id).collect::<Vec<_>>(),
                ["104", "105"]
            );
        }
        vane_db::repos::organizer_recovery::verify(&pool)
            .await
            .unwrap();
        assert!(fx.storage.download_calls().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_formats_api_executes_mkv_subtitles_and_multiple_videos_with_audited_completion()
{
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, preview, hash, selected) = setup_formats(&fx).await;
        let p = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;
        let (code, error) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/runs/{preview}/execute"),
            Some(TOKEN),
            Some(json!({"plan_hash":hash,"selected_item_ids":selected})),
        )
        .await;
        assert_eq!(code, 409);
        assert_eq!(error["error"]["code"], "organizer_write_disabled");
        assert_eq!(p.calls.load(SeqCst), 0);
        enable_live(&fx, true); // Only the fixture's loopback provider; no deployed config is used.
        let id = start_live(&fx, preview, &hash, selected).await;
        let result = wait_execution(&fx, id).await;
        assert_eq!(result.journal.snapshot().version, 2);
        assert_eq!(result.journal.snapshot().status, Status::Completed);
        assert_eq!(p.calls.load(SeqCst), 9);
        assert_archived(&fx);
        let audit = journal::audit(&pool, id, -1, 100).await.unwrap();
        assert_eq!(
            audit["checkpoints"].as_array().unwrap().len(),
            (result.revision + 1) as usize
        );
        let loaded = journal::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(loaded.journal.snapshot(), result.journal.snapshot());
        let recovered = vane_db::repos::organizer_recovery::verify(&pool)
            .await
            .unwrap();
        assert_eq!(recovered["organizer_executions"], 1);
        assert_eq!(recovered["organizer_sync_completions"], 1);
        assert_eq!(
            journal::get(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .journal
                .snapshot(),
            result.journal.snapshot()
        );
        let (code, handoff) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/organizer/executions/{id}/sync"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(handoff["captured"], true);
        assert_eq!(handoff["items"].as_array().unwrap().len(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_formats_lost_subtitle_move_and_rename_replies_resume_without_replay() {
    for at in [3, 7] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            let (_, preview, hash, selected) = setup_formats(&fx).await;
            let p = provider(&fx, &wire, Fault::LostReply, at, Arc::new(AtomicBool::new(false)), 0).await;
            enable_live(&fx, true);
            let id = start_live(&fx, preview, &hash, selected).await;
            let result = wait_execution(&fx, id).await;
            assert_eq!(result.journal.snapshot().status, Status::NeedsReview);
            assert_eq!(result.journal.snapshot().steps[at - 1].status, StepStatus::InFlight);
            assert!(matches!(&result.journal.commands()[at - 1], ExecutionCommand::MoveFile { file_id, .. } | ExecutionCommand::RenameFile { file_id, .. } if file_id == "101"));
            assert_eq!(p.calls.load(SeqCst), at);
            vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();
            assert_eq!(journal::get(&pool, id).await.unwrap().unwrap().journal.snapshot(), result.journal.snapshot());
            let (code, handoff) = admin_call(fx.app.clone(), "GET", &format!("/api/v1/organizer/executions/{id}/sync"), Some(TOKEN), None).await;
            assert_eq!(code, 200);
            assert_eq!(handoff["captured"], false);
            assert_eq!(admin_call(fx.app.clone(), "POST", &format!("/api/v1/organizer/executions/{id}/resume"), Some(TOKEN), Some(json!({}))).await.0, 202);
            assert_eq!(wait_execution(&fx, id).await.journal.snapshot().status, Status::Completed);
            assert_eq!(p.calls.load(SeqCst), 9);
            assert_archived(&fx);
            fx.app.shutdown(Duration::from_secs(1)).await;
        }).await;
    }
}

#[tokio::test]
#[ignore]
async fn organizer_formats_legacy_journal_resumes_with_unchanged_version_and_audit() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, _, preview, hash, selected) = setup(&fx).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let p = provider(&fx, &wire, Fault::LostReply, 2, cancel.clone(), 0).await;
        let stored = prepare_offline(&fx.app, preview, &hash, selected).await.unwrap();
        let id = execution_id(&stored);
        // Seed an RC8 initial row and its matching initial audit, before any write.
        let mut snapshot = stored.journal.snapshot().clone();
        snapshot.version = 1;
        let legacy = ExecutionJournal::restore(&stored.plan, snapshot).unwrap();
        assert_eq!(legacy.commands(), stored.journal.commands());
        let state = serde_json::to_value(legacy.snapshot()).unwrap();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE organizer_executions SET state_hash=$2,state_json=$3 WHERE id=$1")
            .bind(id).bind(legacy.hash().unwrap()).bind(&state).execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE organizer_execution_checkpoints SET state_hash=$2,detail_json=$3 WHERE execution_id=$1 AND revision=0")
            .bind(id).bind(legacy.hash().unwrap()).bind(&state).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();
        let stopped = resume_offline(&fx.app, id, cancel.clone()).await.unwrap();
        assert_eq!(stopped.journal.snapshot().status, Status::NeedsReview);
        assert_eq!(stopped.journal.snapshot().version, 1);
        assert_eq!(p.calls.load(SeqCst), 2);
        vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();
        let finished = resume_offline(&fx.app, id, cancel).await.unwrap();
        assert_eq!(finished.journal.snapshot().status, Status::Completed);
        assert_eq!(finished.journal.snapshot().version, 1);
        assert_eq!(finished.journal.commands(), legacy.commands());
        assert_eq!(p.calls.load(SeqCst), 6);
        let recovered = vane_db::repos::organizer_recovery::verify(&pool).await.unwrap();
        assert_eq!(recovered["organizer_sync_completions"], 1);
        let audit = journal::audit(&pool, id, -1, 100).await.unwrap();
        assert_eq!(audit["checkpoints"].as_array().unwrap().len(), (finished.revision + 1) as usize);
        assert_eq!(journal::get(&pool, id).await.unwrap().unwrap().journal.snapshot(), finished.journal.snapshot());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_formats_cancel_between_video_and_subtitle_preserves_original_execution() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, preview, hash, selected) = setup_formats(&fx).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let p = provider(&fx, &wire, Fault::None, 0, cancel.clone(), 3).await;
        let stored = prepare_offline(&fx.app, preview, &hash, selected)
            .await
            .unwrap();
        let id = execution_id(&stored);
        let paused = resume_offline(&fx.app, id, cancel.clone()).await.unwrap();
        assert_eq!(paused.journal.snapshot().status, Status::Cancelled);
        assert_eq!(
            paused.journal.snapshot().steps[2].status,
            StepStatus::Verified
        );
        assert_eq!(p.calls.load(SeqCst), 3);
        assert!(
            fx.storage.dirs.lock().unwrap()["50"]
                .iter()
                .any(|e| e.id == "102")
        );
        cancel.store(false, SeqCst);
        let result = resume_offline(&fx.app, id, cancel).await.unwrap();
        assert_eq!(result.journal.snapshot().status, Status::Completed);
        assert_eq!(execution_id(&result), id);
        assert_eq!(p.calls.load(SeqCst), 9);
        assert_archived(&fx);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_formats_changed_subtitle_content_or_automatic_name_stops_without_replay() {
    for fault in [Fault::ContentChanged, Fault::AutomaticName] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            let (_, preview, hash, selected) = setup_formats(&fx).await;
            let cancel = Arc::new(AtomicBool::new(false));
            let p = provider(&fx, &wire, fault, 3, cancel.clone(), 0).await;
            let stored = prepare_offline(&fx.app, preview, &hash, selected)
                .await
                .unwrap();
            let id = execution_id(&stored);
            for _ in 0..2 {
                let result = resume_offline(&fx.app, id, cancel.clone()).await.unwrap();
                assert_eq!(result.journal.snapshot().status, Status::NeedsReview);
                assert_eq!(p.calls.load(SeqCst), 3);
            }
            assert!(
                fx.storage.dirs.lock().unwrap()["50"]
                    .iter()
                    .any(|e| e.id == "103")
            );
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn organizer_formats_missing_subtitle_identity_reports_why_and_rejects_before_writes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (rule, _, _, _) = setup_formats(&fx).await;
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .get_mut("50")
            .unwrap()
            .iter_mut()
            .find(|e| e.id == "101")
            .unwrap()
            .sha1 = None;
        let (code, preview) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/rules/{rule}/plan"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(preview["items"][0]["status"], "READY");
        let selected = preview["items"][0]["item_id"].as_str().unwrap();
        assert_eq!(preview["execution_supported_item_ids"], json!([]));
        assert_eq!(
            preview["execution_block_reasons"][selected],
            "MISSING_FILE_IDENTITY"
        );
        let p = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;
        enable_live(&fx, true);
        let run = preview["run_id"].as_str().unwrap();
        let (code, _) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/runs/{run}/execute"),
            Some(TOKEN),
            Some(json!({"plan_hash":preview["plan_hash"],"selected_item_ids":[selected]})),
        )
        .await;
        assert_eq!(code, 400);
        assert_eq!(p.calls.load(SeqCst), 0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
