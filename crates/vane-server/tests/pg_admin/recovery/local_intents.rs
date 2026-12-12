use super::*;
use vane_core::ids::{FileId, MediaFileId, PlayKey, Sha1Hex};
use vane_db::repos::{library_intent_recovery as intents, media_files};
use vane_library::{
    entity::MediaFile,
    enums::{FileCategory, FileStatus},
    materialize::{FileTransition, MaterializationPolicy},
};

pub(super) async fn intent(
    pool: &PgPool,
    binding: (TaskId, AccountId),
    id: &str,
    source: &str,
    target: Option<&str>,
    category: FileCategory,
    sha1: Option<&str>,
) -> MediaFile {
    let (task, account) = binding;
    let remote = if category == FileCategory::Video {
        source.replace(".strm", ".mkv")
    } else {
        source.into()
    };
    let file = MediaFile::begin_write(
        task,
        account,
        vane_core::enums::DriverKind::Open115,
        FileId::new(id).unwrap(),
        (category == FileCategory::Video).then(|| PlayKey::new(&format!("intentkey{id}")).unwrap()),
        category,
        &remote,
        source,
        if category == FileCategory::Video {
            100_000_000
        } else {
            5
        },
        sha1.map(|s| Sha1Hex::new(s).unwrap()),
        None,
        time::OffsetDateTime::now_utc(),
    )
    .unwrap();
    media_files::insert(pool, &file).await.unwrap();
    if let Some(target) = target {
        media_files::transition(
            pool,
            file.id(),
            file.row_version(),
            &FileTransition {
                status: FileStatus::Moving,
                local_rel_path: Some(source.into()),
                pending_target_path: Some(target.into()),
            },
        )
        .await
        .unwrap()
        .unwrap();
    }
    media_files::get(pool, file.id()).await.unwrap().unwrap()
}
pub(super) fn owned(fx: &Fixture, file: &MediaFile) -> Vec<u8> {
    let p = fx.app.engine.policy();
    match vane_library::materialize::fingerprint_for_row::<vane_library_adapter::AdapterError>(
        &MaterializationPolicy {
            internal_base: p.internal_base.clone(),
            internal_base_aliases: p.internal_base_aliases.clone(),
        },
        file,
    )
    .unwrap()
    {
        vane_library::materialize::Fingerprint::Strm(url) => url.as_str().as_bytes().to_vec(),
        _ => b"hello".to_vec(),
    }
}
pub(super) async fn file_review(fx: &Fixture, id: MediaFileId) -> serde_json::Value {
    let (status, value) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/recovery/files/{id}/review"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 200, "{value}");
    value
}
fn disposition(review: &serde_json::Value, action: &str) -> serde_json::Value {
    json!({"epoch":review["review"]["epoch"],"evidence_hash":review["evidence_hash"],"action":action,"acknowledge_current_state":true})
}
pub(super) async fn settle(
    fx: &Fixture,
    id: MediaFileId,
    review: &serde_json::Value,
    action: &str,
) -> (u16, serde_json::Value) {
    let (status, value) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/recovery/files/{id}/disposition"),
        Some(TOKEN),
        Some(disposition(review, action)),
    )
    .await;
    (status, value)
}
pub(super) async fn facts(pool: &PgPool, id: MediaFileId) -> serde_json::Value {
    sqlx::query_scalar("SELECT to_jsonb(f)-'status'-'local_rel_path'-'pending_target_path'-'row_version'-'updated_at' FROM media_files f WHERE id=$1")
        .bind(id.as_uuid()).fetch_one(pool).await.unwrap()
}

#[tokio::test]
#[ignore]
async fn local_intent_settlement_preserves_bytes_and_remote_facts_through_restart_and_admission() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        #[derive(Clone, Copy)]
        enum Fact {
            Absent,
            Owned,
            Foreign,
        }
        use Fact::*;
        let cases = [
            (
                "write-owned",
                false,
                Owned,
                Absent,
                "retain_source",
                FileStatus::Active,
            ),
            (
                "write-absent",
                false,
                Absent,
                Absent,
                "abandon_intent",
                FileStatus::Deleted,
            ),
            (
                "write-foreign",
                false,
                Foreign,
                Absent,
                "abandon_intent",
                FileStatus::ConflictCreate,
            ),
            (
                "move-source",
                true,
                Owned,
                Absent,
                "retain_source",
                FileStatus::Active,
            ),
            (
                "move-target",
                true,
                Absent,
                Owned,
                "retain_target",
                FileStatus::Active,
            ),
            (
                "move-both",
                true,
                Owned,
                Owned,
                "retain_source",
                FileStatus::Active,
            ),
            (
                "move-foreign-source",
                true,
                Foreign,
                Owned,
                "retain_target",
                FileStatus::Active,
            ),
            (
                "move-absent",
                true,
                Absent,
                Absent,
                "abandon_intent",
                FileStatus::Deleted,
            ),
        ];
        let root = format!("{}/library", fx.root());
        let mut files = Vec::new();
        for (i, (name, moving, source_fact, target_fact, action, status)) in
            cases.into_iter().enumerate()
        {
            let source = format!("{name}.strm");
            let target = moving.then(|| format!("{name}-target.strm"));
            let file = intent(
                &pool,
                (task, account),
                &(i + 1).to_string(),
                &source,
                target.as_deref(),
                FileCategory::Video,
                None,
            )
            .await;
            let bytes = owned(&fx, &file);
            for (path, fact) in [(Some(&source), source_fact), (target.as_ref(), target_fact)] {
                if let Some(path) = path {
                    match fact {
                        Absent => {}
                        Owned => std::fs::write(format!("{root}/{path}"), &bytes).unwrap(),
                        Foreign => {
                            std::fs::write(format!("{root}/{path}"), b"foreign-user-content")
                                .unwrap()
                        }
                    }
                }
            }
            let before = facts(&pool, file.id()).await;
            let local = [Some(source.clone()), target.clone()]
                .map(|p| p.map(|p| (p.clone(), std::fs::read(format!("{root}/{p}")).ok())));
            files.push((file, action, status, before, local));
        }
        let fx = held_restart(&pool, fx).await;
        assert_eq!(
            review(&fx.app).await["blockers"]["local_intents"],
            files.len()
        );
        let (code, page) = admin_call(
            fx.app.clone(),
            "GET",
            "/api/v1/media-files?status=WRITING,MOVING&limit=20",
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(code, 200, "{page}");
        assert_eq!(page["items"].as_array().unwrap().len(), files.len());
        assert!(
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|f| f["status"] == "WRITING" || f["status"] == "MOVING")
        );
        let mut replies = Vec::new();
        for (file, action, status, before, local) in &files {
            let observed = file_review(&fx, file.id()).await;
            if file.remote_rel_path().contains("move-both") {
                assert_eq!(observed["actions"], json!(["retain_source"]));
            }
            let (code, value) = settle(&fx, file.id(), &observed, action).await;
            assert_eq!(code, 200, "{value}");
            let current = media_files::get(&pool, file.id()).await.unwrap().unwrap();
            assert_eq!(current.status(), *status);
            assert_eq!(current.row_version(), file.row_version() + 1);
            assert_eq!(current.pending_target_path(), None);
            assert_eq!(facts(&pool, file.id()).await, *before);
            for (path, bytes) in local.iter().flatten() {
                assert_eq!(&std::fs::read(format!("{root}/{path}")).ok(), bytes);
            }
            assert_eq!(
                settle(&fx, file.id(), &observed, action).await,
                (200, value.clone())
            );
            replies.push((file.id(), observed, action.to_string(), value));
        }
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        assert_eq!(fx.storage.refresh_calls(), 0);
        intents::verify_restore(&pool).await.unwrap();
        let fx = held_restart(&pool, fx).await;
        for (id, observed, action, value) in &replies {
            assert_eq!(
                settle(&fx, *id, observed, action).await,
                (200, value.clone())
            );
        }
        let all = review(&fx.app).await;
        assert_eq!(all["ready"], true, "{all}");
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&all))
            )
            .await
            .0,
            204
        );
        assert!(recovery::allowed(&pool).await.unwrap());
        for (id, observed, action, value) in &replies {
            assert_eq!(
                settle(&fx, *id, observed, action).await,
                (200, value.clone())
            );
        }
        let fx = held_restart(&pool, fx).await;
        assert_eq!(
            settle(&fx, replies[0].0, &replies[0].1, &replies[0].2)
                .await
                .0,
            409,
            "old epoch cannot settle a new recovery"
        );
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn local_intent_checks_sha1_terminal_symlinks_and_missing_parent_identities_without_touching_files()
 {
    use std::os::unix::fs::symlink;
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        let root = format!("{}/library", fx.root());
        let known = intent(
            &pool,
            (task, account),
            "1",
            "known.nfo",
            None,
            FileCategory::Nfo,
            Some("aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d"),
        )
        .await;
        let unknown = intent(
            &pool,
            (task, account),
            "2",
            "unknown.nfo",
            None,
            FileCategory::Nfo,
            None,
        )
        .await;
        let link = intent(
            &pool,
            (task, account),
            "3",
            "link.strm",
            None,
            FileCategory::Video,
            None,
        )
        .await;
        let absent = intent(
            &pool,
            (task, account),
            "4",
            "parent/absent.strm",
            None,
            FileCategory::Video,
            None,
        )
        .await;
        std::fs::write(format!("{root}/known.nfo"), b"hello").unwrap();
        std::fs::write(format!("{root}/unknown.nfo"), b"hello").unwrap();
        let outside = format!("{}/foreign.strm", fx.root());
        std::fs::write(&outside, owned(&fx, &link)).unwrap();
        symlink(&outside, format!("{root}/link.strm")).unwrap();
        std::fs::create_dir(format!("{root}/parent")).unwrap();
        let fx = held_restart(&pool, fx).await;
        let known_review = file_review(&fx, known.id()).await;
        assert_eq!(known_review["actions"], json!(["retain_source"]));
        let unverified = file_review(&fx, unknown.id()).await;
        assert_eq!(unverified["review"]["source"]["state"], "unverified");
        assert_eq!(unverified["actions"], json!(["abandon_intent"]));
        assert_eq!(
            settle(&fx, unknown.id(), &unverified, "retain_source")
                .await
                .0,
            409
        );
        assert_eq!(
            settle(&fx, unknown.id(), &unverified, "abandon_intent")
                .await
                .0,
            200
        );
        let symlink_review = file_review(&fx, link.id()).await;
        assert_eq!(symlink_review["review"]["source"]["state"], "foreign");
        assert_eq!(
            settle(&fx, link.id(), &symlink_review, "abandon_intent")
                .await
                .0,
            200
        );
        assert!(
            std::fs::symlink_metadata(format!("{root}/link.strm"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&outside).unwrap(), owned(&fx, &link));
        let missing = file_review(&fx, absent.id()).await;
        std::fs::rename(format!("{root}/parent"), format!("{root}/saved-parent")).unwrap();
        std::fs::create_dir(format!("{root}/parent")).unwrap();
        assert_eq!(
            settle(&fx, absent.id(), &missing, "abandon_intent").await.0,
            409,
            "even an absent file binds its parent identity"
        );
        std::fs::rename(
            format!("{root}/parent"),
            format!("{root}/replacement-parent"),
        )
        .unwrap();
        symlink(format!("{root}/saved-parent"), format!("{root}/parent")).unwrap();
        let blocked = file_review(&fx, absent.id()).await;
        assert_eq!(blocked["review"]["source"]["state"], "foreign");
        assert_eq!(blocked["actions"], json!(["abandon_intent"]));
        assert_eq!(
            media_files::get(&pool, absent.id()).await.unwrap().unwrap(),
            absent
        );
        assert_eq!(
            std::fs::read(format!("{root}/unknown.nfo")).unwrap(),
            b"hello"
        );
        assert_eq!(
            settle(&fx, known.id(), &known_review, "retain_source")
                .await
                .0,
            200
        );
        assert_eq!(review(&fx.app).await["ready"], false);
        assert!(!recovery::allowed(&pool).await.unwrap());
        sqlx::query(
            "ALTER TABLE library_intent_dispositions RENAME TO saved_local_intent_dispositions",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            intents::verify_restore(&pool).await.is_err(),
            "missing current disposition table must be rejected"
        );
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn local_intent_rejects_uncancelled_work_stale_versions_bindings_policy_and_mounts() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        let file = intent(
            &pool,
            (task, account),
            "1",
            "Movie.strm",
            None,
            FileCategory::Video,
            None,
        )
        .await;
        let root = format!("{}/library", fx.root());
        let bytes = owned(&fx, &file);
        std::fs::write(format!("{root}/Movie.strm"), &bytes).unwrap();
        let run = sync_runs::start(&pool, task, SyncRunMode::Incremental, 0, 0)
            .await
            .unwrap();
        let fx = held_restart(&pool, fx).await;
        let endpoint = format!("/api/v1/recovery/files/{}/review", file.id());
        assert_eq!(
            admin_call(fx.app.clone(), "POST", &endpoint, None, None)
                .await
                .0,
            401
        );
        assert_eq!(
            admin_call(fx.app.clone(), "POST", &endpoint, Some(TOKEN), None)
                .await
                .0,
            409
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("/api/v1/sync-runs/{}/cancel", run.id),
                Some(TOKEN),
                None
            )
            .await
            .0,
            202
        );
        assert!(
            until(
                || async {
                    sync_runs::get(&pool, run.id).await.unwrap().unwrap().status == "CANCELLED"
                },
                Duration::from_secs(3)
            )
            .await
        );
        let observed = file_review(&fx, file.id()).await;
        let mut wrong = disposition(&observed, "retain_source");
        wrong["acknowledge_current_state"] = json!(false);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("/api/v1/recovery/files/{}/disposition", file.id()),
                Some(TOKEN),
                Some(wrong)
            )
            .await
            .0,
            400
        );
        assert_eq!(
            settle(&fx, file.id(), &observed, "retain_target").await.0,
            409
        );
        sqlx::query("UPDATE media_files SET row_version=row_version+1 WHERE id=$1")
            .bind(file.id().as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            settle(&fx, file.id(), &observed, "retain_source").await.0,
            409
        );
        let observed = file_review(&fx, file.id()).await;
        let original_policy = (*fx.app.engine.policy()).clone();
        let mut changed = original_policy.clone();
        changed.internal_base = vane_core::strm::InternalBase::new("http://changed:19798").unwrap();
        fx.app.engine.set_policy(changed);
        assert_eq!(
            settle(&fx, file.id(), &observed, "retain_source").await.0,
            409
        );
        fx.app.engine.set_policy(original_policy);
        sqlx::query("UPDATE account_115_identities SET user_id='54321' WHERE account_id=$1")
            .bind(account.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            settle(&fx, file.id(), &observed, "retain_source").await.0,
            409
        );
        sqlx::query("UPDATE account_115_identities SET user_id='12345' WHERE account_id=$1")
            .bind(account.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        std::fs::rename(&root, format!("{}/original-root", fx.root())).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(format!("{root}/Movie.strm"), &bytes).unwrap();
        assert_eq!(
            settle(&fx, file.id(), &observed, "retain_source").await.0,
            409
        );
        assert_eq!(
            media_files::get(&pool, file.id())
                .await
                .unwrap()
                .unwrap()
                .status(),
            FileStatus::Writing
        );
        assert_eq!(
            std::fs::read(format!("{}/original-root/Movie.strm", fx.root())).unwrap(),
            bytes
        );
        let fresh = file_review(&fx, file.id()).await;
        assert_eq!(settle(&fx, file.id(), &fresh, "retain_source").await.0, 200);
        std::fs::write(format!("{root}/Movie.strm"), b"foreign-replacement").unwrap();
        assert_eq!(
            settle(&fx, file.id(), &fresh, "retain_source").await.0,
            409,
            "replay rechecks the actual file"
        );
        assert_eq!(
            std::fs::read(format!("{root}/Movie.strm")).unwrap(),
            b"foreign-replacement"
        );
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn local_intent_audit_failure_and_cancellation_after_update_roll_back_the_entire_settlement()
{
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        let file = intent(&pool, (task, account), "1", "Movie.strm", None, FileCategory::Video, None).await;
        let bytes = owned(&fx, &file);
        let root = format!("{}/library", fx.root());
        std::fs::write(format!("{root}/Movie.strm"), &bytes).unwrap();
        let fx = held_restart(&pool, fx).await;
        let observed = file_review(&fx, file.id()).await;
        sqlx::raw_sql("CREATE FUNCTION fail_local_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture'; END $$; CREATE TRIGGER fail_local_audit BEFORE INSERT ON library_intent_dispositions FOR EACH ROW EXECUTE FUNCTION fail_local_audit()")
            .execute(&pool).await.unwrap();
        assert_eq!(settle(&fx, file.id(), &observed, "retain_source").await.0, 503);
        assert_eq!(media_files::get(&pool, file.id()).await.unwrap().unwrap(), file);
        sqlx::query("DROP TRIGGER fail_local_audit ON library_intent_dispositions").execute(&pool).await.unwrap();
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE library_intent_dispositions IN SHARE MODE").execute(&mut *blocker).await.unwrap();
        let app = fx.app.clone();
        let epoch = serde_json::from_value(observed["review"]["epoch"].clone()).unwrap();
        let hash = observed["evidence_hash"].as_str().unwrap().to_string();
        let id = file.id();
        let pending = tokio::spawn(async move {
            app.engine.dispose_local_intent(id, epoch, &hash, vane_library::intent_recovery::Action::RetainSource).await
        });
        assert!(until(|| async {
            sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'INSERT INTO library_intent_dispositions%')")
                .fetch_one(&pool).await.unwrap()
        }, Duration::from_secs(2)).await, "must reach the audit insert after the row update");
        pending.abort();
        assert!(pending.await.unwrap_err().is_cancelled());
        blocker.rollback().await.unwrap();
        assert!(until(|| async { media_files::get(&pool, file.id()).await.unwrap().unwrap() == file }, Duration::from_secs(2)).await);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_intent_dispositions").fetch_one(&pool).await.unwrap(), 0);
        assert_eq!(settle(&fx, file.id(), &observed, "retain_source").await.0, 200);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_intent_dispositions").fetch_one(&pool).await.unwrap(), 1);
        assert_eq!(std::fs::read(format!("{root}/Movie.strm")).unwrap(), bytes);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn local_intent_corrupt_audit_or_same_version_settlement_never_passes_restore_or_admission() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        let file = intent(&pool, (task, account), "1", "Movie.strm", None, FileCategory::Video, None).await;
        std::fs::write(format!("{}/library/Movie.strm", fx.root()), owned(&fx, &file)).unwrap();
        let fx = held_restart(&pool, fx).await;
        let observed = file_review(&fx, file.id()).await;
        assert_eq!(settle(&fx, file.id(), &observed, "retain_source").await.0, 200);
        intents::verify_restore(&pool).await.unwrap();
        assert!(sqlx::query("DELETE FROM library_intent_dispositions").execute(&pool).await.is_err());
        sqlx::query("UPDATE media_files SET local_rel_path='Other.strm' WHERE id=$1").bind(file.id().as_uuid()).execute(&pool).await.unwrap();
        assert!(intents::verify_restore(&pool).await.is_err());
        assert_eq!(admin_call(fx.app.clone(), "POST", "/api/v1/recovery/review", Some(TOKEN), None).await.0, 409);
        sqlx::query("UPDATE media_files SET local_rel_path='Movie.strm' WHERE id=$1").bind(file.id().as_uuid()).execute(&pool).await.unwrap();
        let audit_id: Uuid = sqlx::query_scalar("SELECT id FROM library_intent_dispositions").fetch_one(&pool).await.unwrap();
        sqlx::raw_sql("ALTER TABLE library_intent_dispositions DISABLE TRIGGER preserve_library_intent_disposition; UPDATE library_intent_dispositions SET id='00000000-0000-0000-0000-000000000000'")
            .execute(&pool).await.unwrap();
        assert!(intents::verify_restore(&pool).await.is_err(), "a nil audit ID cannot be skipped by cursor pagination");
        sqlx::query("UPDATE library_intent_dispositions SET id=$1").bind(audit_id).execute(&pool).await.unwrap();
        intents::verify_restore(&pool).await.unwrap();
        sqlx::raw_sql("ALTER TABLE library_intent_dispositions DISABLE TRIGGER preserve_library_intent_disposition; UPDATE library_intent_dispositions SET disposition=jsonb_set(disposition,'{closed_version}','\"99\"'::jsonb); ALTER TABLE library_intent_dispositions ENABLE TRIGGER preserve_library_intent_disposition")
            .execute(&pool).await.unwrap();
        assert!(intents::verify_restore(&pool).await.is_err());
        assert_eq!(admin_call(fx.app.clone(), "POST", "/api/v1/recovery/review", Some(TOKEN), None).await.0, 409);
        assert!(!recovery::allowed(&pool).await.unwrap());
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn local_intent_settlement_keeps_pending_credentials_as_an_independent_blocker() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        let file = intent(&pool, (task, account), "1", "Movie.strm", None, FileCategory::Video, None).await;
        std::fs::write(format!("{}/library/Movie.strm", fx.root()), owned(&fx, &file)).unwrap();
        sqlx::raw_sql("CREATE FUNCTION fail_pending_credentials() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.token_version<>OLD.token_version THEN RAISE EXCEPTION 'fixture'; END IF; RETURN NEW; END $$; CREATE TRIGGER fail_pending_credentials BEFORE UPDATE ON accounts FOR EACH ROW EXECUTE FUNCTION fail_pending_credentials()")
            .execute(&pool).await.unwrap();
        fx.storage.queue_refresh(Ok(tokens("pending-access", "pending-refresh")));
        fx.storage.listing_errors.lock().unwrap().push_back(DriverErrorKind::AuthExpired.into());
        assert_eq!(admin_call(fx.app.clone(), "GET", &format!("/api/v1/accounts/{account}/directories"), Some(TOKEN), None).await.0, 200);
        sqlx::query("DROP TRIGGER fail_pending_credentials ON accounts").execute(&pool).await.unwrap();
        let path = format!("{}/token-recovery/{account}.pending", fx.root());
        let journal = std::fs::read(&path).unwrap();
        let fx = held_restart(&pool, fx).await;
        let observed = file_review(&fx, file.id()).await;
        assert_eq!(settle(&fx, file.id(), &observed, "retain_source").await.0, 200);
        let all = review(&fx.app).await;
        assert_eq!(all["blockers"]["local_intents"], 0);
        assert_eq!(all["blockers"]["credential_journal"], 1);
        assert_eq!(all["ready"], false);
        assert_eq!(admin_call(fx.app.clone(), "POST", "/api/v1/recovery/admit", Some(TOKEN), Some(json!({"epoch":all["epoch"],"evidence_hash":"a".repeat(64),"acknowledge_current_state":true}))).await.0, 409);
        assert!(!recovery::allowed(&pool).await.unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), journal);
        assert_eq!(fx.storage.refresh_calls(), 1);
        assert_eq!(fx.storage.identity_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn local_intent_parent_obstacles_settle_registration_without_following_or_changing_files() {
    use std::os::unix::fs::{MetadataExt, symlink};
    event_cases::with_event_database(|pool| async move {
        let (fx, account, task) = checked_task(&pool).await;
        let root = std::path::PathBuf::from(format!("{}/library", fx.root()));
        let outside = std::path::PathBuf::from(format!("{}/outside", fx.root()));
        std::fs::create_dir(&outside).unwrap();
        symlink(&outside, root.join("blocked")).unwrap();
        std::fs::write(root.join("plain"), b"foreign parent object").unwrap();
        std::fs::hard_link(root.join("plain"), outside.join("parent-note")).unwrap();
        let plain_before = std::fs::symlink_metadata(root.join("plain")).unwrap();
        let mut pending = Vec::new();
        for (id, source, target, action, status) in [
            (
                "101",
                "blocked/Movie.strm",
                None,
                "abandon_intent",
                FileStatus::ConflictCreate,
            ),
            (
                "102",
                "plain/Movie.strm",
                None,
                "abandon_intent",
                FileStatus::ConflictCreate,
            ),
            (
                "103",
                "blocked/Source.strm",
                Some("Retained.strm"),
                "retain_target",
                FileStatus::Active,
            ),
            (
                "104",
                "Source.strm",
                Some("plain/Target.strm"),
                "retain_source",
                FileStatus::Active,
            ),
            (
                "105",
                "missing/deep/Movie.strm",
                None,
                "abandon_intent",
                FileStatus::Deleted,
            ),
        ] {
            let file = intent(
                &pool,
                (task, account),
                id,
                source,
                target,
                FileCategory::Video,
                None,
            )
            .await;
            let bytes = owned(&fx, &file);
            match id {
                "101" => std::fs::write(outside.join("Movie.strm"), &bytes).unwrap(),
                "103" => {
                    std::fs::write(outside.join("Source.strm"), &bytes).unwrap();
                    std::fs::write(root.join("Retained.strm"), &bytes).unwrap();
                }
                "104" => std::fs::write(root.join(source), &bytes).unwrap(),
                _ => {}
            }
            pending.push((
                file.clone(),
                action,
                status,
                facts(&pool, file.id()).await,
                bytes,
            ));
        }
        let fx = held_restart(&pool, fx).await;
        let old = file_review(&fx, pending[0].0.id()).await;
        assert_eq!(old["review"]["source"]["state"], "foreign");
        assert_eq!(old["actions"], json!(["abandon_intent"]));
        assert_eq!(
            settle(&fx, pending[0].0.id(), &old, "retain_source")
                .await
                .0,
            409
        );
        std::fs::rename(root.join("blocked"), root.join("retained-blocker")).unwrap();
        symlink(&outside, root.join("blocked")).unwrap();
        assert_eq!(
            settle(&fx, pending[0].0.id(), &old, "abandon_intent")
                .await
                .0,
            409,
            "same target through a replacement symlink requires new evidence"
        );
        assert_eq!(
            media_files::get(&pool, pending[0].0.id())
                .await
                .unwrap()
                .unwrap(),
            pending[0].0
        );
        let mut replies = Vec::new();
        for (file, action, status, before, _) in &pending {
            let checked = file_review(&fx, file.id()).await;
            assert_eq!(checked["actions"], json!([action]));
            let (code, result) = settle(&fx, file.id(), &checked, action).await;
            assert_eq!(code, 200, "{result}");
            let saved = media_files::get(&pool, file.id()).await.unwrap().unwrap();
            assert_eq!(saved.status(), *status);
            assert_eq!(saved.pending_target_path(), None);
            assert_eq!(facts(&pool, file.id()).await, *before);
            replies.push((file.id(), checked, *action, result));
        }
        assert_eq!(
            std::fs::read(outside.join("Movie.strm")).unwrap(),
            pending[0].4
        );
        assert_eq!(
            std::fs::read(outside.join("Source.strm")).unwrap(),
            pending[2].4
        );
        assert_eq!(
            std::fs::read(root.join("Retained.strm")).unwrap(),
            pending[2].4
        );
        assert_eq!(
            std::fs::read(root.join("Source.strm")).unwrap(),
            pending[3].4
        );
        assert_eq!(std::fs::read_link(root.join("blocked")).unwrap(), outside);
        assert_eq!(
            std::fs::read_link(root.join("retained-blocker")).unwrap(),
            outside
        );
        assert_eq!(
            std::fs::read(outside.join("parent-note")).unwrap(),
            b"foreign parent object"
        );
        let plain_after = std::fs::symlink_metadata(root.join("plain")).unwrap();
        assert_eq!(
            (
                plain_after.ino(),
                plain_after.nlink(),
                plain_after.mtime(),
                plain_after.ctime()
            ),
            (
                plain_before.ino(),
                plain_before.nlink(),
                plain_before.mtime(),
                plain_before.ctime()
            )
        );
        assert!(!root.join("missing").exists());
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        assert_eq!(fx.storage.refresh_calls(), 0);
        intents::verify_restore(&pool).await.unwrap();
        let fx = held_restart(&pool, fx).await;
        for (id, checked, action, result) in &replies {
            assert_eq!(
                settle(&fx, *id, checked, action).await,
                (200, result.clone())
            );
        }
        let all = review(&fx.app).await;
        assert_eq!(all["ready"], true, "{all}");
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/admit",
                Some(TOKEN),
                Some(confirmation(&all))
            )
            .await
            .0,
            204
        );
        assert!(recovery::allowed(&pool).await.unwrap());
        assert_eq!(
            std::fs::read(outside.join("Movie.strm")).unwrap(),
            pending[0].4
        );
        assert_eq!(
            std::fs::read(outside.join("parent-note")).unwrap(),
            b"foreign parent object"
        );
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}
