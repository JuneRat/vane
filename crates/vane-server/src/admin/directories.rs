//! Authenticated, quota-governed directory browser. Never exposes file links.
use super::*;
use crate::{AccountDirectory, OrchestrationError, PgAccountDirectory};
use std::{collections::HashSet, future::Future};
use vane_core::{credentials::Credentials, enums::QuotaClass};
use vane_drivers::{DriverError, ErrorKind, PathNode};
use vane_sync::{Channel, Domain};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BrowseQuery {
    #[serde(default = "root_id")]
    parent_id: String,
    #[serde(default)]
    offset: u64,
    #[serde(default = "page_limit")]
    limit: u64,
}
fn root_id() -> String {
    "0".into()
}
fn page_limit() -> u64 {
    100
}

#[derive(Serialize)]
pub(super) struct Directory {
    pub id: String,
    pub name: String,
    pub path: String,
}
#[derive(Serialize)]
pub(super) struct Page {
    current: Directory,
    breadcrumbs: Vec<Directory>,
    directories: Vec<Directory>,
    next_offset: Option<String>,
}

fn upstream() -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "upstream",
        "网盘目录读取失败，请稍后重试或检查账号授权",
    )
}
fn segment(name: &str) -> bool {
    !name.contains(['/', '\\']) && validate_relative_path(name).is_ok()
}
fn breadcrumbs(chain: Vec<PathNode>, id: &str) -> ApiResult<Vec<Directory>> {
    if chain.len() > 128
        || chain.first().is_none_or(|n| n.cid != "0")
        || chain.last().is_none_or(|n| n.cid != id)
    {
        return Err(upstream());
    }
    let mut seen = HashSet::new();
    let mut path = String::new();
    let mut result = Vec::new();
    for (index, node) in chain.into_iter().enumerate() {
        if FileId::new(&node.cid).is_err() || !seen.insert(node.cid.clone()) {
            return Err(upstream());
        }
        if index > 0 {
            if !segment(&node.name) {
                return Err(upstream());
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

pub(super) async fn resolve(
    app: &App,
    account: AccountId,
    parent: &FileId,
) -> ApiResult<Vec<Directory>> {
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(account)
        .await?;
    if info.status != AccountStatus::Active {
        return Err(ApiError::conflict("账号不可用，请检查授权"));
    }
    let driver = app.drivers.get(info.driver_kind).ok_or_else(upstream)?;
    app.governor.configure(account, info.limits);
    app.governor.seed_cooldowns(
        account,
        info.sync_cooldown_until,
        info.playback_cooldown_until,
    );
    let chain = if parent.as_str() == "0" {
        vec![PathNode {
            cid: "0".into(),
            name: String::new(),
        }]
    } else {
        if !driver.capabilities().ancestor_chain {
            return Err(ApiError::bad_request(
                "driver does not support directory paths",
            ));
        }
        let driver = driver.as_ref();
        call(app, account, |creds| async move {
            driver.dir_ancestors(&creds, parent).await
        })
        .await?
    };
    breadcrumbs(chain, parent.as_str())
}

/// Every replay consumes a listing slot. Local quota refusal is kept separate
/// from an upstream 429, so it does not trip the cloud breaker or retry loop.
pub(super) async fn call<T, F, Fut>(app: &App, account: AccountId, op: F) -> ApiResult<T>
where
    F: Fn(Credentials) -> Fut,
    Fut: Future<Output = Result<T, DriverError>>,
{
    let result = app
        .tokens
        .call(account, |creds| async {
            match tokio::time::timeout(
                Duration::from_secs(3),
                app.governor
                    .acquire(account, Channel::List, QuotaClass::Incremental),
            )
            .await
            {
                Ok(Ok(())) => {}
                _ => {
                    return Ok(Err(ApiError::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "quota",
                        "目录浏览配额不足或处于冷却，请稍后重试",
                    )));
                }
            }
            let result = tokio::time::timeout(Duration::from_secs(30), op(creds))
                .await
                .map_err(|_| DriverError::Transport("directory request timed out".into()))?;
            match result {
                Ok(value) => {
                    app.governor.on_success(account, Domain::Sync);
                    Ok(Ok(value))
                }
                Err(error) => Err(error),
            }
        })
        .await;
    match result {
        Ok(value) => value,
        Err(OrchestrationError::Driver(DriverError::Upstream {
            kind: ErrorKind::RateLimited,
            ..
        })) => {
            app.governor.on_rate_limited(account, Domain::Sync);
            app.tokens
                .pause_sync(account)
                .await
                .map_err(|_| upstream())?;
            Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "upstream_quota",
                "网盘限流，已进入同步冷却",
            ))
        }
        Err(OrchestrationError::AccountUnavailable(_)) => {
            Err(ApiError::conflict("账号不可用，请检查授权或启用状态"))
        }
        Err(OrchestrationError::InCooldown { .. }) => Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "cooldown",
            "账号授权正在冷却，请稍后重试",
        )),
        Err(_) => Err(upstream()),
    }
}

pub(super) async fn browse(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Query(q): Query<BrowseQuery>,
) -> ApiResult<Json<Page>> {
    if !(1..=200).contains(&q.limit) {
        return Err(ApiError::bad_request("limit must be 1..200"));
    }
    let parent =
        FileId::new(&q.parent_id).map_err(|_| ApiError::bad_request("invalid parent_id"))?;
    let account = AccountId::from_uuid(id);
    account_repo::get(&state.app.pool, account)
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    let info = PgAccountDirectory::new(state.app.pool.clone())
        .info(account)
        .await?;
    if info.status != AccountStatus::Active {
        return Err(ApiError::conflict("账号不可用，请检查授权或启用状态"));
    }
    let driver = state
        .app
        .drivers
        .get(info.driver_kind)
        .ok_or_else(upstream)?;
    let driver = driver.as_ref();
    let parent = &parent;
    state.app.governor.configure(account, info.limits);
    state.app.governor.seed_cooldowns(
        account,
        info.sync_cooldown_until,
        info.playback_cooldown_until,
    );
    let chain = if parent.as_str() == "0" {
        vec![PathNode {
            cid: "0".into(),
            name: String::new(),
        }]
    } else {
        if !driver.capabilities().ancestor_chain {
            return Err(ApiError::bad_request(
                "driver does not support directory paths",
            ));
        }
        call(&state.app, account, |creds| async move {
            driver.dir_ancestors(&creds, parent).await
        })
        .await?
    };
    let breadcrumbs = breadcrumbs(chain, parent.as_str())?;
    let current = breadcrumbs.last().ok_or_else(upstream)?;
    let page = call(&state.app, account, |creds| async move {
        driver.list_dir(&creds, parent, q.offset, q.limit).await
    })
    .await?;
    if page.next_offset.is_some_and(|next| next <= q.offset) || page.entries.len() as u64 > q.limit
    {
        return Err(upstream());
    }
    let mut directories = Vec::new();
    let mut seen = HashSet::new();
    for entry in page.entries.into_iter().filter(|entry| entry.is_dir) {
        if &entry.parent_id != parent
            || &entry.file_id == parent
            || !segment(&entry.name)
            || !seen.insert(entry.file_id.clone())
        {
            return Err(upstream());
        }
        directories.push(Directory {
            id: entry.file_id.as_str().into(),
            path: format!("{}/{}", current.path.trim_end_matches('/'), entry.name),
            name: entry.name,
        });
    }
    Ok(Json(Page {
        current: Directory {
            id: current.id.clone(),
            name: current.name.clone(),
            path: current.path.clone(),
        },
        breadcrumbs,
        directories,
        next_offset: page.next_offset.map(|offset| offset.to_string()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_complete_safe_chains_become_paths() {
        let node = |id: &str, name: &str| PathNode {
            cid: id.into(),
            name: name.into(),
        };
        let chain = vec![node("0", ""), node("9223372036854775800", "电影")];
        let path = breadcrumbs(chain.clone(), "9223372036854775800").unwrap();
        assert_eq!(path[1].path, "/电影");
        assert!(breadcrumbs(chain, "123").is_err());
        for name in ["..", "", "a/b", "a\\b"] {
            assert!(breadcrumbs(vec![node("0", ""), node("1", name)], "1").is_err());
        }
        assert!(breadcrumbs(vec![node("0", ""), node("0", "loop")], "0").is_err());
    }
}
