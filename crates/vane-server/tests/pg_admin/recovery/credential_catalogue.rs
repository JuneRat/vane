//! Paired database/file verifier acceptance. Copying below is fixture setup,
//! not acceptance evidence for the still-pending production copy operation.
use super::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use vane_cloud::recovery_journal::Catalogue;

async fn verify(fx: &Fixture) -> std::process::Output {
    let env = fx.env.0.lock().unwrap().clone();
    tokio::task::spawn_blocking(move || {
        std::process::Command::new(env!("CARGO_BIN_EXE_vane"))
            .arg("verify-restore")
            .env_clear()
            .envs(env)
            .output()
            .unwrap()
    })
    .await
    .unwrap()
}
fn copy(fx: &Fixture, attempt: &Attempt, index: u32, bytes: &[u8]) {
    let path = format!(
        "{}/token-recovery/{}",
        fx.root(),
        attempt.target_name(index).unwrap()
    );
    std::fs::write(&path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[tokio::test]
#[ignore]
async fn recovery_catalogue_pairs_actual_prefixes_and_completion_across_readonly_and_restart() {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, bytes, prep) = fixture_prepared(&pool).await;
        let before = business(&pool).await;
        let source = format!("{}/token-recovery/{account}.pending", fx.root());
        let original = std::fs::metadata(&source).unwrap();
        store::prepare(&pool, &fx.app.key, &prep).await.unwrap();
        let a = next(&pool, &fx, &prep, &[]).await;
        store::attempt(&pool, &fx.app.key, &a).await.unwrap();
        copy(&fx, &a, 0, &[]);
        copy(&fx, &a, 1, &bytes[..31]);
        let catalogue = Catalogue::new(store::catalogue(&pool).await.unwrap()).unwrap();
        assert_eq!(
            vane_server::token::verify_journal_readonly_with_catalogue(
                std::path::Path::new(&fx.root()),
                fx.app.key.clone(),
                catalogue
            )
            .unwrap(),
            1
        );
        let output = verify(&fx).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            review(&fx.app).await["blockers"]["credential_preparations"],
            1
        );
        let fx = held_restart(&pool, fx).await;
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "GET",
                "/api/v1/recovery/credentials",
                Some(TOKEN),
                None
            )
            .await
            .1["accounts"],
            json!([account.as_uuid()])
        );
        // Register the second fixture attempt with actual prefix observations.
        let prior_layout = layout(&prep, std::slice::from_ref(&a), false);
        let mut observed = prior_layout;
        for (i, c) in observed.attempts[0].copies.iter_mut().enumerate() {
            let path = format!(
                "{}/token-recovery/{}",
                fx.root(),
                a.target_name(i as u32).unwrap()
            );
            let m = std::fs::metadata(&path).unwrap();
            let b = std::fs::read(&path).unwrap();
            let mut o = prep.snapshot().review.observation.sources[i].object.clone();
            o.device = m.dev().to_string();
            o.inode = m.ino().to_string();
            o.owner = m.uid().to_string();
            o.size = m.len().to_string();
            o.mode = m.mode() & 0o7777;
            o.modified_seconds = m.mtime().to_string();
            o.modified_nanos = m.mtime_nsec() as u32;
            o.changed_seconds = m.ctime().to_string();
            o.changed_nanos = m.ctime_nsec() as u32;
            c.object = Some(o);
            c.ciphertext_digest = Some(blake3::hash(&b).to_hex().to_string());
        }
        let input = journal::load(&pool, &fx.app.key, account)
            .await
            .unwrap()
            .input;
        let r = CopyReview::new(&input, &prep, std::slice::from_ref(&a), observed.clone()).unwrap();
        let b = Attempt::new(Uuid::now_v7(), &r, &prep, std::slice::from_ref(&a)).unwrap();
        store::attempt(&pool, &fx.app.key, &b).await.unwrap();
        copy(&fx, &b, 0, &bytes);
        copy(&fx, &b, 1, &bytes);
        observed.attempts.push(
            layout(&prep, std::slice::from_ref(&b), true)
                .attempts
                .remove(0),
        );
        let attempts = [a.clone(), b.clone()];
        let r = CopyReview::new(&input, &prep, &attempts, observed).unwrap();
        let c = Completion::new(Uuid::now_v7(), &r, &prep, &attempts).unwrap();
        store::complete(&pool, &fx.app.key, &c).await.unwrap();
        let output = verify(&fx).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // Publishing terminal references cannot silently clear old memory.
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                "/api/v1/recovery/review",
                Some(TOKEN),
                None
            )
            .await
            .0,
            409
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "GET",
                "/api/v1/recovery/credentials",
                Some(TOKEN),
                None
            )
            .await
            .1["accounts"],
            json!([account.as_uuid()])
        );
        let fx = held_restart(&pool, fx).await;
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "GET",
                "/api/v1/recovery/credentials",
                Some(TOKEN),
                None
            )
            .await
            .1["accounts"],
            json!([])
        );
        assert!(!recovery::allowed(&pool).await.unwrap());
        assert_eq!(business(&pool).await, before);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        let now = std::fs::metadata(&source).unwrap();
        assert_eq!(
            (
                original.dev(),
                original.ino(),
                original.len(),
                original.mtime_nsec(),
                original.ctime_nsec()
            ),
            (
                now.dev(),
                now.ino(),
                now.len(),
                now.mtime_nsec(),
                now.ctime_nsec()
            )
        );
        let partial = format!("{}/token-recovery/{}", fx.root(), a.target_name(1).unwrap());
        std::fs::write(&partial, &bytes[..32]).unwrap();
        assert!(!verify(&fx).await.status.success());
        assert_eq!(std::fs::read(partial).unwrap(), bytes[..32]);
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}
