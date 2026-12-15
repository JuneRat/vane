//! Master key derivation and the binary ciphertext envelope (architecture.md §7.2).
//!
//! Envelope layout: `[version: 1B = 0x01][kdf_mode: 1B][nonce: 24B][XChaCha20-Poly1305
//! ciphertext + 16B tag]`, with the row identity (`account_id` / `media_server_id`)
//! bound as associated data so ciphertexts cannot be swapped between rows.
//! Decryption first compares `kdf_mode` with the running key's mode and fails
//! fast with [`CryptoError::ModeMismatch`] instead of an opaque authentication
//! error, so operators know a key-mode migration is needed.

use std::{
    fmt,
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
};

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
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
/// File name of the persisted Argon2id salt inside the data directory.
pub const SALT_FILE: &str = "master.salt";
/// Key length (XChaCha20-Poly1305).
pub const KEY_BYTES: usize = 32;
/// Salt length for the passphrase mode.
pub const SALT_BYTES: usize = 16;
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

/// Key derivation mode, persisted as the second envelope byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KdfMode {
    /// `0x01`: high-entropy 32-byte key, `blake3::derive_key`.
    HighEntropy = 0x01,
    /// `0x02`: human passphrase, Argon2id + persisted random salt.
    Passphrase = 0x02,
}

impl KdfMode {
    /// Wire byte.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Parse a wire byte.
    pub const fn from_u8(b: u8) -> Option<Self> {
        match b {
            0x01 => Some(Self::HighEntropy),
            0x02 => Some(Self::Passphrase),
            _ => None,
        }
    }
}

impl fmt::Display for KdfMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::HighEntropy => "high-entropy (0x01)",
            Self::Passphrase => "passphrase (0x02)",
        })
    }
}

/// Argon2id cost parameters. Defaults target a weak NAS CPU (~100–300 ms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argon2Params {
    /// Memory cost in KiB.
    pub m_cost_kib: u32,
    /// Iterations.
    pub t_cost: u32,
    /// Parallelism.
    pub p_cost: u32,
}

impl Default for Argon2Params {
    fn default() -> Self {
        Self {
            m_cost_kib: 64 * 1024,
            t_cost: 3,
            p_cost: 1,
        }
    }
}

impl Argon2Params {
    /// Cheapest legal parameters — tests only.
    #[must_use]
    pub const fn fast_for_tests() -> Self {
        Self {
            m_cost_kib: 8,
            t_cost: 1,
            p_cost: 1,
        }
    }
}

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

fn aad_bytes(mode: KdfMode, row: &RowAad) -> Vec<u8> {
    let mut aad = Vec::with_capacity(AAD_DOMAIN.len() + 2 + 48);
    aad.extend_from_slice(AAD_DOMAIN);
    aad.extend_from_slice(&[ENVELOPE_VERSION, mode.as_u8()]);
    aad.extend_from_slice(row.tag().as_bytes());
    aad
}

/// Where the running master key came from (for start-up diagnostics).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// `VANE_MASTER_KEY` with `hex:`/`base64:` prefix.
    EnvHighEntropy,
    /// `VANE_MASTER_KEY` holding a passphrase.
    EnvPassphrase,
    /// `data_dir/master.key` read from disk.
    KeyFile(PathBuf),
    /// `data_dir/master.key` generated on this start.
    GeneratedKeyFile(PathBuf),
}

/// Non-fatal start-up diagnostics that must be surfaced in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyWarning {
    /// `VANE_MASTER_KEY` takes precedence over an existing key file.
    EnvOverridesKeyFile(PathBuf),
    /// A random key file was generated; back it up.
    GeneratedKeyFile(PathBuf),
    /// A random salt was generated; back it up alongside the passphrase.
    GeneratedSalt(PathBuf),
}

impl fmt::Display for KeyWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EnvOverridesKeyFile(p) => write!(
                f,
                "VANE_MASTER_KEY overrides existing key file {}",
                p.display()
            ),
            Self::GeneratedKeyFile(p) => write!(
                f,
                "generated new master key file {} (0600) — back it up; losing it makes stored credentials unrecoverable",
                p.display()
            ),
            Self::GeneratedSalt(p) => write!(
                f,
                "generated new master salt file {} (0600) — back it up with the passphrase",
                p.display()
            ),
        }
    }
}

/// A derived master key plus its origin.
#[derive(Debug, Clone)]
pub struct MasterKeyMaterial {
    /// The key to seal/open envelopes with.
    pub key: MasterKey,
    /// Origin of the key material.
    pub source: KeySource,
    /// Warnings to log at start-up.
    pub warnings: Vec<KeyWarning>,
}

/// Encryption / key-resolution failures.
#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    /// `hex:` payload is not valid hex.
    #[error("hex master key is not valid hex: {0}")]
    BadHex(#[source] HexError),
    /// AEAD encryption failed (never expected with a valid key/nonce).
    #[error("envelope encryption failed")]
    Encryption,
    /// `base64:` payload is not valid base64.
    #[error("base64 master key is not valid base64: {0}")]
    BadBase64(#[source] base64::DecodeError),
    /// Key file or decoded key material is not 32 bytes.
    #[error("master key must be exactly 32 bytes, got {0}")]
    WrongKeyLength(usize),
    /// Salt file is not 16 bytes.
    #[error("master salt must be exactly 16 bytes, got {0}")]
    WrongSaltLength(usize),
    /// Filesystem failure reading/writing key material.
    #[error("i/o error while handling key material: {0}")]
    Io(#[from] io::Error),
    /// Argon2id rejected the parameters or failed to hash.
    #[error("argon2 failure: {0}")]
    Argon2(String),
    /// Envelope shorter than header + nonce + tag.
    #[error("envelope too short: {0} bytes")]
    EnvelopeTooShort(usize),
    /// Unsupported envelope version byte.
    #[error("unsupported envelope version {0}")]
    UnsupportedVersion(u8),
    /// Unknown kdf_mode byte in the envelope.
    #[error("unknown kdf_mode byte {0:#04x}")]
    InvalidModeByte(u8),
    /// Running key's kdf_mode differs from the envelope's.
    #[error(
        "master key mode mismatch: envelope was sealed with {found}, running key is {expected}; migrate the key mode to decrypt"
    )]
    ModeMismatch {
        /// Running key mode.
        expected: KdfMode,
        /// Envelope mode.
        found: KdfMode,
    },
    /// Authentication failed (wrong key or tampered ciphertext/AAD).
    #[error("envelope authentication failed: wrong key or tampered ciphertext/AAD")]
    AuthenticationFailed,
}

/// Hex decoding failure for the `hex:` key format.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct HexError(&'static str);

/// Decode exactly 64 hex characters into 32 bytes (no extra dependency).
fn decode_hex32(s: &str) -> Result<[u8; KEY_BYTES], HexError> {
    if s.len() != 64 {
        return Err(HexError("expected 64 hex characters after `hex:`"));
    }
    let mut out = [0u8; KEY_BYTES];
    for (i, slot) in out.iter_mut().enumerate() {
        let pair = s
            .get(i * 2..i * 2 + 2)
            .ok_or(HexError("hex string ended early"))?;
        *slot =
            u8::from_str_radix(pair, 16).map_err(|_| HexError("non-hex digit in `hex:` key"))?;
    }
    Ok(out)
}

/// A derived master key (32 bytes, never printed). `Clone` is cheap and the key
/// is meant to be shared behind an `Arc<MasterKeyMaterial>`; key bytes are not
/// zeroised on drop (no `zeroize` in the Phase 1 stack).
#[derive(Clone)]
pub struct MasterKey {
    key: [u8; KEY_BYTES],
    mode: KdfMode,
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print key bytes.
        f.debug_struct("MasterKey")
            .field("mode", &self.mode)
            .finish()
    }
}

impl MasterKey {
    /// Derive from 32 bytes of high-entropy material (zero-cost KDF).
    #[must_use]
    pub fn from_high_entropy(material: [u8; KEY_BYTES]) -> Self {
        Self {
            key: blake3::derive_key(DERIVE_CONTEXT, &material),
            mode: KdfMode::HighEntropy,
        }
    }

    /// Derive from a passphrase with Argon2id and a persisted salt.
    pub fn from_passphrase(
        passphrase: &str,
        salt: &[u8; SALT_BYTES],
        params: Argon2Params,
    ) -> Result<Self, CryptoError> {
        if passphrase.is_empty() {
            return Err(CryptoError::WrongKeyLength(0));
        }
        let argon = Argon2::new(
            Algorithm::Argon2id,
            Version::V0x13,
            Params::new(
                params.m_cost_kib,
                params.t_cost,
                params.p_cost,
                Some(KEY_BYTES),
            )
            .map_err(|e| CryptoError::Argon2(e.to_string()))?,
        );
        let mut material = [0u8; KEY_BYTES];
        argon
            .hash_password_into(passphrase.as_bytes(), salt, &mut material)
            .map_err(|e| CryptoError::Argon2(e.to_string()))?;
        Ok(Self {
            key: blake3::derive_key(DERIVE_CONTEXT, &material),
            mode: KdfMode::Passphrase,
        })
    }

    /// The kdf mode this key was derived with.
    #[must_use]
    pub fn mode(&self) -> KdfMode {
        self.mode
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
                    aad: &aad_bytes(self.mode, row),
                },
            )
            .map_err(|_| CryptoError::Encryption)?;
        let mut out = Vec::with_capacity(HEADER_BYTES + NONCE_BYTES + ciphertext.len());
        out.push(ENVELOPE_VERSION);
        out.push(self.mode.as_u8());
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
        let found =
            KdfMode::from_u8(envelope[1]).ok_or(CryptoError::InvalidModeByte(envelope[1]))?;
        if found != self.mode {
            return Err(CryptoError::ModeMismatch {
                expected: self.mode,
                found,
            });
        }
        let cipher = XChaCha20Poly1305::new((&self.key).into());
        let nonce = XNonce::from_slice(&envelope[HEADER_BYTES..HEADER_BYTES + NONCE_BYTES]);
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &envelope[HEADER_BYTES + NONCE_BYTES..],
                    aad: &aad_bytes(self.mode, row),
                },
            )
            .map_err(|_| CryptoError::AuthenticationFailed)
    }
}

/// Interpret `VANE_MASTER_KEY`: `hex:` / `base64:` → high-entropy material,
/// anything else → `None` (a passphrase).
pub fn parse_high_entropy(spec: &str) -> Result<Option<[u8; KEY_BYTES]>, CryptoError> {
    if let Some(h) = spec.strip_prefix("hex:") {
        let bytes = decode_hex32(h).map_err(CryptoError::BadHex)?;
        return Ok(Some(bytes));
    }
    if let Some(b) = spec.strip_prefix("base64:") {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(b))
            .map_err(CryptoError::BadBase64)?;
        if decoded.len() != KEY_BYTES {
            return Err(CryptoError::WrongKeyLength(decoded.len()));
        }
        let mut key = [0u8; KEY_BYTES];
        key.copy_from_slice(&decoded);
        return Ok(Some(key));
    }
    Ok(None)
}

/// Resolve the running master key from `VANE_MASTER_KEY` (highest precedence)
/// or the data directory (architecture.md §7.2), generating key/salt files on
/// first start. Never logs key material.
pub fn resolve_master_key(
    env_value: Option<&str>,
    data_dir: &Path,
) -> Result<MasterKeyMaterial, CryptoError> {
    resolve_master_key_with(env_value, data_dir, &Argon2Params::default())
}

/// Same as [`resolve_master_key`] with explicit Argon2id parameters.
pub fn resolve_master_key_with(
    env_value: Option<&str>,
    data_dir: &Path,
    argon: &Argon2Params,
) -> Result<MasterKeyMaterial, CryptoError> {
    resolve_key(env_value, data_dir, argon, true)
}

/// Open recovery material without creating a replacement key, salt or directory.
pub fn load_existing_master_key(
    env_value: Option<&str>,
    data_dir: &Path,
) -> Result<MasterKey, CryptoError> {
    Ok(resolve_key(env_value, data_dir, &Argon2Params::default(), false)?.key)
}

fn resolve_key(
    env_value: Option<&str>,
    data_dir: &Path,
    argon: &Argon2Params,
    create: bool,
) -> Result<MasterKeyMaterial, CryptoError> {
    let key_path = data_dir.join(KEY_FILE);
    let salt_path = data_dir.join(SALT_FILE);
    let warnings = || -> Vec<KeyWarning> {
        if key_path.is_file() {
            vec![KeyWarning::EnvOverridesKeyFile(key_path.clone())]
        } else {
            Vec::new()
        }
    };

    if let Some(spec) = env_value.filter(|s| !s.is_empty()) {
        let mut warns = warnings();
        if let Some(material) = parse_high_entropy(spec)? {
            return Ok(MasterKeyMaterial {
                key: MasterKey::from_high_entropy(material),
                source: KeySource::EnvHighEntropy,
                warnings: warns,
            });
        }
        let (salt, generated) = load_bytes::<SALT_BYTES>(&salt_path, create)?;
        if generated {
            warns.push(KeyWarning::GeneratedSalt(salt_path));
        }
        return Ok(MasterKeyMaterial {
            key: MasterKey::from_passphrase(spec, &salt, *argon)?,
            source: KeySource::EnvPassphrase,
            warnings: warns,
        });
    }

    let (bytes, generated) = load_bytes::<KEY_BYTES>(&key_path, create)?;
    let (source, warns) = if generated {
        (
            KeySource::GeneratedKeyFile(key_path.clone()),
            vec![KeyWarning::GeneratedKeyFile(key_path)],
        )
    } else {
        (KeySource::KeyFile(key_path), Vec::new())
    };
    Ok(MasterKeyMaterial {
        key: MasterKey::from_high_entropy(bytes),
        source,
        warnings: warns,
    })
}

/// Read an exactly-N-byte secret file, creating it with fresh random bytes and
/// `0600` permissions when absent. Returns `(bytes, generated)`.
fn load_bytes<const N: usize>(path: &Path, create: bool) -> Result<([u8; N], bool), CryptoError> {
    let to_array = |bytes: &[u8]| -> Result<[u8; N], CryptoError> {
        let arr: [u8; N] = bytes
            .try_into()
            .map_err(|_| CryptoError::if_key_else_salt(path, bytes.len()))?;
        Ok(arr)
    };
    match fs::read(path) {
        Ok(bytes) => return to_array(&bytes).map(|arr| (arr, false)),
        Err(e) if create && e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut fresh = [0u8; N];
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

impl CryptoError {
    fn if_key_else_salt(path: &Path, len: usize) -> Self {
        if path.file_name().is_some_and(|n| n == KEY_FILE) {
            Self::WrongKeyLength(len)
        } else {
            Self::WrongSaltLength(len)
        }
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
        for spec in [None, Some("test passphrase")] {
            assert!(load_existing_master_key(spec, &missing).is_err());
            assert!(!missing.exists());
        }
        for spec in [None, Some("test passphrase")] {
            let original = resolve_master_key(spec, root.path()).unwrap().key;
            let row = account();
            let sealed = original.seal(b"test credential", &row).unwrap();
            let restored = load_existing_master_key(spec, root.path()).unwrap();
            assert_eq!(restored.open(&sealed, &row).unwrap(), b"test credential");
        }
    }

    #[test]
    fn envelope_layout_and_roundtrip() {
        let key = MasterKey::from_high_entropy([7u8; 32]);
        let row = account();
        let env = key.seal(b"access_token bytes", &row).unwrap();
        assert_eq!(env[0], ENVELOPE_VERSION);
        assert_eq!(env[1], KdfMode::HighEntropy.as_u8());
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
    fn kdf_mode_mismatch_fails_fast_not_as_auth_failure() {
        let salt = [1u8; SALT_BYTES];
        let pass =
            MasterKey::from_passphrase("hunter2", &salt, Argon2Params::fast_for_tests()).unwrap();
        let hi = MasterKey::from_high_entropy([2u8; 32]);
        let row = account();
        let sealed_by_pass = pass.seal(b"x", &row).unwrap();
        assert!(sealed_by_pass[1] == 0x02);
        assert!(matches!(
            hi.open(&sealed_by_pass, &row),
            Err(CryptoError::ModeMismatch {
                expected: KdfMode::HighEntropy,
                found: KdfMode::Passphrase
            })
        ));
        let sealed_by_hi = hi.seal(b"x", &row).unwrap();
        assert!(matches!(
            pass.open(&sealed_by_hi, &row),
            Err(CryptoError::ModeMismatch {
                expected: KdfMode::Passphrase,
                found: KdfMode::HighEntropy
            })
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
        env[1] = 0x7f;
        assert!(matches!(
            key.open(&env, &row),
            Err(CryptoError::InvalidModeByte(0x7f))
        ));
    }

    #[test]
    fn parse_high_entropy_formats() {
        let hex64 = "0123456789abcdef".repeat(4);
        assert_eq!(
            parse_high_entropy(&format!("hex:{hex64}"))
                .unwrap()
                .unwrap()[0],
            0x01
        );
        assert!(matches!(
            parse_high_entropy("hex:00"),
            Err(CryptoError::BadHex(_))
        ));
        assert!(matches!(
            parse_high_entropy("hex:zz"),
            Err(CryptoError::BadHex(_))
        ));
        let b64 = base64::engine::general_purpose::STANDARD.encode([0xABu8; 32]);
        assert_eq!(
            parse_high_entropy(&format!("base64:{b64}"))
                .unwrap()
                .unwrap()[0],
            0xAB
        );
        let b64_nopad = base64::engine::general_purpose::STANDARD_NO_PAD.encode([0xCDu8; 32]);
        assert_eq!(
            parse_high_entropy(&format!("base64:{b64_nopad}"))
                .unwrap()
                .unwrap()[0],
            0xCD
        );
        assert!(matches!(
            parse_high_entropy("base64:AAAA"),
            Err(CryptoError::WrongKeyLength(3))
        ));
        assert!(matches!(
            parse_high_entropy("base64:***"),
            Err(CryptoError::BadBase64(_))
        ));
        assert_eq!(parse_high_entropy("my-passphrase").unwrap(), None);
    }

    #[test]
    fn generated_key_file_is_persisted_reused_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let first = resolve_master_key(None, dir.path()).unwrap();
        assert_eq!(
            first.source,
            KeySource::GeneratedKeyFile(dir.path().join(KEY_FILE))
        );
        assert_eq!(
            first.warnings,
            vec![KeyWarning::GeneratedKeyFile(dir.path().join(KEY_FILE))]
        );
        let second = resolve_master_key(None, dir.path()).unwrap();
        assert_eq!(second.source, KeySource::KeyFile(dir.path().join(KEY_FILE)));
        assert!(second.warnings.is_empty());
        let row = account();
        let env = first.key.seal(b"persisted", &row).unwrap();
        assert_eq!(
            second.key.open(&env, &row).unwrap(),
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
    fn env_high_entropy_overrides_key_file_with_warning() {
        let dir = tempfile::tempdir().unwrap();
        resolve_master_key(None, dir.path()).unwrap(); // creates master.key
        let m = resolve_master_key(Some(&format!("hex:{}", "ab".repeat(32))), dir.path()).unwrap();
        assert_eq!(m.source, KeySource::EnvHighEntropy);
        assert_eq!(
            m.warnings,
            vec![KeyWarning::EnvOverridesKeyFile(dir.path().join(KEY_FILE))]
        );
        assert_eq!(m.key.mode(), KdfMode::HighEntropy);
    }

    #[test]
    fn passphrase_mode_persists_salt_and_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let fast = Argon2Params::fast_for_tests();
        let a = resolve_master_key_with(Some("correct horse battery staple"), dir.path(), &fast)
            .unwrap();
        assert_eq!(a.source, KeySource::EnvPassphrase);
        assert_eq!(
            a.warnings,
            vec![KeyWarning::GeneratedSalt(dir.path().join(SALT_FILE))]
        );
        assert_eq!(a.key.mode(), KdfMode::Passphrase);
        let b = resolve_master_key_with(Some("correct horse battery staple"), dir.path(), &fast)
            .unwrap();
        assert!(b.warnings.is_empty(), "salt is reused, not regenerated");
        let row = account();
        assert_eq!(
            b.key
                .open(&a.key.seal(b"creds", &row).unwrap(), &row)
                .unwrap(),
            b"creds"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(SALT_FILE))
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
        assert!(resolve_master_key(None, &nested).unwrap().warnings.len() == 1);
        assert!(nested.join(KEY_FILE).is_file());
        fs::write(nested.join(KEY_FILE), b"short").unwrap();
        assert!(matches!(
            resolve_master_key(None, &nested),
            Err(CryptoError::WrongKeyLength(5))
        ));
        let not_dir = dir.path().join("plain");
        fs::write(&not_dir, b"x").unwrap();
        assert!(matches!(
            resolve_master_key(None, &not_dir),
            Err(CryptoError::Io(_))
        ));
    }
}
