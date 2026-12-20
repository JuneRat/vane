//! NAS-only browser credentials. The setup code never authorizes API calls.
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
    setup_code: Option<String>,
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
    InvalidCurrent,
    WeakNew,
    Busy,
    Unavailable,
}

fn setup_code_env() -> Option<String> {
    std::env::var("VANE_SETUP_CODE")
        .ok()
        .filter(|v| !v.is_empty())
}

pub(super) fn mode(data: &Path) -> &'static str {
    match data.join(FILE).try_exists() {
        Ok(true) => "password",
        Ok(false) => {
            if setup_code_env().is_some() {
                "setup"
            } else {
                "token"
            }
        }
        Err(_) => {
            if setup_code_env().is_some() {
                "password"
            } else {
                "token"
            }
        }
    }
}

fn write_hash(data: &Path, password: &str, replace: bool) -> Result<(), ()> {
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
    tmp.write_all(encoded.as_bytes())
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|_| ())?;
    let file = data.join(FILE);
    if replace {
        tmp.persist(file).map_err(|_| ())?;
    } else {
        tmp.persist_noclobber(file).map_err(|_| ())?;
    }
    Ok(())
}

fn verify(data: &Path, login: Login, code: Option<&str>) -> Result<(), Rejection> {
    let file = data.join(FILE);
    if login.password.len() > 512 || login.password.trim().chars().count() < 12 {
        return Err(Rejection::Unauthorized);
    }
    let hash = match fs::read_to_string(&file) {
        Ok(hash) => hash,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let code = code.ok_or(Rejection::Unauthorized)?;
            let supplied = login.setup_code.ok_or(Rejection::Unauthorized)?;
            if code.trim().len() < 16
                || blake3::hash(supplied.as_bytes()) != blake3::hash(code.as_bytes())
                || login.password == code
            {
                return Err(Rejection::Unauthorized);
            }
            write_hash(data, &login.password, false).map_err(|()| Rejection::Unavailable)?;
            return Ok(());
        }
        Err(_) => return Err(Rejection::Unavailable),
    };
    if login.setup_code.is_some() {
        return Err(Rejection::Unauthorized);
    }
    let parsed = PasswordHash::new(&hash).map_err(|_| Rejection::Unavailable)?;
    Argon2::default()
        .verify_password(login.password.as_bytes(), &parsed)
        .map_err(|_| Rejection::Unauthorized)
}

fn change_with_code(
    data: &Path,
    body: ChangePassword,
    code: Option<&str>,
) -> Result<(), ChangeError> {
    if body.new_password.len() > 512
        || body.new_password.trim().chars().count() < 12
        || code.is_some_and(|c| body.new_password == c)
        || body.new_password == body.current_password
    {
        return Err(ChangeError::WeakNew);
    }
    if body.current_password.len() > 512 {
        return Err(ChangeError::InvalidCurrent);
    }
    let file = data.join(FILE);
    let hash = match fs::read_to_string(&file) {
        Ok(hash) => hash,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ChangeError::NotPasswordMode);
        }
        Err(_) => return Err(ChangeError::Unavailable),
    };
    let parsed = PasswordHash::new(&hash).map_err(|_| ChangeError::Unavailable)?;
    Argon2::default()
        .verify_password(body.current_password.as_bytes(), &parsed)
        .map_err(|_| ChangeError::InvalidCurrent)?;
    write_hash(data, &body.new_password, true).map_err(|()| ChangeError::Unavailable)
}

/// Offline CLI reset: remove a regular `admin.phc` in `data` so the operator
/// can set a new password with `VANE_SETUP_CODE`. Never follows symlinks.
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
    let code = setup_code_env();
    let bytes = axum::body::to_bytes(std::mem::take(req.body_mut()), 4096)
        .await
        .map_err(|_| Rejection::Unauthorized)?;
    let login: Login = serde_json::from_slice(&bytes).map_err(|_| Rejection::Unauthorized)?;
    let permit = LIMIT.try_acquire().map_err(|_| Rejection::Capacity)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify(&data, login, code.as_deref())
    })
    .await
    .map_err(|_| Rejection::Unavailable)?
}

pub(super) async fn change(
    data: std::path::PathBuf,
    body: ChangePassword,
) -> Result<(), ChangeError> {
    let code = setup_code_env();
    let permit = LIMIT.try_acquire().map_err(|_| ChangeError::Busy)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        change_with_code(&data, body, code.as_deref())
    })
    .await
    .map_err(|_| ChangeError::Unavailable)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_one_time_code_and_never_replaces_password() {
        let tmp = tempfile::tempdir().unwrap();
        let code = "fixture-setup-code";
        let check = |password: &str, setup: Option<&str>, env_code: Option<&str>| {
            verify(
                tmp.path(),
                Login {
                    password: password.into(),
                    setup_code: setup.map(str::to_owned),
                },
                env_code,
            )
        };
        assert!(check("fixture-password", None, Some(code)).is_err());
        assert!(check("fixture-password", Some(code), None).is_err());
        assert!(check("fixture-password", Some("invalid"), Some(code)).is_err());
        assert!(check("short", Some(code), Some(code)).is_err());
        assert!(check("fixture-password", Some(code), Some(code)).is_ok());
        assert!(check("another-password", Some(code), Some(code)).is_err());
        assert!(check("another-password", None, Some(code)).is_err());
        assert!(check("fixture-password", None, Some(code)).is_ok());
        // Once admin.phc exists, password login continues working even when VANE_SETUP_CODE is unset.
        assert!(check("fixture-password", None, None).is_ok());
        assert!(check("another-password", None, None).is_err());
        assert!(
            !fs::read_to_string(tmp.path().join(FILE))
                .unwrap()
                .contains("fixture-password")
        );
    }

    #[test]
    fn change_verifies_current_replaces_atomically_and_reset_removes_regular_file_only() {
        let tmp = tempfile::tempdir().unwrap();
        let code = "fixture-setup-code";
        assert_eq!(
            change_with_code(
                tmp.path(),
                ChangePassword {
                    current_password: "fixture-password".into(),
                    new_password: "rotated-password-1".into(),
                },
                Some(code),
            ),
            Err(ChangeError::NotPasswordMode)
        );
        verify(
            tmp.path(),
            Login {
                password: "fixture-password".into(),
                setup_code: Some(code.into()),
            },
            Some(code),
        )
        .unwrap();
        assert_eq!(
            change_with_code(
                tmp.path(),
                ChangePassword {
                    current_password: "wrong-password".into(),
                    new_password: "rotated-password-1".into(),
                },
                Some(code),
            ),
            Err(ChangeError::InvalidCurrent)
        );
        for weak in ["short", code, "fixture-password"] {
            assert_eq!(
                change_with_code(
                    tmp.path(),
                    ChangePassword {
                        current_password: "fixture-password".into(),
                        new_password: weak.into(),
                    },
                    Some(code),
                ),
                Err(ChangeError::WeakNew)
            );
        }
        change_with_code(
            tmp.path(),
            ChangePassword {
                current_password: "fixture-password".into(),
                new_password: "rotated-password-1".into(),
            },
            None,
        )
        .unwrap();
        assert!(
            verify(
                tmp.path(),
                Login {
                    password: "fixture-password".into(),
                    setup_code: None,
                },
                None,
            )
            .is_err()
        );
        assert!(
            verify(
                tmp.path(),
                Login {
                    password: "rotated-password-1".into(),
                    setup_code: None,
                },
                None,
            )
            .is_ok()
        );
        assert_eq!(reset_file(tmp.path()), Ok(true));
        assert_eq!(reset_file(tmp.path()), Ok(false));
        #[cfg(unix)]
        {
            let target = tmp.path().join("other");
            fs::write(&target, "keep").unwrap();
            std::os::unix::fs::symlink(&target, tmp.path().join(FILE)).unwrap();
            assert!(reset_file(tmp.path()).is_err());
            assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
        }
    }
}
