use super::*;

#[tokio::test]
#[ignore]
async fn unchanged_metadata_rebuilds_missing_and_preserves_foreign_targets() {
    for target in ["missing", "foreign", "directory", "owned"] {
        let Some((_, _, task, driver, fetcher, engine, dir)) = setup().await else {
            return;
        };
        driver.root(tree_movies());
        driver.set(
            "1",
            movies(vec![file(
                "101",
                "Movie.nfo",
                3,
                "metakey",
                Some(&sha1_hex(b"old")),
            )]),
        );
        fetcher.put("metakey", b"old".to_vec());
        run(&engine, &task).await;
        let old = row_by_file_id(&engine.pool, task.id(), "101")
            .await
            .unwrap();
        let local = dir.path().join(old.local_rel_path().unwrap());
        match target {
            "missing" => fs::remove_file(&local).unwrap(),
            "foreign" => fs::write(&local, b"bad").unwrap(),
            "directory" => {
                fs::remove_file(&local).unwrap();
                fs::create_dir(&local).unwrap();
            }
            _ => {}
        }
        let downloads = driver.download_calls.lock().unwrap().len();
        let result = run(&engine, &task).await;
        let held = row_by_file_id(&engine.pool, task.id(), "101")
            .await
            .unwrap();
        assert_eq!(held.id(), old.id());
        assert_eq!(held.local_rel_path(), old.local_rel_path());
        assert_eq!(held.sha1(), old.sha1());
        assert_eq!(result.stats.rewritten + result.stats.updated, 0);
        assert_eq!(
            driver.download_calls.lock().unwrap().len() - downloads,
            usize::from(target == "missing")
        );
        if target == "directory" {
            assert!(local.is_dir());
            assert_eq!(fs::read_dir(&local).unwrap().count(), 0);
        } else {
            assert_eq!(
                read(&local),
                if target == "foreign" { b"bad" } else { b"old" }
            );
        }
    }
}

#[tokio::test]
#[ignore]
async fn changed_classification_retains_identity_path_and_bytes() {
    for (old_name, new_name, old_bytes, old_size, new_size) in [
        ("Movie.mkv", "Movie.nfo", None, 1_500 * MB, 3),
        (
            "Movie.nfo",
            "Movie.mkv",
            Some(b"old".to_vec()),
            3,
            1_500 * MB,
        ),
    ] {
        let Some((_, _, task, driver, fetcher, engine, dir)) = setup().await else {
            return;
        };
        driver.root(tree_movies());
        let hash = old_bytes.as_deref().map(sha1_hex);
        driver.set(
            "1",
            movies(vec![file(
                "101",
                old_name,
                old_size,
                "oldkey",
                hash.as_deref(),
            )]),
        );
        if let Some(bytes) = old_bytes {
            fetcher.put("oldkey", bytes);
        }
        run(&engine, &task).await;
        let old = row_by_file_id(&engine.pool, task.id(), "101")
            .await
            .unwrap();
        let local = dir.path().join(old.local_rel_path().unwrap());
        let bytes = read(&local);
        driver.set(
            "1",
            movies(vec![file("101", new_name, new_size, "newkey", None)]),
        );
        let result = run(&engine, &task).await;
        assert_eq!(result.stats.fs_errors, 1);
        assert_eq!(
            result.stats.updated + result.stats.moved + result.stats.rewritten,
            0
        );
        let held = row_by_file_id(&engine.pool, task.id(), "101")
            .await
            .unwrap();
        assert_eq!(held.id(), old.id());
        assert_eq!(held.category(), old.category());
        assert_eq!(held.remote_rel_path(), old.remote_rel_path());
        assert_eq!(held.local_rel_path(), old.local_rel_path());
        assert_eq!(held.play_key(), old.play_key());
        assert_eq!(held.last_seen_run_seq(), result.run_seq);
        assert_eq!(read(&local), bytes);
        assert_eq!(fs::read_dir(dir.path().join("Movies")).unwrap().count(), 1);
    }
}

#[tokio::test]
#[ignore]
async fn same_length_wrong_hash_cannot_create_or_replace_metadata() {
    for existing in [false, true] {
        let Some((_, _, task, driver, fetcher, engine, dir)) = setup().await else {
            return;
        };
        driver.root(tree_movies());
        if existing {
            driver.set(
                "1",
                movies(vec![file(
                    "101",
                    "Movie.nfo",
                    3,
                    "oldkey",
                    Some(&sha1_hex(b"old")),
                )]),
            );
            fetcher.put("oldkey", b"old".to_vec());
            run(&engine, &task).await;
        }
        let old = row_by_file_id(&engine.pool, task.id(), "101").await;
        driver.set(
            "1",
            movies(vec![file(
                "101",
                "Movie.nfo",
                3,
                "newkey",
                Some(&sha1_hex(b"new")),
            )]),
        );
        fetcher.put("newkey", b"bad".to_vec());
        let result = run(&engine, &task).await;
        assert_eq!(result.stats.download_failures, 1);
        assert_eq!(
            result.stats.created + result.stats.rewritten + result.stats.updated,
            0
        );
        let local = dir.path().join("Movies/Movie.nfo");
        let held = row_by_file_id(&engine.pool, task.id(), "101")
            .await
            .unwrap();
        if let Some(old) = old {
            assert_eq!(read(&local), b"old");
            assert_eq!(held.sha1(), old.sha1());
            assert_eq!(held.play_key(), old.play_key());
        } else {
            assert!(!local.exists());
            assert_eq!(held.status(), FileStatus::Writing);
        }
        fetcher.objects.lock().unwrap().clear();
        fetcher.put("newkey", b"new".to_vec());
        let retry = run(&engine, &task).await;
        assert_eq!(retry.stats.download_failures + retry.stats.fs_errors, 0);
        assert_eq!(read(&local), b"new");
    }
}

#[tokio::test]
#[ignore]
async fn writing_old_content_settles_then_applies_current_facts() {
    for metadata in [false, true] {
        let Some((_, _, task, driver, fetcher, engine, dir)) = setup().await else {
            return;
        };
        let (name, size, hash) = if metadata {
            ("Movie.nfo", 3, Some(sha1_hex(b"old")))
        } else {
            ("Movie.mkv", 1_500 * MB, None)
        };
        driver.root(tree_movies());
        driver.set(
            "1",
            movies(vec![file("101", name, size, "oldkey", hash.as_deref())]),
        );
        fetcher.put("oldkey", b"old".to_vec());
        run(&engine, &task).await;
        let old = row_by_file_id(&engine.pool, task.id(), "101")
            .await
            .unwrap();
        media_files::transition(
            &engine.pool,
            old.id(),
            old.row_version(),
            &media_files::Transition {
                status: FileStatus::Writing,
                local_rel_path: old.local_rel_path().map(str::to_owned),
                pending_target_path: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
        let new_hash = metadata.then(|| sha1_hex(b"new"));
        driver.set(
            "1",
            movies(vec![file("101", name, size, "newkey", new_hash.as_deref())]),
        );
        fetcher.put("newkey", b"new".to_vec());
        let result = run(&engine, &task).await;
        assert_eq!(result.stats.intents_converged, 1);
        assert_eq!(result.stats.fs_errors + result.stats.conflicts_create, 0);
        assert_eq!(result.stats.rewritten, 1);
        assert_eq!(result.stats.updated, 1);
        let held = row_by_file_id(&engine.pool, task.id(), "101")
            .await
            .unwrap();
        assert_eq!(held.id(), old.id());
        assert_eq!(held.status(), FileStatus::Active);
        assert_eq!(held.play_key().unwrap().as_str(), "newkey");
        let actual = read(&dir.path().join(held.local_rel_path().unwrap()));
        if metadata {
            assert_eq!(actual, b"new");
        } else {
            assert!(String::from_utf8(actual).unwrap().contains("newkey"));
        }
    }
}

#[tokio::test]
#[ignore]
async fn rejected_fact_cas_records_incomplete_and_preserves_retry_signal() {
    let Some((_, _, task, driver, _, engine, dir)) = setup().await else {
        return;
    };
    driver.root(tree_movies());
    driver.set(
        "1",
        movies(vec![file("101", "Movie.mkv", 1_500 * MB, "oldkey", None)]),
    );
    run(&engine, &task).await;
    let old = row_by_file_id(&engine.pool, task.id(), "101")
        .await
        .unwrap();
    // Deterministic storage fault at the post-content CAS, scoped to this fixture row.
    let sql = format!(
        "CREATE FUNCTION reject_materialization_fact_cas() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF OLD.id = '{}'::uuid THEN RETURN NULL; END IF; RETURN NEW; END $$",
        old.id().as_uuid()
    );
    sqlx::query(&sql).execute(&engine.pool).await.unwrap();
    sqlx::query("CREATE TRIGGER reject_materialization_fact_cas BEFORE UPDATE OF play_key ON media_files FOR EACH ROW EXECUTE FUNCTION reject_materialization_fact_cas()")
        .execute(&engine.pool).await.unwrap();
    driver.set(
        "1",
        movies(vec![file("101", "Movie.mkv", 1_600 * MB, "newkey", None)]),
    );
    let result = run(&engine, &task).await;
    sqlx::query("DROP TRIGGER reject_materialization_fact_cas ON media_files")
        .execute(&engine.pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION reject_materialization_fact_cas()")
        .execute(&engine.pool)
        .await
        .unwrap();
    assert_eq!(result.stats.fs_errors, 1);
    assert_eq!(result.stats.updated, 0);
    assert_eq!(result.stats.rewritten, 1);
    let held = row_by_file_id(&engine.pool, task.id(), "101")
        .await
        .unwrap();
    assert_eq!(held.play_key(), old.play_key());
    assert_eq!(held.size_bytes(), old.size_bytes());
    assert!(
        String::from_utf8(read(&dir.path().join(held.local_rel_path().unwrap())))
            .unwrap()
            .contains("newkey")
    );
    let retry = run(&engine, &task).await;
    assert_eq!(retry.stats.fs_errors, 0);
    assert_eq!(retry.stats.updated, 1);
    assert_eq!(
        row_by_file_id(&engine.pool, task.id(), "101")
            .await
            .unwrap()
            .play_key()
            .unwrap()
            .as_str(),
        "newkey"
    );
}
