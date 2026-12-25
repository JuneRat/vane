//! NAS-only browser credentials. Temporary passwords never authorize a session without rotation.
use super::*;
use crate::browser_sessions::Rejection;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use std::{fs, io::Write, path::Path};

static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
const FILE: &str = "admin.phc";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    password: String,
    temporary_password: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChangePassword {
    current_password: String,
    new_password: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChangeError {
    NotPasswordMode,
    Managed,
    InvalidCurrent,
    WeakNew,
    Busy,
    Unavailable,
}

// Keep the first-login flag and hash in one atomic file. Existing bare PHCs are permanent.
const TEMPORARY: &str = "temporary\n";
const ENV: &str = "VANE_ADMIN_PASSWORD";

fn managed() -> bool {
    std::env::var_os(ENV).is_some_and(|value| !value.is_empty())
}

fn read_hash(data: &Path) -> Result<Option<String>, ()> {
    let file = data.join(FILE);
    match fs::symlink_metadata(&file) {
        Ok(meta) if meta.is_file() => fs::read_to_string(file).map(Some).map_err(|_| ()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(()),
    }
}

pub(super) fn mode(data: &Path) -> &'static str {
    match read_hash(data) {
        Ok(None) => "token",
        Ok(Some(hash)) if hash.starts_with(TEMPORARY) => "temporary",
        _ if managed() => "managed",
        _ => "password",
    }
}

pub fn initialize(data: &Path) -> Result<(), &'static str> {
    if std::env::var_os("VANE_NAS_PASSWORD_MODE").is_none() && !managed() {
        return Ok(());
    }
    let password = std::env::var(ENV).ok();
    if managed() && password.is_none() {
        return Err("VANE_ADMIN_PASSWORD must be valid UTF-8");
    }
    if let Some(temporary) = initialize_file(data, password.as_deref())? {
        // Only the local startup console, never the application log store.
        eprintln!("Vane 首次登录临时密码: {temporary}");
    }
    Ok(())
}

fn initialize_file(data: &Path, supplied: Option<&str>) -> Result<Option<String>, &'static str> {
    let failure =
        "cannot initialize admin.phc; check the data mount, permissions and password file";
    let existing = read_hash(data).map_err(|_| failure)?;
    if let Some(password) = supplied.filter(|s| !s.is_empty()) {
        if !valid_length(password) {
            return Err(
                "VANE_ADMIN_PASSWORD requires at least 8 non-blank characters and at most 512 bytes",
            );
        }
        if let Some(hash) = existing.as_deref() {
            let temporary = hash.starts_with(TEMPORARY);
            if matches_hash(hash.strip_prefix(TEMPORARY).unwrap_or(hash), password)
                .map_err(|_| failure)?
            {
                if temporary {
                    return Err("VANE_ADMIN_PASSWORD must differ from the temporary password");
                }
                return Ok(None);
            }
        }
        write_hash(data, password, false).map_err(|_| failure)?;
        return Ok(None);
    }
    if let Some(hash) = existing {
        PasswordHash::new(hash.strip_prefix(TEMPORARY).unwrap_or(&hash)).map_err(|_| failure)?;
        return Ok(None);
    }
    let password = format!("{:032x}", rand::random::<u128>());
    write_hash(data, &password, true).map_err(|_| failure)?;
    Ok(Some(password))
}

fn write_hash(data: &Path, password: &str, temporary: bool) -> Result<(), ()> {
    let salt = SaltString::encode_b64(&rand::random::<[u8; 16]>()).map_err(|_| ())?;
    let encoded = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|_| ())?
        .to_string();
    let mut tmp = tempfile::NamedTempFile::new_in(data).map_err(|_| ())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| ())?;
    }
    if temporary {
        tmp.write_all(TEMPORARY.as_bytes()).map_err(|_| ())?;
    }
    tmp.write_all(encoded.as_bytes())
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|_| ())?;
    let file = data.join(FILE);
    if !temporary {
        tmp.persist(file).map_err(|_| ())?;
    } else {
        tmp.persist_noclobber(file).map_err(|_| ())?;
    }
    Ok(())
}

pub(super) const MIN_PASSWORD_CHARS: usize = 8;

fn valid_length(password: &str) -> bool {
    password.len() <= 512 && password.trim().chars().count() >= MIN_PASSWORD_CHARS
}

fn matches_hash(hash: &str, password: &str) -> Result<bool, ()> {
    let parsed = PasswordHash::new(hash).map_err(|_| ())?;
    match Argon2::default().verify_password(password.as_bytes(), &parsed) {
        Ok(()) => Ok(true),
        Err(argon2::password_hash::Error::Password) => Ok(false),
        Err(_) => Err(()),
    }
}

fn verify(data: &Path, login: Login) -> Result<(), Rejection> {
    let hash = read_hash(data)
        .map_err(|_| Rejection::Unavailable)?
        .ok_or(Rejection::Unauthorized)?;
    if !valid_length(&login.password) {
        return Err(Rejection::Unauthorized);
    }
    match (hash.strip_prefix(TEMPORARY), login.temporary_password) {
        (Some(phc), Some(current)) if current != login.password && !managed() => {
            if !matches_hash(phc, &current).map_err(|_| Rejection::Unavailable)? {
                return Err(Rejection::Unauthorized);
            }
            write_hash(data, &login.password, false).map_err(|_| Rejection::Unavailable)
        }
        (None, None)
            if matches_hash(&hash, &login.password).map_err(|_| Rejection::Unavailable)? =>
        {
            Ok(())
        }
        _ => Err(Rejection::Unauthorized),
    }
}

fn rotate(data: &Path, body: ChangePassword, managed: bool) -> Result<(), ChangeError> {
    if managed {
        return Err(ChangeError::Managed);
    }
    if !valid_length(&body.new_password) || body.new_password == body.current_password {
        return Err(ChangeError::WeakNew);
    }
    let hash = read_hash(data)
        .map_err(|_| ChangeError::Unavailable)?
        .filter(|hash| !hash.starts_with(TEMPORARY))
        .ok_or(ChangeError::NotPasswordMode)?;
    if body.current_password.len() > 512
        || !matches_hash(&hash, &body.current_password).map_err(|_| ChangeError::Unavailable)?
    {
        return Err(ChangeError::InvalidCurrent);
    }
    write_hash(data, &body.new_password, false).map_err(|_| ChangeError::Unavailable)
}

/// Offline CLI reset. Never follows symlinks.
pub fn reset_file(data: &Path) -> Result<bool, &'static str> {
    let file = data.join(FILE);
    let meta = match fs::symlink_metadata(&file) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("cannot inspect admin password file"),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("refusing to remove non-regular admin password file");
    }
    fs::remove_file(&file).map_err(|_| "cannot remove admin password file")?;
    Ok(true)
}

pub(super) async fn authenticate(
    req: &mut Request,
    data: std::path::PathBuf,
) -> Result<(), Rejection> {
    let bytes = axum::body::to_bytes(std::mem::take(req.body_mut()), 4096)
        .await
        .map_err(|_| Rejection::Unauthorized)?;
    let login: Login = serde_json::from_slice(&bytes).map_err(|_| Rejection::Unauthorized)?;
    let permit = LIMIT.try_acquire().map_err(|_| Rejection::Capacity)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify(&data, login)
    })
    .await
    .map_err(|_| Rejection::Unavailable)?
}

pub(super) async fn change(
    data: std::path::PathBuf,
    body: ChangePassword,
) -> Result<(), ChangeError> {
    let permit = LIMIT.try_acquire().map_err(|_| ChangeError::Busy)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        rotate(&data, body, managed())
    })
    .await
    .map_err(|_| ChangeError::Unavailable)?
}

#[cfg(test)]
mod tests {
    use super::*;
    fn login(data: &Path, password: &str, temporary: Option<&str>) -> Result<(), Rejection> {
        verify(
            data,
            Login {
                password: password.into(),
                temporary_password: temporary.map(String::from),
            },
        )
    }

    #[test]
    fn temporary_requires_rotation_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let temp = initialize_file(data, None).unwrap().unwrap();
        assert_eq!(mode(data), "temporary");
        assert_eq!(initialize_file(data, Some("")), Ok(None));
        assert!(login(data, &temp, None).is_err());
        assert!(login(data, &temp, Some(&temp)).is_err());
        assert!(login(data, "short", Some(&temp)).is_err());
        assert!(login(data, "fixture8", Some("incorrect")).is_err());
        assert!(initialize_file(data, Some(&temp)).is_err());
        login(data, "fixture8", Some(&temp)).unwrap();
        assert!(login(data, "another-password", Some(&temp)).is_err());
        assert!(login(data, &temp, None).is_err());
        login(data, "fixture8", None).unwrap();
        let hash = read_hash(data).unwrap().unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(!hash.contains("fixture8") && !hash.contains(&temp));
    }

    #[test]
    fn supplied_password_is_persistent_and_invalid_values_never_replace_it() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        assert!(initialize_file(data, Some("  short ")).is_err());
        assert!(read_hash(data).unwrap().is_none());
        assert_eq!(initialize_file(data, Some("fixture-password")), Ok(None));
        let original = read_hash(data).unwrap();
        initialize_file(data, Some("fixture-password")).unwrap();
        assert!(initialize_file(data, Some("weak")).is_err());
        assert_eq!(original, read_hash(data).unwrap());
        let change = |current: &str, new: &str, managed| {
            rotate(
                data,
                ChangePassword {
                    current_password: current.into(),
                    new_password: new.into(),
                },
                managed,
            )
        };
        assert_eq!(
            change("fixture-password", "another-password", true),
            Err(ChangeError::Managed)
        );
        initialize_file(data, Some("reset-password")).unwrap();
        assert_eq!(initialize_file(data, None), Ok(None));
        assert!(login(data, "fixture-password", None).is_err());
        login(data, "reset-password", None).unwrap();
        assert_eq!(
            change("invalid", "rotate99", false),
            Err(ChangeError::InvalidCurrent)
        );
        for weak in ["一二三四五六七", "reset-password"] {
            assert_eq!(
                change("reset-password", weak, false),
                Err(ChangeError::WeakNew)
            );
        }
        change("reset-password", "rotate99", false).unwrap();
        login(data, "rotate99", None).unwrap();
        assert_eq!(reset_file(tmp.path()), Ok(true));
        assert_eq!(reset_file(tmp.path()), Ok(false));
        #[cfg(unix)]
        {
            let target = tmp.path().join("other");
            fs::write(&target, "keep").unwrap();
            std::os::unix::fs::symlink(&target, tmp.path().join(FILE)).unwrap();
            assert!(initialize_file(data, Some("fixture-password")).is_err());
            assert!(reset_file(tmp.path()).is_err());
            assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
        }
    }
}
