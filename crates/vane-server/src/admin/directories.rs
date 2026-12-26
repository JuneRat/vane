//! Authenticated, quota-governed directory browser. Never exposes file links.
use super::*;
use crate::directory_path::{Directory, DirectoryError, breadcrumbs, resolve_with_wait, segment};
use crate::{AccountDirectory, PgAccountDirectory};
use std::collections::HashSet;
use vane_core::enums::QuotaClass;
use vane_drivers::PathNode;
use vane_library_adapter::Channel;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BrowseQuery {
    #[serde(default = "root_id")]
    parent_id: String,
    #[serde(default)]
    include_files: bool,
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
struct BrowserFile {
    id: String,
    name: String,
    size_bytes: String,
}

#[derive(Serialize)]
pub(super) struct Page {
    can_create_directory: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<BrowserFile>>,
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
pub(super) async fn resolve(
    app: &App,
    account: AccountId,
    parent: &FileId,
) -> ApiResult<Vec<Directory>> {
    Ok(resolve_with_wait(app, account, parent, Duration::from_secs(3)).await?)
}

impl From<DirectoryError> for ApiError {
    fn from(error: DirectoryError) -> Self {
        match error {
            DirectoryError::Account(e) => e.into(),
            DirectoryError::Upstream(e) => upstream_call_error(e),
            DirectoryError::Invalid => upstream(),
            DirectoryError::Inactive => ApiError::conflict("账号不可用，请检查授权"),
            DirectoryError::Unsupported => {
                ApiError::bad_request("driver does not support directory paths")
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Create {
    parent_id: String,
    parent_path: String,
    name: String,
}

fn valid_folder(name: &str) -> bool {
    segment(name)
        && name.len() <= 255
        && name.trim() == name
        && !name.ends_with('.')
        && !name.contains([':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
}

pub(super) async fn create(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<Create>,
) -> ApiResult<Json<Directory>> {
    if !valid_folder(&body.name) {
        return Err(ApiError::bad_request("请填写一个有效的文件夹名称"));
    }
    let parent =
        FileId::new(&body.parent_id).map_err(|_| ApiError::bad_request("invalid parent_id"))?;
    let account = AccountId::from_uuid(id);
    let app = &state.app;
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(account)
        .await?;
    let provider = app.provider(info.driver_kind().as_str());
    let adapter = provider
        .organizer
        .ok_or_else(|| ApiError::bad_request("当前网盘不支持新建目录"))?;
    let chain = resolve(app, account, &parent).await?;
    let current = chain.last().ok_or_else(upstream)?;
    if current.path != body.parent_path || chain.len() >= 128 {
        return Err(ApiError::conflict("父目录已变化或目录层级过深，请刷新核对"));
    }
    let request = adapter.create_directory(parent, body.name.clone());
    let receipt = app
        .upstream
        .mutate(
            &info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_secs(3),
            Duration::from_secs(30),
            |creds| {
                let request = request.clone();
                async move {
                    request
                        .send(&creds, || async {
                            vane_db::repos::recovery::require(&app.pool)
                                .await
                                .map_err(|_| DriverError::AdmissionDenied)
                        })
                        .await
                }
            },
        )
        .await
        .map_err(super::upstream_call_error)?;
    let id = receipt.created_id.ok_or_else(upstream)?;
    if chain.iter().any(|d| d.id == id.as_str()) {
        return Err(upstream());
    }
    Ok(Json(Directory {
        id: id.as_str().into(),
        path: format!("{}/{}", current.path.trim_end_matches('/'), body.name),
        name: body.name,
    }))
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
    if info.status() != AccountStatus::Active {
        return Err(ApiError::conflict("账号不可用，请检查授权或启用状态"));
    }
    super::tasks::require_sync(&state.app, info.driver_kind().as_str(), false)?;
    let driver = state
        .app
        .drivers
        .get(info.driver_kind())
        .ok_or_else(upstream)?;
    let driver = driver.as_ref();
    let parent = &parent;
    if parent.as_str() != "0" && !driver.capabilities().ancestor_chain {
        return Err(ApiError::bad_request(
            "driver does not support directory paths",
        ));
    }
    let (page, path) = state
        .app
        .upstream
        .call(
            &info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_secs(3),
            Duration::from_secs(30),
            |creds| async move {
                driver
                    .list_dir_with_path(&creds, parent, q.offset, q.limit)
                    .await
            },
        )
        .await
        .map_err(super::upstream_call_error)?;
    if page.next_offset.is_some_and(|next| next <= q.offset) || page.entries.len() as u64 > q.limit
    {
        return Err(upstream());
    }
    let chain = if parent.as_str() == "0" {
        vec![PathNode {
            cid: "0".into(),
            name: String::new(),
        }]
    } else if !path.is_empty() {
        path
    } else {
        state
            .app
            .upstream
            .call(
                &info,
                Channel::List,
                QuotaClass::Incremental,
                Duration::from_secs(3),
                Duration::from_secs(30),
                |creds| async move { driver.dir_ancestors(&creds, parent).await },
            )
            .await
            .map_err(super::upstream_call_error)?
    };
    let breadcrumbs = breadcrumbs(chain, parent.as_str())?;
    let current = breadcrumbs.last().ok_or_else(upstream)?;
    let mut files = Vec::new();
    let mut directories = Vec::new();
    let mut seen = HashSet::new();
    for entry in page
        .entries
        .into_iter()
        .filter(|entry| entry.is_dir || q.include_files)
    {
        if &entry.parent_id != parent
            || &entry.file_id == parent
            || !segment(&entry.name)
            || !seen.insert(entry.file_id.clone())
        {
            return Err(upstream());
        }
        if !entry.is_dir {
            files.push(BrowserFile {
                id: entry.file_id.as_str().into(),
                name: entry.name,
                size_bytes: entry.size_bytes.to_string(),
            });
            continue;
        }
        directories.push(Directory {
            id: entry.file_id.as_str().into(),
            path: format!("{}/{}", current.path.trim_end_matches('/'), entry.name),
            name: entry.name,
        });
    }
    Ok(Json(Page {
        can_create_directory: state
            .app
            .provider(info.driver_kind().as_str())
            .capabilities()
            .create_directory,
        files: q.include_files.then_some(files),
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
    fn creation_is_limited_to_a_single_safe_segment() {
        for invalid in [
            "",
            "..",
            ".",
            "/",
            "a/b",
            "a\\b",
            " x",
            "x.",
            "a:b",
            "x\n",
            &"长".repeat(86),
        ] {
            assert!(!valid_folder(invalid));
        }
        assert!(valid_folder("电影 2026"));
    }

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
