//! Actual paired PG/data restore plus a reconstructed media root and local intents.
use super::paired_backup::{business, command, files, success};
use super::*;
use std::{os::unix::fs::MetadataExt, path::Path};
use vane_db::repos::{
    credential_recovery_authorizations as proofs, library_intent_recovery as intents, media_files,
};
use vane_library::enums::{FileCategory, FileStatus};

async fn credential(
    fx: &Fixture,
    account: AccountId,
    phase: &str,
    body: Option<serde_json::Value>,
) -> serde_json::Value {
    let (status, result) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/recovery/credentials/{account}/{phase}"),
        Some(TOKEN),
        body,
    )
    .await;
    assert_eq!(status, 200, "{result}");
    result
}
fn credential_confirmation(value: &serde_json::Value) -> serde_json::Value {
    json!({"epoch":value["review"]["epoch"],"evidence_hash":value["evidence_hash"],"action":"supersede_by_reauthorization","acknowledge_current_state":true})
}

async fn scenario(pool: PgPool, image: String, mode: &'static str, key: String) {
    let work = tempfile::tempdir().unwrap();
    let media = work.path().join("media");
    std::fs::create_dir(&media).unwrap();
    let fx = fixture_with_key(&pool, &key).await;
    vane_server::library::suspend_for_test(&fx.app).await;
    let account = create_account(&fx.app, "paired-media").await;
    let (task, _) = create_task(&fx.app, account, media.to_str().unwrap().to_owned(), None).await;
    set_listing(
        &fx.storage,
        vec![sfile("101", "Movie.mkv", 700 * 1024 * 1024, "pairedkey")],
    );
    let (status, submitted) = trigger(&fx.app, task.as_uuid()).await;
    assert_eq!(status, 202, "{submitted}");
    let request = submitted["request_id"].as_str().unwrap().parse().unwrap();
    vane_server::library::dispatch_for_test(&fx.app, request)
        .await
        .unwrap();
    library_cases::wait_state(&fx.app, request, vane_library::State::Succeeded).await;
    let version = accounts::get(&pool, account)
        .await
        .unwrap()
        .unwrap()
        .token_version;
    assert!(
        vane_db::repos::account_auth::bind_identity(&pool, account, version, "12345")
            .await
            .unwrap()
    );
    *fx.storage.probe_identity.lock().unwrap() = Some("12345".into());
    let mut pending = Vec::new();
    for (id, source, target, category, action, status) in [
        (
            "102",
            "Pending.strm",
            None,
            FileCategory::Video,
            "retain_source",
            FileStatus::Active,
        ),
        (
            "103",
            "Moved.strm",
            Some("Archive.strm"),
            FileCategory::Video,
            "retain_target",
            FileStatus::Active,
        ),
        (
            "104",
            "orphan.nfo",
            None,
            FileCategory::Nfo,
            "abandon_intent",
            FileStatus::ConflictCreate,
        ),
    ] {
        let file =
            local_intents::intent(&pool, (task, account), id, source, target, category, None).await;
        let bytes = local_intents::owned(&fx, &file);
        if let Some(target) = target {
            std::fs::write(media.join(source), b"foreign original at old source").unwrap();
            std::fs::write(media.join(target), &bytes).unwrap();
        } else {
            std::fs::write(media.join(source), &bytes).unwrap();
        }
        pending.push((
            file.id(),
            action,
            status,
            local_intents::facts(&pool, file.id()).await,
        ));
    }
    std::fs::write(media.join("unmanaged.txt"), b"unmanaged retained media").unwrap();
    let (fx, account, _) = credential_journals::held_pending_with(&pool, fx, account).await;
    credential_journals::fresh(&pool, &fx, account).await;
    let checked = credential(&fx, account, "review", None).await;
    credential(
        &fx,
        account,
        "prepare",
        Some(credential_confirmation(&checked)),
    )
    .await;
    let old_copy = credential(&fx, account, "copy-review", None).await;
    let mut old_reviews = Vec::new();
    for (id, _, _, _) in &pending {
        old_reviews.push(local_intents::file_review(&fx, *id).await);
    }
    let source_media = files(&media);
    let source_root = std::fs::metadata(&media).unwrap().ino();
    let source_journals = files(&Path::new(&fx.root()).join("token-recovery"));
    let Fixture {
        app,
        env: _,
        storage,
        tag,
        _wire,
        _dir: source_data,
    } = fx;
    let driver = app.open115.clone();
    app.shutdown(Duration::from_secs(3)).await;
    drop(app);
    let before = business(&pool).await;
    success(
        command("snapshot-media", &pool, work.path(), &image, &key)
            .arg("--source")
            .arg(&media)
            .output()
            .unwrap(),
    );
    assert_eq!(files(&media), source_media);
    success(
        command("create", &pool, work.path(), &image, &key)
            .arg("--source")
            .arg(source_data.path())
            .arg("--key-mode")
            .arg(mode)
            .output()
            .unwrap(),
    );
    assert_eq!(business(&pool).await, before);
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(work.path().join("report.json")).unwrap()).unwrap();
    let bundle = std::path::PathBuf::from(report["bundle"].as_str().unwrap());
    let backup_journals = files(&bundle.join("data/token-recovery"));
    let media_snapshot = files(&work.path().join("media-snapshot"));
    let name = format!("vane_paired_{}", Uuid::now_v7().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&pool)
        .await
        .unwrap();
    let mut url = pool.connect_options().to_url_lossy();
    url.set_path(&format!("/{name}"));
    let target = connect(url.as_str()).await.unwrap();
    let target_for_body = target.clone();
    let outcome = tokio::spawn(async move {
        let target = target_for_body;
        success(command("restore", &target, work.path(), &image, &key).arg("--bundle").arg(&bundle).output().unwrap());
        assert_eq!(business(&target).await, before);
        let restore_id = Uuid::now_v7();
        success(command("prepare", &target, work.path(), &image, &key).arg("--restore-id").arg(restore_id.to_string()).output().unwrap());
        assert_eq!(business(&target).await, before);
        assert!(proofs::latest(&target, restore_id, account).await.unwrap().is_none());
        // Model replacement of a mount with a separate restored tree. Both roots
        // are test owned; preserve every original file at its original inode.
        let retained = work.path().join("retained-media");
        std::fs::rename(&media, &retained).unwrap();
        success(command("restore-media", &target, work.path(), &image, &key).output().unwrap());
        assert_ne!(std::fs::metadata(&media).unwrap().ino(), source_root);
        assert_eq!(files(&retained), source_media);
        for name in source_media.keys() {
            let original = std::fs::metadata(retained.join(name)).unwrap();
            let restored = std::fs::metadata(media.join(name)).unwrap();
            assert_ne!((restored.dev(), restored.ino()), (original.dev(), original.ino()));
            assert_eq!(restored.mode(), original.mode());
            assert_eq!(std::fs::read(media.join(name)).unwrap(), std::fs::read(retained.join(name)).unwrap());
        }
        let restored_media = files(&media);
        let root = work.path().join("restored-data");
        let restored_journals = files(&root.join("token-recovery"));
        let env = test_env(&root, url.as_str());
        env.set("VANE_MASTER_KEY", &key);
        let app = bootstrap_app(env.clone(), driver, storage.clone()).await;
        vane_server::library::suspend_for_test(&app).await;
        let fx = Fixture { app, env, storage, tag, _wire, _dir: work };
        let (status, _) = admin_call(fx.app.clone(), "POST", &format!("/api/v1/recovery/credentials/{account}/copy"), Some(TOKEN), Some(credential_confirmation(&old_copy))).await;
        assert_eq!(status, 409);
        for ((id, action, _, _), old) in pending.iter().zip(&old_reviews) {
            assert_eq!(local_intents::settle(&fx, *id, old, action).await.0, 409);
        }
        assert_eq!(business(&target).await, before);
        assert_eq!(files(&media), restored_media);
        assert_eq!(files(&root.join("token-recovery")), restored_journals);
        let whole = review(&fx.app).await;
        assert_eq!(whole["ready"], false);
        assert_eq!(whole["blockers"]["local_intents"], pending.len());
        credential_journals::fresh(&target, &fx, account).await;
        let checked = credential(&fx, account, "copy-review", None).await;
        credential(&fx, account, "copy", Some(credential_confirmation(&checked))).await;
        let checked = credential(&fx, account, "copy-review", None).await;
        credential(&fx, account, "complete", Some(credential_confirmation(&checked))).await;
        let whole = review(&fx.app).await;
        assert_eq!(whole["ready"], false);
        assert_eq!(whole["blockers"]["local_intents"], pending.len());
        assert_eq!(admin_call(fx.app.clone(), "POST", "/api/v1/recovery/admit", Some(TOKEN), Some(json!({"epoch":restore_id,"evidence_hash":"0".repeat(64),"acknowledge_current_state":true}))).await.0, 409);
        for ((id, action, status, facts), old) in pending.iter().zip(&old_reviews) {
            let fresh = local_intents::file_review(&fx, *id).await;
            assert_eq!(fresh["review"]["epoch"], restore_id.to_string());
            assert_ne!(fresh["review"]["root"], old["review"]["root"]);
            assert_ne!(fresh["evidence_hash"], old["evidence_hash"]);
            assert_eq!(local_intents::settle(&fx, *id, &fresh, action).await.0, 200);
            assert_eq!(media_files::get(&target, *id).await.unwrap().unwrap().status(), *status);
            assert_eq!(local_intents::facts(&target, *id).await, *facts);
            assert_eq!(files(&media), restored_media);
        }
        intents::verify_restore(&target).await.unwrap();
        let fx = held_restart_with(&target, fx, Some(restore_id)).await;
        assert_eq!(files(&media), restored_media);
        let whole = review(&fx.app).await;
        assert_eq!(whole["ready"], true, "{whole}");
        assert_eq!(admin_call(fx.app.clone(), "POST", "/api/v1/recovery/admit", Some(TOKEN), Some(confirmation(&whole))).await.0, 204);
        use tower::ServiceExt;
        let response = fx.app.proxy.p_router(vane_proxy::PRouteScope::Shared).oneshot(http::Request::builder().uri("/p/115/pairedkey.mkv").header("user-agent", "paired-media-restore").body(axum::body::Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), http::StatusCode::FOUND);
        assert_eq!(response.headers()["location"], "https://cdn.example/x.mkv");
        fx.app.shutdown(Duration::from_secs(3)).await;
        success(command("verify", &target, fx._dir.path(), &image, &key).output().unwrap());
        assert_eq!(files(&media), restored_media);
        assert_eq!(files(&retained), source_media);
        assert_eq!(files(&fx._dir.path().join("media-snapshot")), media_snapshot);
        assert_eq!(files(&bundle.join("data/token-recovery")), backup_journals);
        assert_eq!(files(&source_data.path().join("token-recovery")), source_journals);
        for (name, before) in &restored_journals {
            assert_eq!(files(&root.join("token-recovery"))[name], *before);
        }
        println!("paired media restore {mode}: new root, stale rejection, local dispositions, credential settlement, restart, admit and 302 passed");
    }).await;
    target.close().await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&pool)
        .await
        .unwrap();
    if let Err(error) = outcome {
        std::panic::resume_unwind(error.into_panic());
    }
}

#[tokio::test]
#[ignore = "requires isolated Docker PostgreSQL and VANE_TEST_BACKUP_IMAGE"]
async fn paired_media_three_key_modes_rebuild_root_settle_intents_and_open_playback() {
    let (Ok(image), Ok(_)) = (
        std::env::var("VANE_TEST_BACKUP_IMAGE"),
        std::env::var("VANE_TEST_PAIRED_BACKUP_PG_CONTAINER"),
    ) else {
        eprintln!(
            "paired media drill requires explicit candidate and isolated PostgreSQL container"
        );
        return;
    };
    for (mode, key) in [
        ("file", String::new()),
        ("env", format!("hex:{}", "42".repeat(32))),
        ("passphrase", "paired media fixture passphrase".into()),
    ] {
        let image = image.clone();
        event_cases::with_event_database(move |pool| scenario(pool, image, mode, key)).await;
    }
}
