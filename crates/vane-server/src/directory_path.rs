//! Quota-governed directory identity and ancestor validation.
use crate::{AccountDirectory, App, OrchestrationError, PgAccountDirectory};
use serde::Serialize;
use std::{collections::HashSet, time::Duration};
use vane_cloud::{account::AccountError, enums::AccountStatus};
use vane_core::{
    enums::QuotaClass,
    ids::{AccountId, FileId},
    path::validate_relative_path,
};
use vane_drivers::PathNode;
use vane_library_adapter::Channel;

#[derive(Debug, thiserror::Error)]
pub(crate) enum DirectoryError {
    #[error(transparent)]
    Account(#[from] AccountError),
    #[error(transparent)]
    Upstream(#[from] OrchestrationError),
    #[error("invalid directory chain")]
    Invalid,
    #[error("inactive account")]
    Inactive,
    #[error("directory paths unsupported")]
    Unsupported,
}

#[derive(Serialize)]
pub(crate) struct Directory {
    pub id: String,
    pub name: String,
    pub path: String,
}
pub(crate) fn segment(name: &str) -> bool {
    !name.contains(['/', '\\']) && validate_relative_path(name).is_ok()
}
pub(crate) fn breadcrumbs(
    chain: Vec<PathNode>,
    id: &str,
) -> Result<Vec<Directory>, DirectoryError> {
    if chain.len() > 128
        || chain.first().is_none_or(|n| n.cid != "0")
        || chain.last().is_none_or(|n| n.cid != id)
    {
        return Err(DirectoryError::Invalid);
    }
    let mut seen = HashSet::new();
    let mut path = String::new();
    let mut result = Vec::new();
    for (index, node) in chain.into_iter().enumerate() {
        if FileId::new(&node.cid).is_err() || !seen.insert(node.cid.clone()) {
            return Err(DirectoryError::Invalid);
        }
        if index > 0 {
            if !segment(&node.name) {
                return Err(DirectoryError::Invalid);
            }
            path.push('/');
            path.push_str(&node.name);
        }
        result.push(Directory {
            id: node.cid,
            name: if index == 0 {
                "网盘根目录".into()
            } else {
                node.name
            },
            path: if path.is_empty() {
                "/".into()
            } else {
                path.clone()
            },
        });
    }
    Ok(result)
}

pub(crate) async fn resolve_with_wait(
    app: &App,
    account: AccountId,
    parent: &FileId,
    admission_timeout: Duration,
) -> Result<Vec<Directory>, DirectoryError> {
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(account)
        .await?;
    if info.status() != AccountStatus::Active {
        return Err(DirectoryError::Inactive);
    }
    let driver = app
        .drivers
        .get(info.driver_kind())
        .ok_or(DirectoryError::Invalid)?;
    let chain = if parent.as_str() == "0" {
        vec![PathNode {
            cid: "0".into(),
            name: String::new(),
        }]
    } else {
        if !driver.capabilities().ancestor_chain {
            return Err(DirectoryError::Unsupported);
        }
        let driver = driver.as_ref();
        app.upstream
            .call(
                &info,
                Channel::List,
                QuotaClass::Incremental,
                admission_timeout,
                Duration::from_secs(30),
                |creds| async move { driver.dir_ancestors(&creds, parent).await },
            )
            .await?
    };
    breadcrumbs(chain, parent.as_str())
}
