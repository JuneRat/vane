//! Real pg_dump/pg_restore and candidate verification, with offline providers.
use super::*;
use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Command, Output},
};
use vane_db::repos::{
    credential_recovery_authorizations as proofs, credential_recovery_dispositions as receipts,
};
use vane_server::{
    credential_recovery::{pending_count_for_test, set_checkpoint_for_test},
    token::{ArchiveEvent, RecoveryError},
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Prepared,
    Partial,
    Full,
    Completed,
}

pub(super) fn command(
    operation: &str,
    pool: &PgPool,
    work: &Path,
    image: &str,
    spec: &str,
) -> Command {
    let mut command = Command::new("python3");
    command
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../deploy/tests/paired_backup_drill.py"
        ))
        .arg(operation)
        .arg("--container")
        .arg(
            std::env::var("VANE_TEST_PAIRED_BACKUP_PG_CONTAINER")
                .expect("explicit isolated PG container required"),
        )
        .arg("--database")
        .arg(pool.connect_options().get_database().unwrap())
        .arg("--work")
        .arg(work)
        .arg("--image")
        .arg(image)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("VANE_MASTER_KEY");
    if !spec.is_empty() {
        command.env("VANE_MASTER_KEY", spec);
    }
    command
}
pub(super) fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn phase(
    fx: &Fixture,
    account: AccountId,
    phase: &str,
    body: Option<serde_json::Value>,
) -> serde_json::Value {
    let (status, result) = call(fx, account, phase, body).await;
    assert_eq!(status, 200, "{result}");
    result
}
async fn call(
    fx: &Fixture,
    account: AccountId,
    phase: &str,
    body: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/recovery/credentials/{account}/{phase}"),
        Some(TOKEN),
        body,
    )
    .await
}
fn confirm(result: &serde_json::Value) -> serde_json::Value {
    json!({"epoch":result["review"]["epoch"],"evidence_hash":result["evidence_hash"],"action":"supersede_by_reauthorization","acknowledge_current_state":true})
}
#[derive(Debug, PartialEq)]
pub(super) struct SavedFile {
    bytes: Vec<u8>,
    device: u64,
    inode: u64,
    mode: u32,
    owner: u32,
    mtime: (i64, i64),
    ctime: (i64, i64),
}
pub(super) fn files(path: &Path) -> BTreeMap<String, SavedFile> {
    std::fs::read_dir(path)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let metadata = entry.metadata().unwrap();
            (
                entry.file_name().into_string().unwrap(),
                SavedFile {
                    bytes: std::fs::read(entry.path()).unwrap(),
                    device: metadata.dev(),
                    inode: metadata.ino(),
                    mode: metadata.mode(),
                    owner: metadata.uid(),
                    mtime: (metadata.mtime(), metadata.mtime_nsec()),
                    ctime: (metadata.ctime(), metadata.ctime_nsec()),
                },
            )
        })
        .collect()
}
pub(super) async fn business(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar("SELECT jsonb_build_object('accounts',(SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM accounts a),'identities',(SELECT jsonb_agg(to_jsonb(i) ORDER BY account_id) FROM account_115_identities i),'quotas',(SELECT jsonb_agg(to_jsonb(q) ORDER BY account_id) FROM account_quota_states q),'tasks',(SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM sync_tasks t),'runs',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM sync_runs r),'requests',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM library_requests r),'files',(SELECT jsonb_agg(to_jsonb(f) ORDER BY id) FROM media_files f),'proofs',(SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM credential_recovery_authorizations p),'preparations',(SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM credential_recovery_preparations p),'attempts',(SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM credential_recovery_archive_attempts a),'completions',(SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM credential_recovery_completions c),'migrations',(SELECT jsonb_agg(to_jsonb(m) ORDER BY version) FROM _sqlx_migrations m))")
        .fetch_one(pool).await.unwrap()
}

async fn scenario(pool: PgPool, image: String, mode: &'static str, spec: String, stage: Stage) {
    let work = tempfile::tempdir().unwrap();
    let media = work.path().join("media");
    let fx = fixture_with_key(&pool, &spec).await;
    vane_server::library::suspend_for_test(&fx.app).await;
    let account = create_account(&fx.app, "paired-recovery").await;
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
    let strm = std::fs::read(media.join("Movie.strm")).unwrap();
    let foreign = media.join("unmanaged.txt");
    std::fs::write(&foreign, b"unmanaged original").unwrap();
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
    let (fx, account, bytes) = credential_journals::held_pending_with(&pool, fx, account).await;
    credential_journals::fresh(&pool, &fx, account).await;
    let checked = phase(&fx, account, "review", None).await;
    let prepared = phase(&fx, account, "prepare", Some(confirm(&checked))).await;
    let prep = prepared["preparation"]["id"].clone();
    let checked = phase(&fx, account, "copy-review", None).await;
    let old_confirm = confirm(&checked);
    if stage != Stage::Prepared {
        if stage == Stage::Partial {
            set_checkpoint_for_test(
                &fx.app,
                Some(Arc::new(|event| {
                    if matches!(event, ArchiveEvent::Copy { index: 0, written } if written > 0) {
                        return Err(RecoveryError::Storage);
                    }
                    Ok(())
                })),
            )
            .unwrap();
            assert_eq!(
                call(&fx, account, "copy", Some(old_confirm.clone()))
                    .await
                    .0,
                409
            );
            set_checkpoint_for_test(&fx.app, None).unwrap();
            let protocol = receipts::catalogue(&pool).await.unwrap().remove(0);
            let partial = Path::new(&fx.root())
                .join("token-recovery")
                .join(protocol.attempts()[0].target_name(0).unwrap());
            // Model a crash leaving a shorter prefix in an already registered
            // test-owned attempt; production copy has returned before injection.
            std::fs::OpenOptions::new()
                .write(true)
                .open(partial)
                .unwrap()
                .set_len((bytes.len() / 2) as u64)
                .unwrap();
        } else {
            phase(&fx, account, "copy", Some(old_confirm.clone())).await;
            if stage == Stage::Completed {
                let checked = phase(&fx, account, "copy-review", None).await;
                phase(&fx, account, "complete", Some(confirm(&checked))).await;
            }
        }
    }
    let old_epoch = recovery::status(&pool).await.unwrap().unwrap().epoch;
    let old_proof = proofs::latest(&pool, old_epoch, account)
        .await
        .unwrap()
        .unwrap();
    let source_files = files(&Path::new(&fx.root()).join("token-recovery"));
    std::fs::write(
        Path::new(&fx.root()).join("operator-note"),
        b"keep data note",
    )
    .unwrap();
    std::fs::create_dir(Path::new(&fx.root()).join("empty-directory")).unwrap();
    let Fixture {
        app,
        env: _,
        storage,
        tag,
        _wire,
        _dir,
    } = fx;
    let driver = app.open115.clone();
    app.shutdown(Duration::from_secs(3)).await;
    drop(app);
    let before = business(&pool).await;
    success(
        command("create", &pool, work.path(), &image, &spec)
            .arg("--source")
            .arg(_dir.path())
            .arg("--key-mode")
            .arg(mode)
            .output()
            .unwrap(),
    );
    assert_eq!(
        business(&pool).await,
        before,
        "backup changed source database"
    );
    assert_eq!(files(&_dir.path().join("token-recovery")), source_files);
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(work.path().join("report.json")).unwrap()).unwrap();
    let bundle = std::path::PathBuf::from(report["bundle"].as_str().unwrap());
    let backed_files = files(&bundle.join("data/token-recovery"));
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
        success(command("restore", &target, work.path(), &image, &spec).arg("--bundle").arg(&bundle).output().unwrap());
        assert_eq!(business(&target).await, before, "actual restore changed original records");
        let root = work.path().join("restored-data");
        let restored_files = files(&root.join("token-recovery"));
        assert!(restored_files.iter().all(|(name, file)| (file.device, file.inode) != (source_files[name].device, source_files[name].inode)));
        let restore_id = Uuid::now_v7();
        success(command("prepare", &target, work.path(), &image, &spec).arg("--restore-id").arg(restore_id.to_string()).output().unwrap());
        assert_eq!(business(&target).await, before, "new epoch preparation changed original records");
        assert_eq!(recovery::status(&target).await.unwrap().unwrap().epoch, restore_id);
        assert_ne!(restore_id, old_epoch);
        assert!(proofs::latest(&target, restore_id, account).await.unwrap().is_none());
        let env = test_env(&root, url.as_str());
        env.set("VANE_MASTER_KEY", &spec);
        let app = bootstrap_app(env.clone(), driver, storage.clone()).await;
        vane_server::library::suspend_for_test(&app).await;
        let fx = Fixture { app, env, storage, tag, _wire, _dir: work };
        assert_eq!(call(&fx, account, "copy", Some(old_confirm)).await.0, if stage == Stage::Completed {404} else {409});
        let body = Some(json!({"preparation_id":prep}));
        let endpoint = if stage == Stage::Completed { "settlement-review" } else { "copy-review" };
        assert_eq!(call(&fx, account, endpoint, if stage == Stage::Completed {body.clone()} else {None}).await.0, 409);
        assert_eq!(credential_authorizations::save(&target, &fx, account, old_proof.snapshot().auth_session_id, 0, "12345", None).await.unwrap(), vane_db::repos::account_auth::Saved::Applied);
        assert!(proofs::latest(&target, restore_id, account).await.unwrap().is_none());
        assert_eq!(files(&root.join("token-recovery")), restored_files);
        credential_journals::fresh(&target, &fx, account).await;
        *fx.storage.probe_identity.lock().unwrap() = Some("67890".into());
        assert_eq!(call(&fx, account, endpoint, if stage == Stage::Completed {body.clone()} else {None}).await.0, 409);
        assert_eq!(files(&root.join("token-recovery")), restored_files);
        *fx.storage.probe_identity.lock().unwrap() = Some("12345".into());
        let checked = phase(&fx, account, endpoint, if stage == Stage::Completed {body} else {None}).await;
        assert_eq!(checked["review"]["epoch"], restore_id.to_string());
        if stage == Stage::Completed {
            let mut confirmation = confirm(&checked);
            confirmation["preparation_id"] = prep.clone();
            phase(&fx, account, "settle", Some(confirmation)).await;
            assert_eq!(files(&root.join("token-recovery")), restored_files);
        } else {
            let checked = if stage == Stage::Full {
                assert_eq!(checked["actions"], json!(["complete"]));
                checked
            } else {
                assert_eq!(checked["actions"], json!(["copy"]));
                let copied = phase(&fx, account, "copy", Some(confirm(&checked))).await;
                assert_eq!(copied["attempt"]["ordinal"], if stage == Stage::Partial {1} else {0});
                phase(&fx, account, "copy-review", None).await
            };
            phase(&fx, account, "complete", Some(confirm(&checked))).await;
        }
        assert_eq!(pending_count_for_test(&fx.app), 0);
        let protocol = receipts::catalogue(&target).await.unwrap().remove(0);
        assert_eq!(protocol.preparation().snapshot().id.to_string(), prep.as_str().unwrap());
        assert!(protocol.completion().is_some());
        assert_eq!(protocol.attempts().len(), if stage == Stage::Partial {2} else {1});
        let current_files = files(&root.join("token-recovery"));
        for (name, facts) in &restored_files { assert_eq!(current_files[name], *facts, "original or old attempt changed"); }
        let whole = review(&fx.app).await;
        assert_eq!(whole["ready"], true, "{whole}");
        assert_eq!(admin_call(fx.app.clone(), "POST", "/api/v1/recovery/admit", Some(TOKEN), Some(confirmation(&whole))).await.0, 204);
        assert!(recovery::allowed(&target).await.unwrap());
        use tower::ServiceExt;
        let downloads = fx.storage.download_calls().len();
        let response = fx.app.proxy.p_router(vane_proxy::PRouteScope::Shared).oneshot(http::Request::builder().uri("/p/115/pairedkey.mkv").header("user-agent", "paired-restore").body(axum::body::Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), http::StatusCode::FOUND);
        assert_eq!(response.headers()["location"], "https://cdn.example/x.mkv");
        assert_eq!(fx.storage.download_calls().len(), downloads + 1);
        assert_eq!(std::fs::read(media.join("Movie.strm")).unwrap(), strm);
        assert_eq!(std::fs::read(foreign).unwrap(), b"unmanaged original");
        fx.app.shutdown(Duration::from_secs(3)).await;
        success(command("verify", &target, fx._dir.path(), &image, &spec).output().unwrap());
        assert_eq!(files(&bundle.join("data/token-recovery")), backed_files);
        assert_eq!(files(&_dir.path().join("token-recovery")), source_files);
        assert_eq!(std::fs::read(root.join("operator-note")).unwrap(), b"keep data note");
        assert!(root.join("empty-directory").is_dir());
        println!("paired restore {mode}/{stage:?}: dump, readonly drill, new epoch, fresh auth, settle, admit and 302 passed");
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
async fn paired_backup_three_key_modes_resume_all_journal_stages_and_open_playback() {
    let (Ok(image), Ok(_)) = (
        std::env::var("VANE_TEST_BACKUP_IMAGE"),
        std::env::var("VANE_TEST_PAIRED_BACKUP_PG_CONTAINER"),
    ) else {
        eprintln!(
            "paired Docker drill requires explicit candidate and isolated PostgreSQL container"
        );
        return;
    };
    for (mode, spec) in [
        ("file", String::new()),
        ("env", format!("hex:{}", "42".repeat(32))),
        ("passphrase", "paired fixture passphrase".into()),
    ] {
        for stage in [
            Stage::Prepared,
            Stage::Partial,
            Stage::Full,
            Stage::Completed,
        ] {
            let image = image.clone();
            let spec = spec.clone();
            event_cases::with_event_database(move |pool| scenario(pool, image, mode, spec, stage))
                .await;
        }
    }
}
