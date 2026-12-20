//! Safe browsing and subdirectory creation under the dedicated NAS media mount.
use super::*;
use std::io;
use vane_library_adapter::fsops::{EntryKind, RootDir, entry_kind, open_dir_below};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Browse {
    #[serde(default)]
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateDir {
    #[serde(default)]
    parent: String,
    name: String,
}

#[derive(Serialize)]
pub(super) struct Listing {
    directories: Vec<String>,
    truncated: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct CreatedDir {
    path: String,
    absolute_path: String,
}

fn visible(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
        && name.trim() == name
}

fn creatable_name(name: &str) -> bool {
    visible(name)
        && name.len() <= 128
        && !name.contains([':', '*', '?', '"', '<', '>', '|'])
        && !name.ends_with('.')
}

fn create_subdir(root: &str, parent: &str, name: &str) -> io::Result<CreatedDir> {
    if !creatable_name(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let parts: Vec<_> = if parent.is_empty() {
        vec![]
    } else {
        parent.split('/').collect()
    };
    if parent.len() > 4096 || parts.len() >= 32 || !parts.iter().all(|p| visible(p)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let root = RootDir::open(root)?;
    let dir = open_dir_below(root.file(), &parts, false)?;
    if entry_kind(&dir, name)?.is_some() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    rustix::fs::mkdirat(&dir, name, rustix::fs::Mode::from_raw_mode(0o755))
        .map_err(io::Error::from)?;
    let rel = if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    };
    Ok(CreatedDir {
        absolute_path: format!("/media/{rel}"),
        path: rel,
    })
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

pub(super) async fn create_dir(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<CreateDir>,
) -> ApiResult<(StatusCode, Json<CreatedDir>)> {
    let parent = body.parent;
    let name = body.name.trim().to_owned();
    let created = state
        .app
        .engine
        .blocking_fs
        .run(move || create_subdir("/media", &parent, &name))
        .await
        .map_err(|err| match err.kind() {
            io::ErrorKind::InvalidInput => {
                ApiError::bad_request("目录名无效，请使用不含斜杠或特殊字符的单级名称")
            }
            io::ErrorKind::AlreadyExists => ApiError::conflict("同名目录或文件已存在"),
            io::ErrorKind::PermissionDenied => {
                ApiError::bad_request("无权在 /media 下创建目录，请检查挂载权限与 PUID/PGID")
            }
            _ => ApiError::bad_request("无法创建目录，请检查 /media 挂载与目录状态"),
        })?;
    Ok((StatusCode::CREATED, Json(created)))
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

    #[test]
    fn create_subdir_rejects_traversal_symlinks_and_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let created = create_subdir(root, "", "Movies").unwrap();
        assert_eq!(created.path, "Movies");
        assert_eq!(created.absolute_path, "/media/Movies");
        assert!(dir.path().join("Movies").is_dir());

        let nested = create_subdir(root, "Movies", "4K").unwrap();
        assert_eq!(nested.path, "Movies/4K");
        assert_eq!(nested.absolute_path, "/media/Movies/4K");

        // Duplicate dir or existing file returns AlreadyExists without clobbering.
        assert_eq!(
            create_subdir(root, "", "Movies").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        std::fs::write(dir.path().join("existing"), b"keep").unwrap();
        assert_eq!(
            create_subdir(root, "", "existing").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(dir.path().join("existing")).unwrap(), b"keep");

        // Symlink parent and invalid names are rejected.
        std::os::unix::fs::symlink(dir.path().join("Movies"), dir.path().join("link")).unwrap();
        assert!(create_subdir(root, "link", "Sub").is_err());
        for bad in ["", "..", ".hidden", "a/b", "a\\b", "bad:name", "end."] {
            assert!(create_subdir(root, "", bad).is_err(), "{bad}");
        }
    }
}
