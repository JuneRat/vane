//! Per-task inclusion policy. Excluded managed files remain protected from deletion.
use serde::{Deserialize, Serialize};

use crate::{entity::InvariantError, enums::FileCategory};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SyncOptionsParams {
    pub exclude_dirs: Vec<String>,
    pub exclude_files: Vec<String>,
    pub min_video_bytes: u64,
    pub download_nfo: bool,
    pub download_subtitles: bool,
    pub download_images: bool,
}

impl Default for SyncOptionsParams {
    fn default() -> Self {
        Self {
            exclude_dirs: Vec::new(),
            exclude_files: Vec::new(),
            min_video_bytes: 10 * 1024 * 1024,
            download_nfo: true,
            download_subtitles: true,
            download_images: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncOptions(SyncOptionsParams);

impl SyncOptions {
    pub fn new(mut params: SyncOptionsParams) -> Result<Self, InvariantError> {
        if params.min_video_bytes > 1024 * 1024 * 1024 * 1024 {
            return Err(InvariantError(
                "min_video_bytes must be at most 1 TiB".into(),
            ));
        }
        for rules in [&mut params.exclude_dirs, &mut params.exclude_files] {
            if rules.len() > 64 {
                return Err(InvariantError(
                    "exclusion lists must contain at most 64 rules".into(),
                ));
            }
            for rule in rules.iter_mut() {
                if rule.chars().any(char::is_control) {
                    return Err(InvariantError(
                        "exclusion rules must not contain control characters".into(),
                    ));
                }
                *rule = rule.trim().to_owned();
                if rule.is_empty()
                    || rule.chars().count() > 128
                    || rule
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '/' | '\\'))
                    || matches!(rule.as_str(), "." | "..")
                {
                    return Err(InvariantError("exclusion rules must be 1..=128 characters without paths or control characters".into()));
                }
            }
            rules.sort();
            rules.dedup();
        }
        Ok(Self(params))
    }

    pub fn params(&self) -> &SyncOptionsParams {
        &self.0
    }

    /// Names match case-insensitively, with `*` and `?` as the only wildcards.
    /// Every directory component is checked, including a targeted scan's ancestors.
    pub fn includes_directory(&self, relative: &str) -> bool {
        relative.is_empty()
            || relative
                .split('/')
                .all(|name| !matches_rules(&self.0.exclude_dirs, name))
    }

    pub fn includes_file(&self, relative: &str, category: FileCategory, size: u64) -> bool {
        let (dirs, name) = relative.rsplit_once('/').unwrap_or(("", relative));
        self.includes_directory(dirs)
            && !matches_rules(&self.0.exclude_files, name)
            && match category {
                FileCategory::Video => size >= self.0.min_video_bytes,
                FileCategory::Nfo => self.0.download_nfo,
                FileCategory::Subtitle => self.0.download_subtitles,
                FileCategory::Image => self.0.download_images,
            }
    }
}

fn matches_rules(rules: &[String], name: &str) -> bool {
    if rules.is_empty() {
        return false;
    }
    let name: Vec<_> = name.to_lowercase().chars().collect();
    rules
        .iter()
        .any(|rule| glob_matches(&rule.to_lowercase(), &name))
}

/// Dynamic programming keeps repeated wildcards bounded; no recursive backtracking.
fn glob_matches(pattern: &str, name: &[char]) -> bool {
    let mut previous = vec![false; name.len() + 1];
    previous[0] = true;
    for token in pattern.chars() {
        let mut next = vec![false; name.len() + 1];
        next[0] = token == '*' && previous[0];
        for (i, &c) in name.iter().enumerate() {
            next[i + 1] = if token == '*' {
                previous[i + 1] || next[i]
            } else {
                previous[i] && (token == '?' || token == c)
            };
        }
        previous = next;
    }
    previous[name.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_filters_cover_ancestors_wildcards_unicode_sizes_and_metadata_switches() {
        let options = SyncOptions::new(SyncOptionsParams {
            exclude_dirs: vec!["@eaDir".into(), "Extras".into(), "花絮".into()],
            exclude_files: vec!["*预告片*".into(), "sample?.*".into()],
            min_video_bytes: 100,
            download_nfo: false,
            download_subtitles: false,
            download_images: false,
        })
        .unwrap();
        for path in [
            "Movie/EXTRAS/x.mkv",
            "@eaDir/child/x.mkv",
            "花絮/x.mkv",
            "Movie/预告片1.mkv",
            "sample1.MKV",
        ] {
            assert!(
                !options.includes_file(path, FileCategory::Video, 1000),
                "{path}"
            );
        }
        assert!(options.includes_directory(""));
        assert!(!options.includes_directory("Movie/Extras/child"));
        assert!(!options.includes_file("movie.mkv", FileCategory::Video, 99));
        assert!(options.includes_file("movie.mkv", FileCategory::Video, 100));
        for category in [
            FileCategory::Nfo,
            FileCategory::Subtitle,
            FileCategory::Image,
        ] {
            assert!(!options.includes_file("movie.nfo", category, 1));
            assert!(SyncOptions::default().includes_file("movie.nfo", category, 1));
        }
        let zero = SyncOptions::new(SyncOptionsParams {
            min_video_bytes: 0,
            ..Default::default()
        })
        .unwrap();
        assert!(zero.includes_file("short.mkv", FileCategory::Video, 1));
    }

    #[test]
    fn invalid_stored_or_external_options_cannot_bypass_construction() {
        for rule in ["", "../Extras", "a/b", "a\\b", "..", "a\n"] {
            let options = SyncOptionsParams {
                exclude_dirs: vec![rule.into()],
                ..Default::default()
            };
            assert!(SyncOptions::new(options).is_err(), "{rule:?}");
        }
        assert!(
            SyncOptions::new(SyncOptionsParams {
                exclude_files: vec!["x".into(); 65],
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            SyncOptions::new(SyncOptionsParams {
                min_video_bytes: u64::MAX,
                ..Default::default()
            })
            .is_err()
        );
        assert!(serde_json::from_str::<SyncOptionsParams>(r#"{"download_nfos":false}"#).is_err());
        let defaults: SyncOptionsParams = serde_json::from_str("{}").unwrap();
        assert_eq!(SyncOptions::new(defaults).unwrap(), SyncOptions::default());
        let wildcard = SyncOptions::new(SyncOptionsParams {
            exclude_files: vec!["*a*a*a*a*b".into()],
            ..Default::default()
        })
        .unwrap();
        assert!(wildcard.includes_file(&"a".repeat(2048), FileCategory::Nfo, 1));
    }
}
