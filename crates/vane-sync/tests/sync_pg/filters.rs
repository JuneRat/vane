use super::*;
use vane_core::enums::SyncRunMode;
use vane_library::{
    entity::SyncTaskParams,
    sync_options::{SyncOptions, SyncOptionsParams},
};

pub(super) fn configured(t: &SyncTask, options: SyncOptionsParams) -> SyncTask {
    SyncTask::rehydrate(SyncTaskParams {
        id: t.id(),
        name: t.name().into(),
        account_id: t.account_id(),
        remote_root_id: t.remote_root_id().clone(),
        remote_root_path: t.remote_root_path().clone(),
        local_root: t.local_root().clone(),
        delete_budget: t.delete_budget(),
        soft_delete_scans: t.soft_delete_scans(),
        path_policy: t.path_policy(),
        fsync_files: t.fsync_files(),
        sync_options: SyncOptions::new(options).unwrap(),
        cron_expr: None,
        incremental_cron_expr: t.incremental_cron_expr().map(str::to_owned),
        enabled: t.enabled(),
    })
    .unwrap()
}

#[tokio::test]
#[ignore]
async fn task_filters_protect_existing_files_and_skip_excluded_subtrees() {
    let Some((_, _, t, driver, fetcher, engine, dir)) = setup().await else {
        return;
    };
    let nfo = b"<movie>cloud</movie>".to_vec();
    driver.root(vec![
        subdir("1", "Extras"),
        file("100", "Movie.mkv", 700 * MB, "movie", None),
        file(
            "101",
            "Movie.nfo",
            nfo.len() as u64,
            "nfo",
            Some(&sha1_hex(&nfo)),
        ),
    ]);
    driver.set(
        "1",
        DirSpec::new(vec![file("102", "Bonus.mkv", 700 * MB, "bonus", None)]),
    );
    fetcher.put("nfo", nfo.clone());
    run(&engine, &t).await;
    let paths = ["Movie.strm", "Movie.nfo", "Extras/Bonus.strm"];
    let before: Vec<_> = paths.iter().map(|p| read(&dir.path().join(p))).collect();
    let t = configured(
        &t,
        SyncOptionsParams {
            exclude_dirs: vec!["extras".into()],
            min_video_bytes: 800 * MB,
            download_nfo: false,
            ..Default::default()
        },
    );
    sync_tasks::update(&engine.pool, &t).await.unwrap();
    assert_eq!(
        sync_tasks::get(&engine.pool, t.id())
            .await
            .unwrap()
            .unwrap()
            .sync_options(),
        t.sync_options()
    );
    driver.root(vec![subdir("1", "Extras")]);
    driver.clear_calls();
    for _ in 0..3 {
        assert_eq!(run(&engine, &t).await.status, SyncRunStatus::Completed);
    }
    assert!(driver.calls().iter().all(|(id, _)| *id == "0"));
    for (path, bytes) in paths.iter().zip(before) {
        assert_eq!(read(&dir.path().join(path)), bytes);
    }
    for row in rows(&engine.pool, t.id()).await {
        assert_eq!(row.status(), FileStatus::Active);
        assert_eq!(row.missing_scans(), 0);
    }
}

#[tokio::test]
#[ignore]
async fn all_sync_modes_apply_task_threshold_and_metadata_rules() {
    for mode in [
        SyncRunMode::Full,
        SyncRunMode::Incremental,
        SyncRunMode::PathTrigger,
        SyncRunMode::Event,
    ] {
        let Some((_, _, original, driver, _, engine, dir)) = setup().await else {
            return;
        };
        let t = configured(
            &original,
            SyncOptionsParams {
                exclude_dirs: vec!["Extras".into()],
                exclude_files: vec!["*预告片*".into()],
                min_video_bytes: 1,
                download_nfo: false,
                download_subtitles: false,
                download_images: false,
            },
        );
        sync_tasks::update(&engine.pool, &t).await.unwrap();
        driver.root(vec![subdir("1", "Main"), subdir("2", "Extras")]);
        let files = vec![
            file("100", "Short.mkv", 5 * MB, "short", None),
            file("101", "预告片.mkv", 700 * MB, "trailer", None),
            file("102", "Short.nfo", 100, "nfo", None),
            file("103", "Short.srt", 100, "srt", None),
            file("104", "Poster.jpg", 100, "poster", None),
        ];
        driver.set("1", DirSpec::new(files.clone()));
        driver.set(
            "2",
            DirSpec::new(vec![file("105", "Bonus.mkv", 700 * MB, "bonus", None)]),
        );
        driver.set_ancestors(vec![
            ("1", vec![("0", ""), ("1", "Main")]),
            ("2", vec![("0", ""), ("2", "Extras")]),
        ]);
        let mut flat = Vec::new();
        for entry in files {
            flat.push(FlatEntry::video(
                entry.id,
                "1",
                &entry.name,
                entry.size,
                entry.pc.unwrap(),
                OffsetDateTime::now_utc().unix_timestamp(),
            ));
        }
        flat.push(FlatEntry::video(
            "105",
            "2",
            "Bonus.mkv",
            700 * MB,
            "bonus",
            OffsetDateTime::now_utc().unix_timestamp(),
        ));
        driver.set_flat(FlatSpec {
            entries: flat,
            ..Default::default()
        });
        let engine = Arc::new(engine);
        let outcome = match mode {
            SyncRunMode::Full => {
                engine
                    .run_scoped_full(t.id(), "", RunOptions::default())
                    .await
            }
            SyncRunMode::Incremental => {
                engine
                    .run_task(
                        t.id(),
                        RunOptions {
                            mode,
                            ..Default::default()
                        },
                    )
                    .await
            }
            SyncRunMode::PathTrigger => {
                engine
                    .run_legacy_path_fixture(t.id(), "Main", RunOptions::default())
                    .await
            }
            SyncRunMode::Event => {
                engine
                    .reserve_single_event(
                        t.id(),
                        vane_sync::events::EventRequest {
                            directory_id: "1".into(),
                            recursive: true,
                        },
                    )
                    .await
                    .unwrap()
                    .run()
                    .await
            }
            _ => unreachable!(),
        }
        .unwrap();
        assert_eq!(
            outcome.report().status,
            SyncRunStatus::Completed,
            "{mode}: {outcome:?}"
        );
        assert!(dir.path().join("Main/Short.strm").exists(), "{mode}");
        assert_eq!(rows(&engine.pool, t.id()).await.len(), 1, "{mode}");
        assert!(driver.download_calls.lock().unwrap().is_empty(), "{mode}");
    }
}

#[tokio::test]
#[ignore]
async fn excluded_crash_intents_resume_only_after_policy_reincludes_them() {
    let Some((_, _, original, driver, _, engine, dir)) = setup().await else {
        return;
    };
    fs::write(
        dir.path().join("Writing.strm"),
        strm_url("writing", "mkv").as_bytes(),
    )
    .unwrap();
    fs::write(
        dir.path().join("Moved.strm"),
        strm_url("moving", "mkv").as_bytes(),
    )
    .unwrap();
    let writing = insert_intent(
        &engine.pool,
        &original,
        "801",
        "Writing.mkv",
        FileCategory::Video,
        Some("writing"),
        FileStatus::Writing,
        Some("Writing.strm"),
        None,
    )
    .await;
    let moving = insert_intent(
        &engine.pool,
        &original,
        "802",
        "Moving.mkv",
        FileCategory::Video,
        Some("moving"),
        FileStatus::Moving,
        Some("Moving.strm"),
        Some("Moved.strm"),
    )
    .await;
    let excluded = configured(
        &original,
        SyncOptionsParams {
            min_video_bytes: 200 * MB,
            ..Default::default()
        },
    );
    sync_tasks::update(&engine.pool, &excluded).await.unwrap();
    driver.root(vec![]);
    for _ in 0..3 {
        let report = run(&engine, &excluded).await;
        assert_eq!(report.stats.intents_converged, 0);
        for expected in [&writing, &moving] {
            let current = media_files::get(&engine.pool, expected.id())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(current.status(), expected.status());
            assert_eq!(current.row_version(), expected.row_version());
            assert_eq!(
                current.pending_target_path(),
                expected.pending_target_path()
            );
            assert_eq!(current.missing_scans(), 0);
        }
    }
    sync_tasks::update(&engine.pool, &original).await.unwrap();
    let report = run(&engine, &original).await;
    assert_eq!(report.stats.intents_converged, 2);
    for (expected, path) in [(&writing, "Writing.strm"), (&moving, "Moved.strm")] {
        let current = media_files::get(&engine.pool, expected.id())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(current.status(), FileStatus::Active);
        assert_eq!(current.local_rel_path(), Some(path));
        assert_eq!(current.pending_target_path(), None);
        assert_eq!(
            read(&dir.path().join(path)),
            strm_url(expected.play_key().unwrap().as_str(), "mkv").as_bytes()
        );
    }
}
