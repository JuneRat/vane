//! Typed identifiers.
//!
//! Every external identifier is kept as an opaque, validated string — 19-digit
//! netdisk `file_id`s must never pass through floating point (AGENTS.md §3).

use std::{fmt, str::FromStr};

use uuid::Uuid;

use crate::error::EnumParseError;

/// Identifier validation failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    /// `file_id` is not 1–19 ASCII digits.
    #[error("file_id must be 1-19 ASCII digits, got {0:?}")]
    InvalidFileId(String),
    /// `play_key` violates `^[A-Za-z0-9_-]{1,128}$`.
    #[error("play_key must match ^[A-Za-z0-9_-]{{1,128}}$, got {0:?}")]
    InvalidPlayKey(String),
    /// `ext` violates `^[a-z0-9]{1,8}$`.
    #[error("ext must match ^[a-z0-9]{{1,8}}$, got {0:?}")]
    InvalidExt(String),
    /// A string that should have been a UUIDv7 was not.
    #[error("invalid UUID: {0}")]
    InvalidUuid(String),
    /// sha1 is not 40 hex characters.
    #[error("sha1 must be 40 hex characters, got {0:?}")]
    InvalidSha1(String),
    /// Cloud download task identity is not a bounded hexadecimal string.
    #[error("offline task hash must be 32-40 ASCII hex characters")]
    InvalidOfflineTaskHash,
}

/// Lower-case hex SHA-1 digest as reported by the netdisk (`media_files.sha1`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sha1Hex(Box<str>);

impl Sha1Hex {
    /// Validate 40 hex characters; input is lower-cased.
    pub fn new(raw: &str) -> Result<Self, IdError> {
        if raw.len() == 40 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(raw.to_ascii_lowercase().into()))
        } else {
            Err(IdError::InvalidSha1(raw.to_owned()))
        }
    }

    /// Lower-case hex digest.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Sha1Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Cloud download task identity, distinct from a file's SHA-1 digest.
///
/// 115 also reports 35-character task hashes. Preserve the original bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OfflineTaskHash(Box<str>);

impl OfflineTaskHash {
    /// Validate a bounded hexadecimal task identity without assuming SHA-1.
    pub fn new(raw: &str) -> Result<Self, IdError> {
        if (32..=40).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(raw.into()))
        } else {
            Err(IdError::InvalidOfflineTaskHash)
        }
    }

    /// Task identity exactly as supplied by the provider.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OfflineTaskHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Netdisk file (or directory) id: 1–19 ASCII digits, always carried as a string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(Box<str>);

impl FileId {
    /// Validate and wrap a raw id.
    pub fn new(raw: &str) -> Result<Self, IdError> {
        if is_digits(raw, 1, 19) {
            Ok(Self(raw.into()))
        } else {
            Err(IdError::InvalidFileId(raw.to_owned()))
        }
    }

    /// The id as its original decimal string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for FileId {
    type Err = IdError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

/// Exact provider user identity. It remains a string even above integer precision.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UserIdentity(String);
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum IdentityError {
    #[error("provider user identity is invalid")]
    Invalid,
    #[error("provider user identity changed")]
    Changed,
}
impl UserIdentity {
    pub fn parse(value: &str) -> Result<Self, IdentityError> {
        if value.is_empty() || value.len() > 32 || !value.bytes().all(|b| b.is_ascii_digit()) {
            return Err(IdentityError::Invalid);
        }
        Ok(Self(value.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn verify(&self, observed: &str) -> Result<(), IdentityError> {
        if *self != Self::parse(observed)? {
            return Err(IdentityError::Changed);
        }
        Ok(())
    }
}
/// Opaque playback key (`/p/{driver}/{user_id}/{play_key}`): `^[A-Za-z0-9_-]{1,128}$`,
/// never containing a dot, slash or whitespace.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PlayKey(Box<str>);

impl PlayKey {
    /// Validate and wrap a raw key.
    pub fn new(raw: &str) -> Result<Self, IdError> {
        if is_play_key(raw) {
            Ok(Self(raw.into()))
        } else {
            Err(IdError::InvalidPlayKey(raw.to_owned()))
        }
    }

    /// The key as a string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PlayKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PlayKey {
    type Err = IdError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

/// Lower-case source extension (`{ext}` in `/p/{driver}/{user_id}/{play_key}.{ext}`):
/// `^[a-z0-9]{1,8}$`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ext(Box<str>);

impl Ext {
    /// Validate and wrap a raw extension (without the leading dot).
    pub fn new(raw: &str) -> Result<Self, IdError> {
        if is_ext(raw) {
            Ok(Self(raw.into()))
        } else {
            Err(IdError::InvalidExt(raw.to_owned()))
        }
    }

    /// The extension without its dot.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Ext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Default for Ext {
    /// A neutral, grammar-valid extension (`bin`) for default values in
    /// configuration structs; never written to a `.strm` unless configured.
    fn default() -> Self {
        Self("bin".into())
    }
}

/// `^[A-Za-z0-9_-]{1,128}$` — the `{play_key}` grammar from architecture.md §2.
#[must_use]
pub fn is_play_key(s: &str) -> bool {
    !s.is_empty()
        && !s.strip_prefix("vane_").is_some_and(|suffix| {
            suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        })
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `^[a-z0-9]{1,8}$` — the `{ext}` grammar.
#[must_use]
pub fn is_ext(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 8
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// `^[a-z0-9]{1,16}$` — the `{driver}` grammar (used by `DriverKind::from_str`).
#[must_use]
pub fn is_driver_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 16
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn is_digits(s: &str, min: usize, max: usize) -> bool {
    s.len() >= min && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
}

/// Generate a UUIDv7-backed identifier newtype.
macro_rules! uuid_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// Allocate a fresh identifier (UUIDv7, time-ordered for index locality).
            #[must_use]
            pub fn generate() -> Self {
                Self(Uuid::now_v7())
            }

            /// Wrap an existing UUID.
            #[must_use]
            pub const fn from_uuid(id: Uuid) -> Self {
                Self(id)
            }

            /// The underlying UUID.
            #[must_use]
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl FromStr for $name {
            type Err = IdError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s)
                    .map(Self)
                    .map_err(|_| IdError::InvalidUuid(s.to_owned()))
            }
        }
    };
}

uuid_id!(
    /// Primary key of `accounts`.
    AccountId
);
uuid_id!(
    /// Primary key of `media_servers`.
    MediaServerId
);
uuid_id!(
    /// Primary key of `sync_tasks`.
    TaskId
);
uuid_id!(
    /// Primary key of `media_files`.
    MediaFileId
);
uuid_id!(
    /// Primary key of `sync_runs`.
    SyncRunId
);
uuid_id!(
    /// Primary key of `pending_deletes`.
    PendingDeleteId
);

/// Convenience: parse a driver segment into a `DriverKind`, keeping the
/// grammar check and the enum in one place.
pub(crate) fn parse_driver_segment(s: &str) -> Result<crate::enums::DriverKind, EnumParseError> {
    if !is_driver_segment(s) {
        return Err(EnumParseError {
            type_name: "DriverKind",
            input: s.to_owned(),
            expected: crate::enums::DriverKind::EXPECTED,
        });
    }
    s.parse()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_id_accepts_digits_only() {
        assert!(FileId::new("0").is_ok());
        assert!(FileId::new("2323423573680609857").is_ok());
        assert_eq!(
            FileId::new("2323423573680609857").unwrap().as_str().len(),
            19
        );
        assert!(FileId::new("").is_err());
        assert!(FileId::new("12345678901234567890").is_err()); // 20 digits
        assert!(FileId::new("12a").is_err());
        assert!(FileId::new(" 1").is_err());
        assert!(FileId::new("-1").is_err());
    }

    #[test]
    fn file_id_roundtrips_through_display() {
        let id = FileId::new("1869649908242627354").unwrap();
        assert_eq!(id.to_string().parse::<FileId>().unwrap(), id);
    }

    #[test]
    fn play_key_grammar_matches_regex() {
        let re = regex::Regex::new(r"^[A-Za-z0-9_-]{1,128}$").unwrap();
        for s in ["a", "dtctprlmfkl4exiok", "A_B-9", &"x".repeat(128)] {
            assert!(is_play_key(s), "{s} should be valid");
            assert!(re.is_match(s));
        }
        for s in ["", "a.b", "a/b", "a b", "中文", &"x".repeat(129), "a\u{0}"] {
            assert!(!is_play_key(s), "{s:?} should be invalid");
            assert!(!re.is_match(s));
        }
    }

    #[test]
    fn ext_grammar_matches_regex() {
        let re = regex::Regex::new(r"^[a-z0-9]{1,8}$").unwrap();
        for s in ["mkv", "mp4", "iso", "12345678"] {
            assert!(is_ext(s) && re.is_match(s));
        }
        for s in ["", ".mkv", "MKV", "mk v", "123456789", "m/kv"] {
            assert!(!is_ext(s) && !re.is_match(s));
        }
    }

    #[test]
    fn driver_segment_grammar_matches_regex() {
        let re = regex::Regex::new(r"^[a-z0-9]{1,16}$").unwrap();
        assert!(is_driver_segment("115") && re.is_match("115"));
        assert!(is_driver_segment("openlist") && re.is_match("openlist"));
        for s in ["", "115.", "P115", "aaaaaaaaaaaaaaaaa"] {
            assert!(!is_driver_segment(s) && !re.is_match(s));
        }
    }

    #[test]
    fn parse_driver_segment_rejects_unknown_driver() {
        assert!(parse_driver_segment("115").is_ok());
        let err = parse_driver_segment("123").unwrap_err();
        assert!(err.to_string().contains("DriverKind"));
        let err = parse_driver_segment("BAD!").unwrap_err();
        assert_eq!(err.type_name, "DriverKind");
    }

    #[test]
    fn sha1_normalises_case_and_rejects_bad_input() {
        assert_eq!(
            Sha1Hex::new("2CBBC874F1DF3C4A96F630B312FA4C279E5A59D7")
                .unwrap()
                .as_str(),
            "2cbbc874f1df3c4a96f630b312fa4c279e5a59d7"
        );
        for bad in [
            "",
            "2cbbc874f1df3c4a96f630b312fa4c279e5a59d",
            "zzbbc874f1df3c4a96f630b312fa4c279e5a59d7",
        ] {
            assert!(Sha1Hex::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn offline_task_hash_preserves_variable_length_hex_and_rejects_unsafe_ids() {
        for len in 32..=40 {
            let raw = "A".repeat(len);
            assert_eq!(OfflineTaskHash::new(&raw).unwrap().as_str(), raw);
        }
        assert!(Sha1Hex::new(&"a".repeat(35)).is_err());
        for raw in [
            String::new(),
            "a".repeat(31),
            "a".repeat(41),
            "g".repeat(35),
            format!("{} ", "a".repeat(34)),
            format!("{}/", "a".repeat(34)),
            "Ｓ".repeat(35),
        ] {
            let error = OfflineTaskHash::new(&raw).unwrap_err();
            assert_eq!(error, IdError::InvalidOfflineTaskHash);
            assert!(!error.to_string().contains(&format!("{raw:?}")));
        }
    }

    #[test]
    fn uuid_ids_parse_and_display() {
        let id = TaskId::generate();
        let s = id.to_string();
        assert_eq!(s.parse::<TaskId>().unwrap(), id);
        assert!(Uuid::parse_str(&s).unwrap().get_version_num() >= 7);
        assert!("nope".parse::<AccountId>().is_err());
    }
}
