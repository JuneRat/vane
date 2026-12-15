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

pub(super) fn mode(data: &Path) -> &'static str {
    if std::env::var_os("VANE_SETUP_CODE").is_none() {
        "token"
    } else if matches!(data.join(FILE).try_exists(), Ok(false)) {
        "setup"
    } else {
        "password"
    }
}

fn verify(data: &Path, login: Login, code: &str) -> Result<(), Rejection> {
    let file = data.join(FILE);
    if login.password.len() > 512 || login.password.trim().chars().count() < 12 {
        return Err(Rejection::Unauthorized);
    }
    let hash = match fs::read_to_string(&file) {
        Ok(hash) => hash,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let supplied = login.setup_code.ok_or(Rejection::Unauthorized)?;
            if code.trim().len() < 16
                || blake3::hash(supplied.as_bytes()) != blake3::hash(code.as_bytes())
                || login.password == code
            {
                return Err(Rejection::Unauthorized);
            }
            let salt = SaltString::encode_b64(&rand::random::<[u8; 16]>())
                .map_err(|_| Rejection::Unavailable)?;
            let encoded = Argon2::default()
                .hash_password(login.password.as_bytes(), &salt)
                .map_err(|_| Rejection::Unavailable)?
                .to_string();
            let mut tmp =
                tempfile::NamedTempFile::new_in(data).map_err(|_| Rejection::Unavailable)?;
            tmp.write_all(encoded.as_bytes())
                .and_then(|()| tmp.as_file().sync_all())
                .map_err(|_| Rejection::Unavailable)?;
            tmp.persist_noclobber(file)
                .map_err(|_| Rejection::Unavailable)?;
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

pub(super) async fn authenticate(
    req: &mut Request,
    data: std::path::PathBuf,
) -> Result<(), Rejection> {
    let code = std::env::var("VANE_SETUP_CODE").map_err(|_| Rejection::Unauthorized)?;
    let bytes = axum::body::to_bytes(std::mem::take(req.body_mut()), 4096)
        .await
        .map_err(|_| Rejection::Unauthorized)?;
    let login: Login = serde_json::from_slice(&bytes).map_err(|_| Rejection::Unauthorized)?;
    let permit = LIMIT.try_acquire().map_err(|_| Rejection::Capacity)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify(&data, login, &code)
    })
    .await
    .map_err(|_| Rejection::Unavailable)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_one_time_code_and_never_replaces_password() {
        let tmp = tempfile::tempdir().unwrap();
        let code = "fixture-setup-code";
        let check = |password: &str, setup: Option<&str>| {
            verify(
                tmp.path(),
                Login {
                    password: password.into(),
                    setup_code: setup.map(str::to_owned),
                },
                code,
            )
        };
        assert!(check("fixture-password", None).is_err());
        assert!(check("fixture-password", Some("invalid")).is_err());
        assert!(check("short", Some(code)).is_err());
        assert!(check("fixture-password", Some(code)).is_ok());
        assert!(check("another-password", Some(code)).is_err());
        assert!(check("another-password", None).is_err());
        assert!(check("fixture-password", None).is_ok());
        assert!(
            !fs::read_to_string(tmp.path().join(FILE))
                .unwrap()
                .contains("fixture-password")
        );
    }
}
