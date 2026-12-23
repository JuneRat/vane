//! Master key derivation and the binary ciphertext envelope (architecture.md §7.2).
//!
//! Envelope layout: `[version: 1B = 0x01][kdf_mode: 1B][nonce: 24B][XChaCha20-Poly1305
//! ciphertext + 16B tag]`, with the row identity (`account_id` / `media_server_id`)
//! bound as associated data so ciphertexts cannot be swapped between rows.

use std::{
    fmt,
    fs::{self, OpenOptions},
    io,
    path::Path,
};

use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use rand::RngCore;

use crate::ids::{AccountId, MediaServerId};

/// Current envelope version byte.
pub const ENVELOPE_VERSION: u8 = 0x01;
/// File name of the generated high-entropy key inside the data directory.
pub const KEY_FILE: &str = "master.key";
/// Key length (XChaCha20-Poly1305).
pub const KEY_BYTES: usize = 32;
/// XChaCha20 nonce length.
pub const NONCE_BYTES: usize = 24;
/// Poly1305 tag length.
pub const TAG_BYTES: usize = 16;
/// `[version][kdf_mode]`.
pub const HEADER_BYTES: usize = 2;

/// Domain separation for `blake3::derive_key`.
const DERIVE_CONTEXT: &str = "vane 2026 credentials envelope v1";
/// Domain tag prepended to every AAD.
const AAD_DOMAIN: &[u8] = b"vane/envelope/v1";

// Keep the file-key envelope and associated data byte-for-byte stable.
const FILE_KEY_MODE: u8 = 0x01;

/// Row-level associated data: which row a ciphertext belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowAad {
    /// Independent proof for a database with no user credentials yet.
    MasterKeyCheck(uuid::Uuid),
    /// `accounts.credentials_enc`.
    Account(AccountId),
    /// Independent Cookie credential for event collection.
    EventCookie(AccountId),
    /// Local recovery journal for a rotated token pair (not a database row).
    TokenRecovery(AccountId),
    /// `media_servers.api_key_enc`.
    MediaServer(MediaServerId),
    /// Encrypted global notification receiver settings.
    NotificationSetting(uuid::Uuid),
    /// Encrypted organizer naming provider settings.
    AiNamingSetting(uuid::Uuid),
}

impl RowAad {
    /// Stable textual tag bound into the AAD.
    #[must_use]
    pub fn tag(&self) -> String {
        match self {
            Self::MasterKeyCheck(id) => format!("vane/master_key_check/{id}"),
            Self::EventCookie(id) => format!("vane/event_cookie/{id}"),
            Self::TokenRecovery(id) => format!("vane/token_recovery/{id}"),
            Self::Account(id) => format!("vane/accounts/{id}"),
            Self::MediaServer(id) => format!("vane/media_servers/{id}"),
            Self::AiNamingSetting(id) => format!("vane/application_settings/organizer_ai/{id}"),
            Self::NotificationSetting(id) => {
                format!("vane/application_settings/notifications/{id}")
            }
        }
    }
}

fn aad_bytes(row: &RowAad) -> Vec<u8> {
    let mut aad = Vec::with_capacity(AAD_DOMAIN.len() + 2 + 48);
    aad.extend_from_slice(AAD_DOMAIN);
    aad.extend_from_slice(&[ENVELOPE_VERSION, FILE_KEY_MODE]);
    aad.extend_from_slice(row.tag().as_bytes());
    aad
}

/// Encryption / key-resolution failures.
#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    /// AEAD encryption failed (never expected with a valid key/nonce).
    #[error("envelope encryption failed")]
    Encryption,
    /// Key file or decoded key material is not 32 bytes.
    #[error("master key must be exactly 32 bytes, got {0}")]
    WrongKeyLength(usize),
    #[error("missing master.key; restore the original file paired with this database")]
    MissingKey,
    /// Filesystem failure reading/writing key material.
    #[error("i/o error while handling key material: {0}")]
    Io(#[from] io::Error),
    /// Envelope shorter than header + nonce + tag.
    #[error("envelope too short: {0} bytes")]
    EnvelopeTooShort(usize),
    /// Unsupported envelope version byte.
    #[error("unsupported envelope version {0}")]
    UnsupportedVersion(u8),
    /// Unknown kdf_mode byte in the envelope.
    #[error("unknown kdf_mode byte {0:#04x}")]
    InvalidModeByte(u8),
    /// Authentication failed (wrong key or tampered ciphertext/AAD).
    #[error("envelope authentication failed: wrong key or tampered ciphertext/AAD")]
    AuthenticationFailed,
}

/// A derived master key. Never include the bytes in diagnostics.
#[derive(Clone)]
pub struct MasterKey {
    key: [u8; KEY_BYTES],
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print key bytes.
        f.debug_struct("MasterKey").finish()
    }
}

impl MasterKey {
    /// Derive from 32 bytes of high-entropy material (zero-cost KDF).
    #[must_use]
    pub fn from_high_entropy(material: [u8; KEY_BYTES]) -> Self {
        Self {
            key: blake3::derive_key(DERIVE_CONTEXT, &material),
        }
    }
    /// Seal `plaintext` into an envelope bound to `row`.
    #[must_use = "the envelope is the only form in which secrets may be persisted"]
    pub fn seal(&self, plaintext: &[u8], row: &RowAad) -> Result<Vec<u8>, CryptoError> {
        let cipher = XChaCha20Poly1305::new((&self.key).into());
        let mut nonce_bytes = [0u8; NONCE_BYTES];
        rand::rng().fill_bytes(&mut nonce_bytes);
        let nonce = XNonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad: &aad_bytes(row),
                },
            )
            .map_err(|_| CryptoError::Encryption)?;
        let mut out = Vec::with_capacity(HEADER_BYTES + NONCE_BYTES + ciphertext.len());
        out.push(ENVELOPE_VERSION);
        out.push(FILE_KEY_MODE);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Open an envelope bound to `row`.
    pub fn open(&self, envelope: &[u8], row: &RowAad) -> Result<Vec<u8>, CryptoError> {
        if envelope.len() < HEADER_BYTES + NONCE_BYTES + TAG_BYTES {
            return Err(CryptoError::EnvelopeTooShort(envelope.len()));
        }
        match envelope[0] {
            ENVELOPE_VERSION => {}
            other => return Err(CryptoError::UnsupportedVersion(other)),
        }
        if envelope[1] != FILE_KEY_MODE {
            return Err(CryptoError::InvalidModeByte(envelope[1]));
        }
        let cipher = XChaCha20Poly1305::new((&self.key).into());
        let nonce = XNonce::from_slice(&envelope[HEADER_BYTES..HEADER_BYTES + NONCE_BYTES]);
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &envelope[HEADER_BYTES + NONCE_BYTES..],
                    aad: &aad_bytes(row),
                },
            )
            .map_err(|_| CryptoError::AuthenticationFailed)
    }
}

/// First launch only. Never overwrite an existing key.
pub fn resolve_master_key(data_dir: &Path) -> Result<(MasterKey, bool), CryptoError> {
    let (bytes, generated) = load_bytes(&data_dir.join(KEY_FILE), true)?;
    Ok((MasterKey::from_high_entropy(bytes), generated))
}

/// A bound database and recovery both require the original file.
pub fn load_existing_master_key(data_dir: &Path) -> Result<MasterKey, CryptoError> {
    let (bytes, _) = load_bytes(&data_dir.join(KEY_FILE), false)?;
    Ok(MasterKey::from_high_entropy(bytes))
}

/// Read an 32-byte secret file, creating it with fresh random bytes and
/// `0600` permissions when absent. Returns `(bytes, generated)`.
fn load_bytes(path: &Path, create: bool) -> Result<([u8; KEY_BYTES], bool), CryptoError> {
    let to_array = |bytes: &[u8]| -> Result<[u8; KEY_BYTES], CryptoError> {
        let arr: [u8; KEY_BYTES] = bytes
            .try_into()
            .map_err(|_| CryptoError::WrongKeyLength(bytes.len()))?;
        Ok(arr)
    };
    match fs::read(path) {
        Ok(bytes) => return to_array(&bytes).map(|arr| (arr, false)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if !create {
                return Err(CryptoError::MissingKey);
            }
        }
        Err(e) => return Err(e.into()),
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut fresh = [0u8; KEY_BYTES];
    rand::rng().fill_bytes(&mut fresh);
    match write_new_secret_file(path, &fresh) {
        Ok(()) => Ok((fresh, true)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            // Lost a race with another process/replica: use whatever it wrote.
            let bytes = fs::read(path)?;
            to_array(&bytes).map(|arr| (arr, false))
        }
        Err(e) => Err(e.into()),
    }
}

/// Create `path` with `0600` (POSIX) and write `bytes`; fails if it exists.
fn write_new_secret_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use io::Write;
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?
    };
    #[cfg(not(unix))]
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> RowAad {
        RowAad::Account(AccountId::generate())
    }

    #[test]
    fn restore_requires_existing_material_and_never_generates_replacements() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("absent");
        assert!(load_existing_master_key(&missing).is_err());
        assert!(!missing.exists());
        let original = resolve_master_key(root.path()).unwrap().0;
        let row = account();
        let sealed = original.seal(b"test credential", &row).unwrap();
        let restored = load_existing_master_key(root.path()).unwrap();
        assert_eq!(restored.open(&sealed, &row).unwrap(), b"test credential");
    }

    #[test]
    fn envelope_layout_and_roundtrip() {
        let key = MasterKey::from_high_entropy([7u8; 32]);
        let row = account();
        let env = key.seal(b"access_token bytes", &row).unwrap();
        assert_eq!(env[0], ENVELOPE_VERSION);
        assert_eq!(env[1], FILE_KEY_MODE);
        assert_eq!(
            env.len(),
            HEADER_BYTES + NONCE_BYTES + b"access_token bytes".len() + TAG_BYTES
        );
        assert_eq!(key.open(&env, &row).unwrap(), b"access_token bytes");
        assert_ne!(
            key.seal(b"x", &row).unwrap(),
            key.seal(b"x", &row).unwrap(),
            "fresh nonce every seal"
        );
        assert!(
            !format!("{key:?}").contains("07"),
            "debug must not leak key bytes"
        );
    }

    #[test]
    fn aad_tamper_is_rejected() {
        let key = MasterKey::from_high_entropy([9u8; 32]);
        let a = account();
        let env = key.seal(b"secret", &a).unwrap();
        assert!(matches!(
            key.open(&env, &account()),
            Err(CryptoError::AuthenticationFailed)
        ));
        assert!(matches!(
            key.open(&env, &RowAad::MediaServer(MediaServerId::generate())),
            Err(CryptoError::AuthenticationFailed)
        ));
        // bit-flip in ciphertext body
        let mut tampered = env.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(matches!(
            key.open(&tampered, &a),
            Err(CryptoError::AuthenticationFailed)
        ));
    }

    #[test]
    fn malformed_envelopes_are_reported_precisely() {
        let key = MasterKey::from_high_entropy([3u8; 32]);
        let row = account();
        assert!(matches!(
            key.open(&[], &row),
            Err(CryptoError::EnvelopeTooShort(0))
        ));
        let mut env = key.seal(b"abc", &row).unwrap();
        env[0] = 0x02;
        assert!(matches!(
            key.open(&env, &row),
            Err(CryptoError::UnsupportedVersion(2))
        ));
        env[0] = ENVELOPE_VERSION;
        env[1] = 0x02;
        assert!(matches!(
            key.open(&env, &row),
            Err(CryptoError::InvalidModeByte(0x02))
        ));
    }

    #[test]
    fn generated_key_file_is_persisted_reused_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let (first, generated) = resolve_master_key(dir.path()).unwrap();
        assert!(generated);
        let (second, generated) = resolve_master_key(dir.path()).unwrap();
        assert!(!generated);
        let row = account();
        let env = first.seal(b"persisted", &row).unwrap();
        assert_eq!(
            second.open(&env, &row).unwrap(),
            b"persisted",
            "same key across restarts"
        );
        assert_eq!(
            fs::read(dir.path().join(KEY_FILE)).unwrap().len(),
            KEY_BYTES
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
    #[test]
    fn data_dir_is_created_if_missing_and_bad_files_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a/b/c");
        assert!(resolve_master_key(&nested).unwrap().1);
        assert!(nested.join(KEY_FILE).is_file());
        fs::write(nested.join(KEY_FILE), b"short").unwrap();
        assert!(matches!(
            resolve_master_key(&nested),
            Err(CryptoError::WrongKeyLength(5))
        ));
        let not_dir = dir.path().join("plain");
        fs::write(&not_dir, b"x").unwrap();
        assert!(matches!(
            resolve_master_key(&not_dir),
            Err(CryptoError::Io(_))
        ));
    }
}
