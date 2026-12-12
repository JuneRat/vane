//! Path governance (architecture.md §6.5).
//!
//! Pure string-level invariants for local paths. Filesystem-level defences
//! (`dirfd` + `O_NOFOLLOW`, non-clobbering renames) live in `vane-library-adapter`; this
//! module makes sure nothing reaching that layer contains forbidden components,
//! SMB-illegal characters, Windows device names, over-long components or
//! overlapping task roots.

use std::fmt;

use unicode_normalization::UnicodeNormalization;

use crate::ids::FileId;

/// Temporary-file prefix used by atomic writes; never a legal final component.
pub const TEMP_PREFIX: &str = ".vane.tmp.";

/// Default `max_component_bytes` (240 B, eCryptfs deployments use 130 B).
pub const DEFAULT_MAX_COMPONENT_BYTES: usize = 240;

/// Path governance violations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    /// Component contains a NUL byte.
    #[error("path component contains NUL")]
    ContainsNul,
    /// Component is empty, `.` or `..` after sanitisation.
    #[error("empty or reserved path component: {0:?}")]
    ReservedComponent(String),
    /// `max_component_bytes` outside the supported range.
    #[error("max_component_bytes must be 32..=255, got {0}")]
    InvalidMaxComponentBytes(usize),
    /// `local_root` is not an absolute, normalisable path.
    #[error("invalid local_root {0:?}: must be an absolute path without '..' or NUL")]
    InvalidLocalRoot(String),
    /// Two task roots are equal or nested.
    #[error("local_root {a:?} overlaps {b:?}: task roots must be disjoint, not nested")]
    OverlappingRoots { a: String, b: String },
    /// A relative path contains forbidden components.
    #[error("invalid relative path {0:?}: {1}")]
    InvalidRelativePath(String, &'static str),
}

/// Windows / SMB reserved device names (case-insensitive), matched against the
/// stem before the first dot.
const RESERVED_STEMS: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Characters SMB and Windows cannot represent in a name.
fn is_smb_illegal(c: char) -> bool {
    c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

/// A sanitised, length-bounded path component.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Component(Box<str>);

impl Component {
    /// The component text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Component {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Per-task path policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathPolicy {
    max_component_bytes: usize,
}

impl Default for PathPolicy {
    fn default() -> Self {
        Self {
            max_component_bytes: DEFAULT_MAX_COMPONENT_BYTES,
        }
    }
}

impl PathPolicy {
    /// Create a policy; `max_component_bytes` must be `32..=255`.
    pub fn new(max_component_bytes: usize) -> Result<Self, PathError> {
        if (32..=255).contains(&max_component_bytes) {
            Ok(Self {
                max_component_bytes,
            })
        } else {
            Err(PathError::InvalidMaxComponentBytes(max_component_bytes))
        }
    }

    /// The configured byte limit for one path component.
    #[must_use]
    pub fn max_component_bytes(&self) -> usize {
        self.max_component_bytes
    }

    /// Sanitise one remote name into a safe local component:
    /// NFC → replace SMB/control characters with `_` → strip trailing dots/spaces
    /// → escape Windows device names → escape the temp-file prefix → truncate
    /// with a 6-hex deterministic hash when over `max_component_bytes`.
    pub fn sanitize(&self, raw: &str) -> Result<Component, PathError> {
        if raw.contains('\0') {
            return Err(PathError::ContainsNul);
        }
        let nfc: String = raw.nfc().collect();
        let replaced: String = nfc
            .chars()
            .map(|c| if is_smb_illegal(c) { '_' } else { c })
            .collect();
        // Trailing dots/spaces go first so "CON " or "NUL .txt" cannot slip past the
        // reserved-name check (Windows treats them as the device name).
        let mut cleaned = replaced.trim_end_matches(['.', ' ']).to_owned();
        let (stem, rest) = cleaned
            .split_once('.')
            .map_or((cleaned.as_str(), None), |(s, r)| (s, Some(r)));
        let stem_trimmed = stem.trim_end_matches(['.', ' ']);
        if RESERVED_STEMS.contains(&stem_trimmed.to_ascii_uppercase().as_str()) {
            cleaned = match rest {
                Some(r) => format!("{stem_trimmed}_.{r}"),
                None => format!("{stem_trimmed}_"),
            };
        }
        if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
            return Err(PathError::ReservedComponent(raw.to_owned()));
        }
        // A final name that looks like a `.vane.tmp.*` leftover would be deleted by
        // the stale-temp sweep, so neutralise the prefix.
        if cleaned.starts_with(TEMP_PREFIX) {
            cleaned = format!("_{cleaned}");
        }
        if cleaned.len() > self.max_component_bytes {
            return self.truncate_with_hash(&cleaned);
        }
        Ok(Component(cleaned.into()))
    }

    /// Deterministically disambiguate two managed files that sanitise to the
    /// same component: insert `.{hash6(file_id)}` before the final extension, then
    /// re-apply the byte limit (architecture.md §6.5 "受管同目录碰撞按 file_id
    /// 确定性后缀消歧"). Accepts only an already-sanitised [`Component`].
    pub fn disambiguate(
        &self,
        component: &Component,
        file_id: &FileId,
    ) -> Result<Component, PathError> {
        let (stem, ext) = split_extension(component.as_str());
        let tagged = format!("{stem}.{}{ext}", hash6(file_id.as_str().as_bytes()));
        if tagged.len() > self.max_component_bytes {
            return self.truncate_with_hash(&tagged);
        }
        Ok(Component(tagged.into()))
    }

    fn truncate_with_hash(&self, name: &str) -> Result<Component, PathError> {
        // Keep a short extension; drop an unusually long one so the stem keeps at least one byte.
        let (mut stem, mut ext) = split_extension(name);
        if self.max_component_bytes < 8 + ext.len() {
            stem = name;
            ext = "";
        }
        let stem_budget = self.max_component_bytes - 7 - ext.len();
        let cut = floor_char_boundary(stem, stem_budget);
        let candidate = format!("{}.{}{ext}", &stem[..cut], hash6(name.as_bytes()));
        debug_assert!(candidate.len() <= self.max_component_bytes);
        Ok(Component(candidate.into()))
    }
}

/// Split `"name.ext"` into `("name", ".ext")`; no dot → `(name, "")`.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// Largest byte index `<= max` that is a char boundary.
fn floor_char_boundary(s: &str, max: usize) -> usize {
    if s.len() <= max {
        return s.len();
    }
    let mut i = max;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// First 3 bytes of BLAKE3 as 6 lowercase hex characters — the deterministic
/// short hash used by truncation and collision disambiguation.
#[must_use]
pub fn hash6(input: &[u8]) -> String {
    blake3::hash(input).as_bytes()[..3]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A normalised absolute local root (`sync_tasks.local_root`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalRoot(Box<str>);

impl LocalRoot {
    /// Normalised path text (no trailing slash except for `/`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LocalRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Normalise an absolute path lexically: drop empty segments and `.`, reject
/// `..` and NUL, strip the trailing slash. Symlink resolution is deliberately
/// left to `vane-library-adapter` at runtime.
pub fn normalize_local_root(raw: &str) -> Result<LocalRoot, PathError> {
    let invalid = || PathError::InvalidLocalRoot(raw.to_owned());
    if !raw.starts_with('/') || raw.contains('\0') {
        return Err(invalid());
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => return Err(invalid()),
            other => parts.push(other),
        }
    }
    let joined = format!("/{}", parts.join("/"));
    Ok(LocalRoot(joined.into()))
}

/// A normalised absolute *remote* path (`sync_tasks.remote_root_path`), using
/// the same lexical rules as [`LocalRoot`] — netdisk paths are `/`-separated.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RemotePath(Box<str>);

impl RemotePath {
    /// Normalised path text (no trailing slash except for `/`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Normalise a remote absolute path.
    pub fn new(raw: &str) -> Result<Self, PathError> {
        normalize_local_root(raw).map(|r| Self(r.0))
    }
}

impl fmt::Display for RemotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Reject equal or nested roots across tasks (pairwise; the task count is small).
pub fn ensure_disjoint_roots<'a>(
    roots: impl IntoIterator<Item = &'a LocalRoot>,
) -> Result<(), PathError> {
    let roots: Vec<&LocalRoot> = roots.into_iter().collect();
    for (i, a) in roots.iter().enumerate() {
        for b in &roots[i + 1..] {
            if is_nested(a.as_str(), b.as_str()) || is_nested(b.as_str(), a.as_str()) {
                return Err(PathError::OverlappingRoots {
                    a: a.as_str().to_owned(),
                    b: b.as_str().to_owned(),
                });
            }
        }
    }
    Ok(())
}

fn is_nested(parent: &str, child: &str) -> bool {
    parent == child
        || child
            .strip_prefix(parent)
            .is_some_and(|rest| parent == "/" || rest.starts_with('/'))
}

/// Validate a slash-separated relative path (the form stored in
/// `media_files.local_rel_path`): no leading slash, no empty, `.` or `..`
/// components, no NUL, every component within the filesystem limit.
pub fn validate_relative_path(rel: &str) -> Result<(), PathError> {
    if rel.is_empty() {
        return Err(PathError::InvalidRelativePath(rel.to_owned(), "empty path"));
    }
    if rel.starts_with('/') || rel.ends_with('/') {
        return Err(PathError::InvalidRelativePath(
            rel.to_owned(),
            "must not start or end with '/'",
        ));
    }
    if rel.contains('\0') {
        return Err(PathError::InvalidRelativePath(
            rel.to_owned(),
            "contains NUL",
        ));
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(PathError::InvalidRelativePath(
                rel.to_owned(),
                "empty, '.' or '..' component",
            ));
        }
        if seg.len() > 255 {
            return Err(PathError::InvalidRelativePath(
                rel.to_owned(),
                "component exceeds 255 bytes",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn san(raw: &str) -> String {
        PathPolicy::default()
            .sanitize(raw)
            .unwrap()
            .as_str()
            .to_owned()
    }

    #[test]
    fn nfc_normalisation_and_smb_illegal_replacement() {
        // "e" + combining acute accent → NFC "é"
        assert_eq!(san("e\u{301}tude"), "étude");
        assert_eq!(san("a/b\\c:d*e?f\"g<h>i|j"), "a_b_c_d_e_f_g_h_i_j");
        assert_eq!(san("ctrl\u{1}char"), "ctrl_char");
        assert_eq!(san("中文 电影.mkv"), "中文 电影.mkv");
    }

    #[test]
    fn windows_reserved_names_get_suffix() {
        assert_eq!(san("CON"), "CON_");
        assert_eq!(san("con"), "con_");
        assert_eq!(san("CoM1.txt"), "CoM1_.txt");
        assert_eq!(san("lpt9.mkv.strm"), "lpt9_.mkv.strm");
        assert_eq!(san("CONSOLE"), "CONSOLE"); // not reserved
        assert_eq!(san("aux."), "aux_"); // reserved + trailing dot stripped
    }

    #[test]
    fn trailing_dots_and_spaces_are_stripped() {
        assert_eq!(san("Movie .mkv "), "Movie .mkv");
        assert_eq!(san("name..."), "name");
        assert_eq!(san("name. . "), "name");
        assert_eq!(san(".hidden"), ".hidden"); // leading dot is fine
    }

    #[test]
    fn reserved_components_are_rejected() {
        for bad in ["", ".", "..", "...", " . ", ".. "] {
            assert!(PathPolicy::default().sanitize(bad).is_err(), "{bad:?}");
        }
        assert!(PathPolicy::default().sanitize("a\0b").is_err());
        // Components made only of illegal characters collapse to a safe placeholder.
        assert_eq!(san("/"), "_");
        assert_eq!(san("??"), "__");
    }

    #[test]
    fn truncation_keeps_extension_and_appends_deterministic_hash() {
        let policy = PathPolicy::new(32).unwrap();
        let long = "a".repeat(40) + ".mkv";
        let c1 = policy.sanitize(&long).unwrap();
        let c2 = policy.sanitize(&long).unwrap();
        assert_eq!(c1, c2, "hash is deterministic");
        assert_eq!(c1.as_str().len(), 32);
        assert!(c1.as_str().ends_with(".mkv"));
        // stem = 32 - 7 - 4 = 21 bytes: 14 'a' + '.' + 6 hex
        assert!(c1.as_str().starts_with(&"a".repeat(14)));
        // Different inputs → different hashes (barring a 24-bit collision).
        let other = "b".repeat(40) + ".mkv";
        assert_ne!(policy.sanitize(&other).unwrap(), c1);

        // Multi-byte characters are cut on a char boundary.
        let cjk = "中".repeat(40) + ".mkv";
        let c = policy.sanitize(&cjk).unwrap();
        assert_eq!(c.as_str().len(), 32);
        assert!(c.as_str().ends_with(".mkv"));
        assert!(
            c.as_str().starts_with(&"中".repeat(7)),
            "7 CJK chars = 21 bytes = stem budget"
        );
    }

    #[test]
    fn truncation_without_extension() {
        let policy = PathPolicy::new(32).unwrap();
        let c = policy.sanitize(&"x".repeat(33)).unwrap();
        assert!(c.as_str().contains('.') && c.as_str().len() == 32);
    }

    #[test]
    fn disambiguate_inserts_file_id_hash_before_extension() {
        let policy = PathPolicy::default();
        let id = FileId::new("2323423573680609857").unwrap();
        let cmp = |raw: &str| policy.sanitize(raw).unwrap();
        // The hash goes right before the final extension (architecture.md §6.3:
        // `{stem} - {ext}.{hash6}.strm`).
        let d = policy.disambiguate(&cmp("Movie.mkv.strm"), &id).unwrap();
        let expected_hash = hash6(b"2323423573680609857");
        assert_eq!(d.as_str(), format!("Movie.mkv.{expected_hash}.strm"));
        let d2 = policy
            .disambiguate(&cmp("Movie.mkv.strm"), &FileId::new("1").unwrap())
            .unwrap();
        assert_ne!(d, d2);
        let bare = policy.disambiguate(&cmp("Poster"), &id).unwrap();
        assert_eq!(bare.as_str(), format!("Poster.{expected_hash}"));
        // and it still respects the byte limit
        let long = cmp(&format!("{}.mkv", "a".repeat(245)));
        let d = policy.disambiguate(&long, &id).unwrap();
        assert!(d.as_str().len() <= 240 && d.as_str().ends_with(".mkv"));
    }

    #[test]
    fn policy_bounds() {
        assert!(PathPolicy::new(31).is_err());
        assert!(PathPolicy::new(32).is_ok());
        assert!(PathPolicy::new(255).is_ok());
        assert!(PathPolicy::new(256).is_err());
        assert_eq!(PathPolicy::default().max_component_bytes(), 240);
    }

    #[test]
    fn local_root_normalisation() {
        assert_eq!(
            normalize_local_root("/volume1/media//movies/./")
                .unwrap()
                .as_str(),
            "/volume1/media/movies"
        );
        assert_eq!(normalize_local_root("/").unwrap().as_str(), "/");
        for bad in ["volume1/media", "../media", "/a/../b", "/a\0b", "", "/./.."] {
            assert!(normalize_local_root(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn overlapping_roots_are_rejected_in_both_directions() {
        let a = normalize_local_root("/media").unwrap();
        let b = normalize_local_root("/media/movies").unwrap();
        let c = normalize_local_root("/media2").unwrap(); // sibling prefix, NOT nested
        let d = normalize_local_root("/other").unwrap();
        assert!(ensure_disjoint_roots([&a, &b]).is_err());
        assert!(ensure_disjoint_roots([&b, &a]).is_err());
        assert!(ensure_disjoint_roots([&a, &a]).is_err());
        assert!(ensure_disjoint_roots([&a, &c, &d]).is_ok());
        let root = normalize_local_root("/").unwrap();
        assert!(ensure_disjoint_roots([&root, &d]).is_err());
    }

    #[test]
    fn relative_path_validation() {
        assert!(validate_relative_path("Movies/Movie (2024)/Movie.strm").is_ok());
        assert!(validate_relative_path("中文名/文件.mkv").is_ok());
        for bad in [
            "", "/abs", "a/", "a//b", "./a", "a/./b", "a/../b", "..", "a\0",
        ] {
            assert!(validate_relative_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn hash6_shape() {
        assert_eq!(hash6(b"x").len(), 6);
        assert!(
            hash6(b"x")
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
    }
}
