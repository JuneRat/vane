//! Read-only browsing of the dedicated NAS media mount.
use super::*;
use std::io;
use vane_library_adapter::fsops::{EntryKind, RootDir, entry_kind, open_dir_below};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Browse {
    #[serde(default)]
    path: String,
}

#[derive(Serialize)]
pub(super) struct Listing {
    directories: Vec<String>,
    truncated: bool,
}

fn visible(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
        && name.trim() == name
}

fn list(root: &str, path: &str) -> io::Result<Listing> {
    let parts: Vec<_> = if path.is_empty() {
        vec![]
    } else {
        path.split('/').collect()
    };
    if path.len() > 4096 || parts.len() > 32 || !parts.iter().all(|p| visible(p)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let root = RootDir::open(root)?;
    let dir = open_dir_below(root.file(), &parts, false)?;
    let mut directories = Vec::new();
    let mut truncated = false;
    for (index, entry) in rustix::fs::Dir::read_from(&dir)?.enumerate() {
        if index >= 4096 || directories.len() >= 200 {
            truncated = true;
            break;
        }
        let entry = entry?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if visible(name) && entry_kind(&dir, name)? == Some(EntryKind::Directory) {
            directories.push(name.to_owned());
        }
    }
    directories.sort();
    Ok(Listing {
        directories,
        truncated,
    })
}

pub(super) async fn browse(
    State(state): State<Arc<AdminState>>,
    Query(query): Query<Browse>,
) -> ApiResult<Json<Listing>> {
    state
        .app
        .engine
        .blocking_fs
        .run(move || list("/media", &query.path))
        .await
        .map(Json)
        .map_err(|_| ApiError::bad_request("无法读取目录，请检查 /media 挂载、目录名称和读取权限"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_browser_to_visible_real_subdirectories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        std::fs::create_dir_all(dir.path().join("电影/精选")).unwrap();
        std::fs::create_dir(dir.path().join(".secret")).unwrap();
        std::fs::write(dir.path().join("file"), "").unwrap();
        std::os::unix::fs::symlink(dir.path().join("电影"), dir.path().join("alias")).unwrap();
        assert_eq!(list(root, "").unwrap().directories, ["电影"]);
        assert_eq!(list(root, "电影").unwrap().directories, ["精选"]);
        for invalid in [
            "../etc",
            "/etc",
            "电影/..",
            "alias/精选",
            "alias",
            ".secret",
            "电影//精选",
            "file",
            "missing",
        ] {
            assert!(list(root, invalid).is_err());
        }
        assert!(!dir.path().join("missing").exists());
    }
}
