//! Canonical `.strm` URLs and `/p/{driver}/{user_id}/{segment}` parsing (architecture.md §2).
//!
//! Invariants enforced here:
//! - a [`StrmUrl`] is pure ASCII, single line, no BOM, no trailing newline — so
//!   byte-equality checks against on-disk `.strm` files are stable;
//! - `{driver}`, `{play_key}` and `{ext}` are validated against their strict
//!   grammars at both the write side (`build`) and the parse side
//!   (`parse_p_path` / `parse_segment`), blocking percent-encoding and
//!   `ffmpeg` argument injection (CWE-88).

use std::fmt;

use crate::{
    enums::DriverKind,
    error::EnumParseError,
    ids::{self, Ext, IdError, IdentityError, PlayKey, UserIdentity},
};

/// `.strm` / `/p/` construction and parsing failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StrmError {
    /// `internal_base` is not a bare `http(s)://host[:port][/prefix]` URL.
    #[error(
        "invalid internal_base {0:?}: expected http(s)://host[:port][/prefix] without trailing slash, query or fragment"
    )]
    InvalidBase(String),
    /// The path does not have the `/p/{driver}/{user_id}/{segment}` shape.
    #[error("invalid managed playback path")]
    NotPPath(String),
    /// Driver segment failed the grammar or is unknown.
    #[error("invalid driver segment: {0}")]
    BadDriver(#[from] EnumParseError),
    #[error("invalid 115 user ID")]
    BadIdentity(#[from] IdentityError),
    /// Play key failed its grammar.
    #[error("invalid play_key: {0}")]
    BadPlayKey(#[from] IdError),
    /// Extension segment failed its grammar.
    #[error("invalid ext: {0}")]
    BadExt(String),
    /// Segment was empty.
    #[error("empty segment")]
    EmptySegment,
}

/// Validated `http://host:port[/prefix]` base used to build `.strm` URLs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InternalBase(Box<str>);

impl InternalBase {
    /// Validate a base URL: ASCII, `http`/`https`, non-empty authority, no
    /// trailing slash, no whitespace, query or fragment.
    pub fn new(raw: &str) -> Result<Self, StrmError> {
        validate_http_base(raw).map_err(|_| StrmError::InvalidBase(raw.to_owned()))?;
        Ok(Self(raw.into()))
    }

    /// The base as a string (no trailing slash).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InternalBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A canonical `.strm` payload: exactly one ASCII line with no BOM and no
/// trailing newline. Can only be created through [`build`], so the invariants
/// hold by construction.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StrmUrl(Box<str>);

impl StrmUrl {
    /// The URL text (what gets written to the `.strm` file).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The exact bytes to write (equal to `as_str().as_bytes()`).
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl fmt::Display for StrmUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Shared grammar for `http(s)://host[:port][/prefix]` bases (used for both the
/// `.strm` `internal_base` and media-server `upstream_url`). `Ok(())` or the
/// reason.
pub fn validate_http_base(raw: &str) -> Result<(), &'static str> {
    if raw.is_empty() || raw.len() > 512 || !raw.is_ascii() {
        return Err("must be a short ASCII URL");
    }
    let bad = |c: char| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '?' | '#' | '\\' | '"' | '<' | '>' | '`' | '{' | '}')
    };
    if raw.contains(bad) || raw.ends_with('/') {
        return Err(
            "must not contain whitespace/control characters, a query, a fragment or a trailing slash",
        );
    }
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .ok_or("must start with http:// or https://")?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if authority.is_empty()
        || !authority
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"[]:.-_".contains(&b))
    {
        return Err("must have a non-empty host[:port] authority");
    }
    if !path.is_empty() && (path.ends_with('/') || path.split('/').any(str::is_empty)) {
        return Err("path prefix must not be empty or end with a slash");
    }
    Ok(())
}

/// Build `{internal_base}/p/{driver}/{user_id}/{play_key}.{ext}`.
#[must_use]
pub fn build(
    base: &InternalBase,
    driver: DriverKind,
    user_id: &UserIdentity,
    play_key: &PlayKey,
    ext: &Ext,
) -> StrmUrl {
    // Every component is already validated, so the concatenation is ASCII and
    // contains exactly one '.' inside the segment.
    StrmUrl(format!("{base}/p/{driver}/{}/{play_key}.{ext}", user_id.as_str()).into())
}

/// Strong fingerprint used by the "safe adoption" rule (architecture.md §6.5):
/// existing on-disk bytes are Vane's own `.strm` iff they equal the canonical
/// URL byte for byte.
#[must_use]
pub fn is_exact_strm_content(bytes: &[u8], expected: &StrmUrl) -> bool {
    bytes == expected.as_bytes()
}

/// Strong fingerprint for the "safe adoption" rule (architecture.md §6.5) across
/// `internal_base` migrations: existing `.strm` bytes are Vane's own iff they
/// equal the canonical URL **or** are a managed URL under any historical alias
/// base with exactly the same `/p/{driver}/{user_id}/{play_key}.{ext}` tail.
#[must_use]
pub fn is_adoptable_strm_content(
    bytes: &[u8],
    expected: &StrmUrl,
    bases: &[&InternalBase],
) -> bool {
    if is_exact_strm_content(bytes, expected) {
        return true;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let expected_tail = expected.as_str().rsplit_once("/p/").map_or("", |(_, t)| t);
    bases.iter().any(|base| {
        text.strip_prefix(base.as_str())
            .and_then(|path| path.strip_prefix("/p/"))
            == Some(expected_tail)
    })
}

/// Whether `url` starts with any of the given bases followed by `/p/` — the
/// O(1), zero-false-positive test the proxy uses to recognise Vane-managed
/// `.strm` media sources in `PlaybackInfo` responses.
#[must_use]
pub fn looks_like_managed_url(url: &str, bases: &[&InternalBase]) -> bool {
    bases
        .iter()
        .any(|b| url.starts_with(b.as_str()) && url[b.as_str().len()..].starts_with("/p/"))
}

/// A parsed `/p/{driver}/{user_id}/{segment}` reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayRef {
    /// Driver family named in the path.
    pub driver: DriverKind,
    pub user_id: UserIdentity,
    /// Opaque playback key.
    pub play_key: PlayKey,
    pub ext: Ext,
}

/// Only accept a real provider key with a canonical lowercase extension.
pub fn parse_segment(segment: &str) -> Result<(PlayKey, Ext), StrmError> {
    let (key, ext) = segment.split_once('.').ok_or(StrmError::EmptySegment)?;
    Ok((
        PlayKey::new(key)?,
        Ext::new(ext).map_err(|_| StrmError::BadExt(ext.to_owned()))?,
    ))
}

/// Validate the raw path before any decoding or normalization.
pub fn parse_p_path(path: &str) -> Result<PlayRef, StrmError> {
    let (driver, rest) = path
        .strip_prefix("/p/")
        .and_then(|p| p.split_once('/'))
        .ok_or_else(|| StrmError::NotPPath(path.to_owned()))?;
    let driver = ids::parse_driver_segment(driver)?;
    let (uid, segment) = rest
        .split_once('/')
        .ok_or_else(|| StrmError::NotPPath(path.to_owned()))?;
    let user_id = UserIdentity::parse(uid)?;
    let (play_key, ext) = parse_segment(segment)?;
    Ok(PlayRef {
        driver,
        user_id,
        play_key,
        ext,
    })
}

/// Lower-cased extension of a remote file name, if it is a valid `{ext}`.
#[must_use]
pub fn ext_from_remote_name(name: &str) -> Option<Ext> {
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None; // ".hidden" — the dot is part of the name, not a separator
    }
    let ext = ext.to_ascii_lowercase();
    Ext::new(&ext).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> InternalBase {
        InternalBase::new("http://vane.lan:19798").unwrap()
    }

    #[test]
    fn strm_is_pure_ascii_no_bom_no_trailing_newline() {
        let url = build(
            &base(),
            DriverKind::Open115,
            &UserIdentity::parse("0042").unwrap(),
            &PlayKey::new("dtctprlmfkl4exiok").unwrap(),
            &Ext::new("mkv").unwrap(),
        );
        let bytes = url.as_bytes();
        assert_eq!(
            url.as_str(),
            "http://vane.lan:19798/p/115/0042/dtctprlmfkl4exiok.mkv"
        );
        assert!(bytes.is_ascii());
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        assert!(!bytes.ends_with(b"\n") && !bytes.ends_with(b"\r"));
        assert_eq!(url.as_str().lines().count(), 1);
        assert!(is_exact_strm_content(bytes, &url));
        assert!(!is_exact_strm_content(
            b"http://vane.lan:19798/p/115/0042/dtctprlmfkl4exiok.mkv\n",
            &url
        ));
    }

    #[test]
    fn internal_base_validation() {
        for ok in [
            "http://vane.lan:19798",
            "https://vane.lan",
            "http://192.168.1.2:19798",
            "http://[fd00::1]:19798",
            "http://host/prefix",
        ] {
            assert!(InternalBase::new(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "vane.lan:19798",
            "ftp://x",
            "http://",
            "http://host/",
            "http://host//a",
            "http://host/a/",
            "http://host/p?x=1",
            "http://host/p#f",
            "http://ho st",
            "http://host/中文",
            " http://host",
        ] {
            assert!(InternalBase::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parse_p_path_requires_exact_identity_and_extension() {
        let r = parse_p_path("/p/115/0042/dtctprlmfkl4exiok.mkv").unwrap();
        assert_eq!(r.driver, DriverKind::Open115);
        assert_eq!(r.user_id.as_str(), "0042");
        assert_eq!(r.play_key.as_str(), "dtctprlmfkl4exiok");
        assert_eq!(r.ext.as_str(), "mkv");
        for path in [
            "/p/115/abc.mkv",
            "/p/115/0042/abc",
            "/p/115/0042/abc.",
            "/p/115//abc.mkv",
            "/p/115/%34/abc.mkv",
            "/p/115/0042/vane_0123456789abcdef0123456789abcdef.mkv",
            "/p/115/0042/abc.mkv?x=1",
            "/p/115/0042/abc.mkv#x",
        ] {
            assert!(parse_p_path(path).is_err());
        }
    }

    #[test]
    fn parse_p_path_rejects_injection_and_bad_segments() {
        for bad in [
            "/p/115/0042/a.b.mkv",       // dot inside play_key
            "/p/115/0042/..%2Fetc.mkv",  // percent / dots
            "/p/115/0042/a b.mkv",       // whitespace
            "/p/115/0042/中文.mkv",      // non-ASCII
            "/p/115/0042/abc.MKV",       // uppercase ext
            "/p/115/0042/",              // empty segment
            "/p/115",                    // missing segment
            "/p/P115/abc.mkv",           // driver grammar
            "/p/123/abc.mkv",            // unknown driver
            "/api/115/abc.mkv",          // wrong namespace
            "/p/115/0042/abc.mkv/extra", // extra slash inside segment
        ] {
            assert!(parse_p_path(bad).is_err(), "{bad} should be rejected");
        }
        let err = parse_p_path("/p/123/abc.mkv").unwrap_err();
        assert!(matches!(err, StrmError::BadDriver(_)));
    }

    #[test]
    fn long_play_key_boundary() {
        let k128 = "x".repeat(128);
        let k129 = "x".repeat(129);
        assert!(parse_p_path(&format!("/p/115/0042/{k128}.mkv")).is_ok());
        assert!(parse_p_path(&format!("/p/115/0042/{k129}.mkv")).is_err());
    }

    #[test]
    fn adoption_fingerprint_accepts_exact_and_alias_bases_only() {
        let canonical = InternalBase::new("http://vane.lan:19798").unwrap();
        let alias = InternalBase::new("http://192.168.1.10:19798").unwrap();
        let bases = [&canonical, &alias];
        let expected = build(
            &canonical,
            DriverKind::Open115,
            &UserIdentity::parse("0042").unwrap(),
            &PlayKey::new("dtctprlmfkl4exiok").unwrap(),
            &Ext::new("mkv").unwrap(),
        );
        assert!(is_adoptable_strm_content(
            expected.as_bytes(),
            &expected,
            &bases
        ));
        assert!(is_adoptable_strm_content(
            b"http://192.168.1.10:19798/p/115/0042/dtctprlmfkl4exiok.mkv",
            &expected,
            &bases
        ));
        assert!(
            !is_adoptable_strm_content(
                b"http://192.168.1.10:19798/api/115/dtctprlmfkl4exiok.mkv",
                &expected,
                &bases
            ),
            "must be exactly {{alias}}/p/{{tail}}"
        );
        assert!(
            !is_adoptable_strm_content(
                b"http://192.168.1.10:19798/p/115/0042/dtctprlmfkl4exiok.mp4",
                &expected,
                &bases
            ),
            "different ext"
        );
        for tail in [
            "42/dtctprlmfkl4exiok.mkv",
            "0042/extra/p/115/0042/dtctprlmfkl4exiok.mkv",
        ] {
            assert!(!is_adoptable_strm_content(
                format!("{alias}/p/115/{tail}").as_bytes(),
                &expected,
                &bases
            ));
        }
        assert!(
            !is_adoptable_strm_content(
                b"http://other:19798/p/115/0042/dtctprlmfkl4exiok.mkv",
                &expected,
                &bases
            ),
            "unknown base"
        );
        assert!(
            !is_adoptable_strm_content(
                b"http://vane.lan:19798/p/115/0042/dtctprlmfkl4exiok.mkv\n",
                &expected,
                &bases
            ),
            "trailing newline is not canonical"
        );
    }

    #[test]
    fn managed_url_detection() {
        let b = base();
        let bases = [&b];
        assert!(looks_like_managed_url(
            "http://vane.lan:19798/p/115/0042/abc.mkv",
            &bases
        ));
        assert!(!looks_like_managed_url(
            "http://vane.lan:19798/api/115/abc.mkv",
            &bases
        ));
        assert!(!looks_like_managed_url(
            "http://vane.lan.evil:19798/p/115/0042/abc.mkv",
            &bases
        ));
        assert!(!looks_like_managed_url(
            "http://vane.lan:19798/pp/115/abc.mkv",
            &bases
        ));
    }

    #[test]
    fn ext_from_name() {
        assert_eq!(ext_from_remote_name("Movie.MKV").unwrap().as_str(), "mkv");
        assert_eq!(ext_from_remote_name("Blu-Ray.iso").unwrap().as_str(), "iso");
        assert_eq!(ext_from_remote_name("noext"), None);
        assert_eq!(ext_from_remote_name("x.toolongext"), None);
        assert_eq!(ext_from_remote_name(".hidden"), None); // dot at position 0 → not an extension
    }
}
