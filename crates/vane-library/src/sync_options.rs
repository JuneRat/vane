//! Per-task inclusion policy. Excluded managed files remain protected from deletion.
use serde::{Deserialize, Serialize};

use crate::{entity::LibraryInvariantError, enums::FileCategory};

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

/// First exclusion reason, borrowing the validated rule and sample where possible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum SyncDecision<'a> {
    Included,
    UnsupportedExtension,
    ExcludedDirectory {
        pattern: &'a str,
        component: &'a str,
    },
    ExcludedFile {
        pattern: &'a str,
    },
    VideoTooSmall {
        minimum_bytes: u64,
    },
    MetadataDisabled,
}

impl SyncDecision<'_> {
    pub fn included(&self) -> bool {
        matches!(self, Self::Included)
    }
}

impl SyncOptions {
    pub fn new(mut params: SyncOptionsParams) -> Result<Self, LibraryInvariantError> {
        if params.min_video_bytes > 1024 * 1024 * 1024 * 1024 {
            return Err(LibraryInvariantError(
                "min_video_bytes must be at most 1 TiB".into(),
            ));
        }
        for rules in [&mut params.exclude_dirs, &mut params.exclude_files] {
            if rules.len() > 64 {
                return Err(LibraryInvariantError(
                    "exclusion lists must contain at most 64 rules".into(),
                ));
            }
            for rule in rules.iter_mut() {
                if rule.chars().any(char::is_control) {
                    return Err(LibraryInvariantError(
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
                    return Err(LibraryInvariantError("exclusion rules must be 1..=128 characters without paths or control characters".into()));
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
        self.evaluate_directory(relative).included()
    }

    pub fn includes_file(&self, relative: &str, category: FileCategory, size: u64) -> bool {
        self.evaluate_file(relative, Some(category), size)
            .included()
    }

    pub fn evaluate_directory<'a>(&'a self, relative: &'a str) -> SyncDecision<'a> {
        if !relative.is_empty() {
            for component in relative.split('/') {
                if let Some(pattern) = matching_rule(&self.0.exclude_dirs, component) {
                    return SyncDecision::ExcludedDirectory { pattern, component };
                }
            }
        }
        SyncDecision::Included
    }

    /// Classification precedes filtering. Within the policy, check ancestors,
    /// then filename, then size/metadata switches. This is not an import plan.
    pub fn evaluate_file<'a>(
        &'a self,
        relative: &'a str,
        category: Option<FileCategory>,
        size: u64,
    ) -> SyncDecision<'a> {
        let Some(category) = category else {
            return SyncDecision::UnsupportedExtension;
        };
        let (dirs, name) = relative.rsplit_once('/').unwrap_or(("", relative));
        let directory = self.evaluate_directory(dirs);
        if !directory.included() {
            return directory;
        }
        if let Some(pattern) = matching_rule(&self.0.exclude_files, name) {
            return SyncDecision::ExcludedFile { pattern };
        }
        match category {
            FileCategory::Video if size < self.0.min_video_bytes => SyncDecision::VideoTooSmall {
                minimum_bytes: self.0.min_video_bytes,
            },
            FileCategory::Nfo if !self.0.download_nfo => SyncDecision::MetadataDisabled,
            FileCategory::Subtitle if !self.0.download_subtitles => SyncDecision::MetadataDisabled,
            FileCategory::Image if !self.0.download_images => SyncDecision::MetadataDisabled,
            _ => SyncDecision::Included,
        }
    }
}

fn matching_rule<'a>(rules: &'a [String], name: &str) -> Option<&'a str> {
    if rules.is_empty() {
        return None;
    }
    let name: Vec<_> = name.to_lowercase().chars().collect();
    rules
        .iter()
        .find(|rule| glob_matches(&rule.to_lowercase(), &name))
        .map(String::as_str)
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
    fn explanations_share_runtime_decisions_and_report_normalized_patterns() {
        let options = SyncOptions::new(SyncOptionsParams {
            exclude_dirs: vec![" Extras ".into(), "*花絮*".into(), "Extras".into()],
            exclude_files: vec!["sample?.*".into(), "*预告片*".into()],
            min_video_bytes: 100,
            download_nfo: false,
            download_subtitles: false,
            download_images: false,
        })
        .unwrap();
        for (path, category, size, expected) in [
            (
                "Movie/EXTRAS/sample1.mkv",
                FileCategory::Video,
                1,
                SyncDecision::ExcludedDirectory {
                    pattern: "Extras",
                    component: "EXTRAS",
                },
            ),
            (
                "Movie/幕后花絮/x.mkv",
                FileCategory::Video,
                100,
                SyncDecision::ExcludedDirectory {
                    pattern: "*花絮*",
                    component: "幕后花絮",
                },
            ),
            (
                "sample中.MKV",
                FileCategory::Video,
                1,
                SyncDecision::ExcludedFile {
                    pattern: "sample?.*",
                },
            ),
            (
                "预告片.mkv",
                FileCategory::Video,
                100,
                SyncDecision::ExcludedFile {
                    pattern: "*预告片*",
                },
            ),
            (
                "movie.mkv",
                FileCategory::Video,
                99,
                SyncDecision::VideoTooSmall { minimum_bytes: 100 },
            ),
            (
                "movie.mkv",
                FileCategory::Video,
                100,
                SyncDecision::Included,
            ),
            (
                "movie.mkv",
                FileCategory::Video,
                u64::MAX,
                SyncDecision::Included,
            ),
            (
                "movie.nfo",
                FileCategory::Nfo,
                100,
                SyncDecision::MetadataDisabled,
            ),
            (
                "movie.srt",
                FileCategory::Subtitle,
                100,
                SyncDecision::MetadataDisabled,
            ),
            (
                "poster.jpg",
                FileCategory::Image,
                100,
                SyncDecision::MetadataDisabled,
            ),
        ] {
            assert_eq!(options.evaluate_file(path, Some(category), size), expected);
            assert_eq!(
                options.includes_file(path, category, size),
                expected.included()
            );
        }
        assert_eq!(
            options.evaluate_file("Extras/readme.txt", None, 0),
            SyncDecision::UnsupportedExtension
        );
        for path in ["", "Movie", "Movie/Extras/child", "花絮"] {
            assert_eq!(
                options.includes_directory(path),
                options.evaluate_directory(path).included()
            );
        }
        assert_eq!(options.params().exclude_dirs, ["*花絮*", "Extras"]);
    }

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
