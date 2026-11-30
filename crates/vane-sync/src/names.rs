//! Classification and local naming rules (architecture.md §6.3, §6.5).
//!
//! Pure functions: sanitisation comes from `vane_core::path::PathPolicy`; this
//! module only decides *which* sanitised name a remote file gets.
//!
//! Sticky `.strm` naming: a new video first tries `{stem}.strm`; if a managed
//! sibling already holds that name it becomes `{stem} - {ext}.strm` (Emby
//! never merges `.strm` versions, and `{stem}.{ext}.strm` produced dirty
//! titles); only a second collision gets the deterministic `file_id` hash via
//! `PathPolicy::disambiguate` (`{stem} - {ext}.{hash6}.strm`). Existing
//! `ACTIVE` paths are never renamed — callers decide stickiness.

use std::collections::HashSet;

use vane_core::{
    enums::FileCategory,
    ids::{Ext, FileId},
    path::{Component, PathError, PathPolicy, validate_relative_path},
    strm::ext_from_remote_name,
};

/// Videos below this size are samples and never materialised.
pub const VIDEO_SAMPLE_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Subtitle / NFO download ceiling.
pub const SUBTITLE_NFO_MAX_BYTES: u64 = 50 * 1024 * 1024;
/// Image download ceiling.
pub const IMAGE_MAX_BYTES: u64 = 30 * 1024 * 1024;

/// Extension whitelists from the static configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classifier {
    video: Vec<Ext>,
    subtitle: Vec<Ext>,
    image: Vec<Ext>,
    nfo: Ext,
}

impl Classifier {
    /// Build from the configured whitelists.
    #[must_use]
    pub fn new(video: Vec<Ext>, subtitle: Vec<Ext>, image: Vec<Ext>, nfo: Ext) -> Self {
        Self {
            video,
            subtitle,
            image,
            nfo,
        }
    }

    /// Category of a remote file name by its extension; `None` = ignore (misc).
    #[must_use]
    pub fn category(&self, name: &str) -> Option<FileCategory> {
        let ext = ext_from_remote_name(name)?;
        if self.nfo == ext {
            Some(FileCategory::Nfo)
        } else if self.video.contains(&ext) {
            Some(FileCategory::Video)
        } else if self.subtitle.contains(&ext) {
            Some(FileCategory::Subtitle)
        } else if self.image.contains(&ext) {
            Some(FileCategory::Image)
        } else {
            None
        }
    }

    /// Maximum size Vane downloads for a metadata category.
    #[must_use]
    pub fn max_bytes(&self, category: FileCategory) -> u64 {
        match category {
            FileCategory::Image => IMAGE_MAX_BYTES,
            FileCategory::Video | FileCategory::Subtitle | FileCategory::Nfo => {
                SUBTITLE_NFO_MAX_BYTES
            }
        }
    }
}

/// Split a remote relative path into validated components (`dirs…`, `name`).
pub fn split_remote(rel: &str) -> Result<(Vec<&str>, &str), PathError> {
    validate_relative_path(rel)?;
    let (dir, name) = match rel.rsplit_once('/') {
        Some((d, n)) => (d, n),
        None => ("", rel),
    };
    let dirs = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    Ok((dirs, name))
}

/// Sanitised local directory components for the directory part of a remote
/// path (empty for the task root).
pub fn local_dir_components(
    policy: &PathPolicy,
    remote_dirs: &[&str],
) -> Result<Vec<Component>, PathError> {
    remote_dirs.iter().map(|c| policy.sanitize(c)).collect()
}

/// The directory part of a local relative path (`""` at the root).
#[must_use]
pub fn parent_of(local_rel: &str) -> &str {
    local_rel.rsplit_once('/').map_or("", |(d, _)| d)
}

/// Join sanitised directory components and a file name into a relative path.
#[must_use]
pub fn join_rel(dir: &[Component], file_name: &str) -> String {
    let mut s = String::new();
    for c in dir {
        s.push_str(c.as_str());
        s.push('/');
    }
    s.push_str(file_name);
    s
}

/// Stem of a remote file name (extension removed; a leading-dot name keeps
/// its dot because that is not an extension separator).
#[must_use]
pub fn remote_stem(name: &str) -> &str {
    name.rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or(name, |(stem, _)| stem)
}

/// Local name for a *new* video: `{stem}.strm`, else `{stem} - {ext}.strm`,
/// else `{stem} - {ext}.{hash6(file_id)}.strm`. `taken` lists the file names
/// managed rows already hold in the same local directory.
pub fn video_name(
    policy: &PathPolicy,
    remote_name: &str,
    ext: &Ext,
    file_id: &FileId,
    taken: &HashSet<String>,
) -> Result<String, PathError> {
    let stem = remote_stem(remote_name);
    let first = policy.sanitize(&format!("{stem}.strm"))?;
    if !taken.contains(first.as_str()) {
        return Ok(first.as_str().to_owned());
    }
    let second = policy.sanitize(&format!("{stem} - {ext}.strm"))?;
    if !taken.contains(second.as_str()) {
        return Ok(second.as_str().to_owned());
    }
    Ok(policy.disambiguate(&second, file_id)?.as_str().to_owned())
}

/// Local name for a metadata file: the sanitised remote name, disambiguated
/// by `file_id` when a managed sibling already holds it.
pub fn meta_name(
    policy: &PathPolicy,
    remote_name: &str,
    file_id: &FileId,
    taken: &HashSet<String>,
) -> Result<String, PathError> {
    let plain = policy.sanitize(remote_name)?;
    if !taken.contains(plain.as_str()) {
        return Ok(plain.as_str().to_owned());
    }
    Ok(policy.disambiguate(&plain, file_id)?.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classifier() -> Classifier {
        let exts = |v: &[&str]| v.iter().map(|e| Ext::new(e).unwrap()).collect();
        Classifier::new(
            exts(&["mkv", "mp4", "iso"]),
            exts(&["srt", "ass"]),
            exts(&["jpg", "png"]),
            Ext::new("nfo").unwrap(),
        )
    }

    #[test]
    fn classification_follows_whitellists_and_ignores_the_rest() {
        let c = classifier();
        assert_eq!(c.category("Movie.MKV"), Some(FileCategory::Video));
        assert_eq!(c.category("movie.nfo"), Some(FileCategory::Nfo));
        assert_eq!(c.category("sub.ass"), Some(FileCategory::Subtitle));
        assert_eq!(c.category("poster.jpg"), Some(FileCategory::Image));
        assert_eq!(c.category("README.txt"), None);
        assert_eq!(c.category("archive.zip"), None);
        assert_eq!(c.max_bytes(FileCategory::Image), 30 * 1024 * 1024);
        assert_eq!(c.max_bytes(FileCategory::Subtitle), 50 * 1024 * 1024);
    }

    #[test]
    fn sticky_strm_naming_escalates_only_on_managed_collisions() {
        let policy = PathPolicy::default();
        let id = FileId::new("2323423573680609857").unwrap();
        let mkv = Ext::new("mkv").unwrap();
        let mp4 = Ext::new("mp4").unwrap();
        let taken = HashSet::new();
        assert_eq!(
            video_name(&policy, "Movie (2024).mkv", &mkv, &id, &taken).unwrap(),
            "Movie (2024).strm"
        );
        // A managed sibling already holds {stem}.strm → "{stem} - {ext}.strm".
        let taken: HashSet<String> = ["Movie (2024).strm".to_owned()].into();
        assert_eq!(
            video_name(&policy, "Movie (2024).mp4", &mp4, &id, &taken).unwrap(),
            "Movie (2024) - mp4.strm"
        );
        // Second collision → deterministic file_id hash before the final extension.
        let taken: HashSet<String> = [
            "Movie (2024).strm".to_owned(),
            "Movie (2024) - mp4.strm".to_owned(),
        ]
        .into();
        let third = video_name(&policy, "Movie (2024).mp4", &mp4, &id, &taken).unwrap();
        let hash = vane_core::path::hash6(id.as_str().as_bytes());
        assert_eq!(third, format!("Movie (2024) - mp4.{hash}.strm"));
        // Different file ids disambiguate differently.
        let other = video_name(
            &policy,
            "Movie (2024).mp4",
            &mp4,
            &FileId::new("1").unwrap(),
            &taken,
        )
        .unwrap();
        assert_ne!(third, other);
        // Illegal characters are cleaned on the way in and the byte limit holds.
        let long = format!("{}.mkv", "a".repeat(245));
        let n = video_name(&policy, &long, &mkv, &id, &taken).unwrap();
        assert!(n.len() <= 240 && n.ends_with(".strm"));
        assert_eq!(
            video_name(&policy, "CON.mkv", &mkv, &id, &HashSet::new()).unwrap(),
            "CON_.strm"
        );
        assert_eq!(
            video_name(&policy, "A:B.mkv", &mkv, &id, &HashSet::new()).unwrap(),
            "A_B.strm"
        );
        // No extension on the remote name still yields a plain {stem}.strm.
        assert_eq!(
            video_name(&policy, "Movie", &mkv, &id, &HashSet::new()).unwrap(),
            "Movie.strm"
        );
    }

    #[test]
    fn metadata_names_disambiguate_by_file_id() {
        let policy = PathPolicy::default();
        let id = FileId::new("42").unwrap();
        assert_eq!(
            meta_name(&policy, "Movie.nfo", &id, &HashSet::new()).unwrap(),
            "Movie.nfo"
        );
        let taken: HashSet<String> = ["Movie.nfo".to_owned()].into();
        assert_eq!(
            meta_name(&policy, "Movie.nfo", &id, &taken).unwrap(),
            format!("Movie.{}.nfo", vane_core::path::hash6(b"42"))
        );
    }

    #[test]
    fn remote_paths_split_and_join() {
        assert_eq!(
            split_remote("a/b/c.mkv").unwrap(),
            (vec!["a", "b"], "c.mkv")
        );
        assert_eq!(split_remote("c.mkv").unwrap(), (vec![], "c.mkv"));
        assert!(split_remote("/abs").is_err());
        assert!(split_remote("../x").is_err());
        let policy = PathPolicy::default();
        let comps = local_dir_components(&policy, &["Movies", "2024: Hits"]).unwrap();
        assert_eq!(comps[1].as_str(), "2024_ Hits");
        assert_eq!(join_rel(&comps, "x.strm"), "Movies/2024_ Hits/x.strm");
        assert_eq!(join_rel(&[], "x.strm"), "x.strm");
        assert_eq!(parent_of("a/b/x.strm"), "a/b");
        assert_eq!(parent_of("x.strm"), "");
        assert_eq!(remote_stem("Movie.mkv"), "Movie");
        assert_eq!(remote_stem(".hidden"), ".hidden");
        assert_eq!(remote_stem("a.b.mkv"), "a.b");
    }
}
