//! Recovery composition: business checks precede the short persistent admission.
//! Observations establish current bindings, never historical causality.
use crate::{AccountDirectory, App, PgAccountDirectory};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;
use vane_core::{
    enums::{AccountStatus, QuotaClass},
    ids::AccountId,
};
use vane_db::repos::{self, recovery as store};
use vane_media::control::{MediaControl, VideoQuery};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("recovery is not awaiting admission")]
    NotHeld,
    #[error("recovery observation is incomplete or has changed")]
    Changed,
    #[error("recovery review is already in progress")]
    Busy,
    #[error("recovery storage unavailable")]
    Storage,
}
impl From<vane_db::DbError> for Error {
    fn from(_: vane_db::DbError) -> Self {
        Self::Storage
    }
}

#[derive(Serialize)]
pub struct Review {
    pub epoch: Uuid,
    pub ready: bool,
    pub blockers: BTreeMap<String, u64>,
    pub issues: Vec<Value>,
    pub evidence_hash: Option<String>,
    #[serde(skip)]
    snapshot: Value,
    #[serde(skip)]
    observed: Vec<Value>,
}
async fn snapshot(app: &App) -> Result<Value, Error> {
    let mut connection = app.pool.acquire().await.map_err(|_| Error::Storage)?;
    Ok(store::snapshot(&mut connection).await?)
}

async fn verify_journal(
    app: &App,
) -> Result<vane_cloud::recovery_journal::DirectoryIdentity, Error> {
    let catalogue = vane_cloud::recovery_journal::Catalogue::new(
        repos::credential_recovery_dispositions::catalogue(&app.pool).await?,
    )
    .map_err(|_| Error::Changed)?;
    app.tokens
        .verify_current_journal(&app.engine.blocking_fs, catalogue)
        .await
        .map_err(|_| Error::Changed)
}

pub async fn review(app: &Arc<App>) -> Result<Review, Error> {
    let _slot = app.recovery_review.try_acquire().map_err(|_| Error::Busy)?;
    tokio::time::timeout(Duration::from_secs(90), inspect(app))
        .await
        .map_err(|_| Error::Changed)?
}

async fn inspect(app: &Arc<App>) -> Result<Review, Error> {
    let state = store::status(&app.pool)
        .await?
        .filter(|s| s.held)
        .ok_or(Error::NotHeld)?;
    let journal_identity = verify_journal(app).await?;
    let before = snapshot(app).await?;
    let blockers: BTreeMap<String, u64> =
        serde_json::from_value(before["blockers"].clone()).map_err(|_| Error::Storage)?;
    let mut result = Review {
        epoch: state.epoch,
        ready: false,
        blockers,
        issues: vec![],
        evidence_hash: None,
        snapshot: before,
        observed: vec![json!({"credential_directory":journal_identity})],
    };
    if app.tokens.pending_count() > 0 {
        result.blockers.insert(
            "credential_journal".into(),
            app.tokens.pending_count() as u64,
        );
    }
    if result.blockers.values().any(|n| *n > 0) {
        return Ok(result);
    }
    repos::organizer_recovery::verify(&app.pool).await?;
    repos::credential_recovery_authorizations::verify_restore(&app.pool)
        .await
        .map_err(|_| Error::Changed)?;
    repos::credential_recovery_dispositions::verify_restore(&app.pool)
        .await
        .map_err(|_| Error::Changed)?;
    repos::library_intent_recovery::verify_restore(&app.pool)
        .await
        .map_err(|_| Error::Changed)?;
    repos::library_requests::verify_restore(&app.pool)
        .await
        .map_err(|_| Error::Changed)?;
    repos::library_observations::verify_restore(&app.pool).await?;
    // Bound configuration size before loading it, then use validated domain constructors.
    let tasks = repos::sync_tasks::list(&app.pool).await?;
    let rules = repos::organizer::list(&app.pool).await?;
    let mut accounts = BTreeSet::new();
    for task in &tasks {
        if task.retired_at().is_none() {
            accounts.insert(task.account_id().as_uuid());
        }
    }
    for rule in &rules {
        rule.rule()?;
        accounts.insert(rule.account_id);
    }
    for account in accounts {
        if probe_account(app, AccountId::from_uuid(account))
            .await
            .is_err()
        {
            result.issues.push(
                json!({"kind":"account","id":account,"code":"identity_or_credentials_unverified"}),
            );
        }
    }
    if !result.issues.is_empty() {
        return Ok(result);
    }
    for task in tasks.into_iter().filter(|t| t.retired_at().is_none()) {
        let check = async {
            root(
                app,
                task.account_id().as_uuid(),
                task.remote_root_id().as_str(),
                task.remote_root_path().as_str(),
            )
            .await?;
            // RootDir uses no-follow directory opens. Metadata identifies the
            // current mount object; materialization still checks each owned file.
            let _root = app
                .engine
                .open_root(task.local_root().as_str())
                .await
                .map_err(|_| Error::Changed)?;
            let path = task.local_root().as_str().to_owned();
            let identity = app
                .engine
                .blocking_fs
                .run(move || {
                    use std::os::unix::fs::MetadataExt;
                    let m = std::fs::symlink_metadata(path)?;
                    Ok::<_, std::io::Error>((m.dev(), m.ino()))
                })
                .await
                .map_err(|_| Error::Changed)?;
            result.observed.push(json!({
                "task":task.id().as_uuid(),
                "device":identity.0.to_string(),
                "inode":identity.1.to_string()
            }));
            for binding in repos::media_servers::bindings_for_task(&app.pool, task.id()).await? {
                let row = repos::media_servers::get(
                    &app.pool,
                    vane_core::ids::MediaServerId::from_uuid(binding.media_server_id),
                )
                .await?
                .ok_or(Error::Changed)?;
                let server = row.into_domain(&app.key)?;
                let query = VideoQuery::new(binding.library_id.as_deref(), 0, 1)
                    .map_err(|_| Error::Changed)?;
                if server.enabled() {
                    let permit = app
                        .media_control
                        .admit(server.id())
                        .await
                        .map_err(|_| Error::Changed)?;
                    app.media_control
                        .videos(&permit, &server, &query)
                        .await
                        .map_err(|_| Error::Changed)?;
                }
            }
            Ok::<_, Error>(())
        }
        .await;
        if check.is_err() {
            result.issues.push(json!({"kind":"task","id":task.id().as_uuid(),"code":"root_or_media_binding_unverified"}));
        }
    }
    for rule in rules {
        let check = async {
            root(
                app,
                rule.account_id,
                &rule.source_dir_id,
                &rule.source_dir_path,
            )
            .await?;
            root(
                app,
                rule.account_id,
                &rule.target_dir_id,
                &rule.target_dir_path,
            )
            .await?;
            if let (Some(id), Some(path)) = (&rule.trash_dir_id, &rule.trash_dir_path) {
                root(app, rule.account_id, id, path).await?;
            }
            Ok::<_, Error>(())
        }
        .await;
        if check.is_err() {
            result.issues.push(
                json!({"kind":"organizer_rule","id":rule.id,"code":"root_binding_unverified"}),
            );
        }
    }
    if snapshot(app).await? != result.snapshot {
        return Err(Error::Changed);
    }
    if verify_journal(app).await? != journal_identity {
        return Err(Error::Changed);
    }
    result.ready = result.issues.is_empty();
    if result.ready {
        let value = json!({"version":1,"epoch":result.epoch,"snapshot":result.snapshot,"roots":result.observed,"policy":crate::library::revision(app)});
        result.evidence_hash = Some(
            blake3::hash(value.to_string().as_bytes())
                .to_hex()
                .to_string(),
        );
    }
    Ok(result)
}

async fn probe_account(app: &App, id: AccountId) -> Result<(), Error> {
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(id)
        .await
        .map_err(|_| Error::Changed)?;
    if info.status() != AccountStatus::Active {
        return Err(Error::Changed);
    }
    let expected = repos::account_auth::identity(&app.pool, id)
        .await?
        .ok_or(Error::Changed)?;
    let driver = app.drivers.get(info.driver_kind()).ok_or(Error::Changed)?;
    let observed = app
        .upstream
        .call(
            &info,
            vane_sync::Channel::List,
            QuotaClass::Incremental,
            Duration::from_secs(3),
            Duration::from_secs(15),
            |credentials| {
                let driver = driver.clone();
                async move { driver.probe(&credentials).await }
            },
        )
        .await
        .map_err(|_| Error::Changed)?;
    if observed.user_id != expected {
        return Err(Error::Changed);
    }
    Ok(())
}
async fn root(app: &App, account: Uuid, id: &str, path: &str) -> Result<(), Error> {
    let reader = crate::library::CloudReader::new(app, account)
        .await
        .map_err(|_| Error::Changed)?;
    vane_cloud::verify(&reader, id, path, id, "")
        .await
        .map_err(|_| Error::Changed)
}

pub async fn admit(app: &Arc<App>, epoch: Uuid, hash: &str) -> Result<(), Error> {
    let _slot = app.recovery_review.try_acquire().map_err(|_| Error::Busy)?;
    if let Some(state) = store::status(&app.pool).await?
        && state.epoch == epoch
        && !state.held
        && state.evidence_hash.as_deref() == Some(hash)
    {
        return Ok(());
    }
    let fresh = tokio::time::timeout(Duration::from_secs(90), inspect(app))
        .await
        .map_err(|_| Error::Changed)??;
    if fresh.epoch != epoch || !fresh.ready || fresh.evidence_hash.as_deref() != Some(hash) {
        return Err(Error::Changed);
    }
    let evidence = json!({"version":1,"hash":hash,"roots":fresh.observed,"acknowledgement":"current_bindings_and_unsettled_work_reviewed"});
    store::admit(&app.pool, epoch, &fresh.snapshot, hash, &evidence).await?;
    Ok(())
}
