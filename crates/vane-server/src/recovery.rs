//! Recovery / maintenance pause latch.
use crate::App;
use std::collections::BTreeMap;
use vane_db::repos::{self, recovery as store};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("backup recovery hold requires explicit recovery admission")]
    RecoveryAdmissionRequired,
    #[error("local root for sync task {0} is unavailable or symlinked")]
    LocalRootUnavailable(String),
    #[error("multiple sync tasks resolve to the same local root directory")]
    DuplicateLocalRoot,
    #[error("recovery storage unavailable")]
    Storage,
}

impl From<vane_db::DbError> for Error {
    fn from(_: vane_db::DbError) -> Self {
        Self::Storage
    }
}

pub async fn pause(app: &App) -> Result<store::Status, Error> {
    Ok(store::pause(&app.pool).await?)
}

/// Routine maintenance resume: clears `held` without rebinding mounts or
/// resetting derived missing/subtree state. Refuses active recovery holds.
pub async fn resume(app: &App) -> Result<store::Status, Error> {
    match store::resume(&app.pool).await? {
        store::ResumeOutcome::Resumed(status) => Ok(status),
        store::ResumeOutcome::RequiresRecoveryAdmission => Err(Error::RecoveryAdmissionRequired),
    }
}

/// Re-observe active sync task local root identities (so restored/remounted NAS
/// directories bind to their current device+inode), clear stale absence grace,
/// and release the maintenance pause latch.
pub async fn admit(app: &App) -> Result<store::Status, Error> {
    let mut conn = app.pool.acquire().await.map_err(|_| Error::Storage)?;
    let registered = repos::sync_tasks::roots_with_identities(&mut conn).await?;
    drop(conn);

    let mut claimed = BTreeMap::new();
    for owner in &registered {
        if owner.retired
            && let Some(identity) = owner.identity
            && claimed.insert(identity, owner.id).is_some()
        {
            return Err(Error::DuplicateLocalRoot);
        }
    }

    let mut observed = Vec::new();
    for owner in registered {
        if owner.retired && owner.identity.is_some() {
            continue;
        }
        let identity = app
            .engine
            .observe_root_identity(&owner.path)
            .await
            .map_err(|_| Error::LocalRootUnavailable(owner.path.clone()))?;
        if claimed
            .insert(identity, owner.id)
            .is_some_and(|other| other != owner.id)
        {
            return Err(Error::DuplicateLocalRoot);
        }
        observed.push((owner.id, identity));
    }

    store::admit(&app.pool, &observed).await.map_err(|error| {
        if error.to_string().contains("duplicate local root") {
            Error::DuplicateLocalRoot
        } else {
            Error::Storage
        }
    })
}
