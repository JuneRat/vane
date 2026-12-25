use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use super::OrganizerError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CleanupMode {
    Delete,
    MoveToTrashDir,
    /// Conservative default until the write protocol is verified.
    #[default]
    Keep,
}

impl CleanupMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Delete => "DELETE",
            Self::MoveToTrashDir => "MOVE_TO_TRASH_DIR",
            Self::Keep => "KEEP",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FolderLayout {
    Seasons,
    Preserve,
}

/// A pipeline always receives a name without its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NamingInput {
    VideoStem,
    DirectoryName,
    /// The original video/directory name that produced the folder name.
    MatchedSource,
    FolderName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE", deny_unknown_fields)]
pub enum RenameOperation {
    Replace {
        pattern: String,
        replacement: String,
        #[serde(default = "enabled")]
        replace_all: bool,
        #[serde(default)]
        require_match: bool,
    },
    /// Expand the capture template into the entire next value. All matches must
    /// produce the same value, otherwise extraction is ambiguous.
    Extract {
        pattern: String,
        replacement: String,
    },
    Uppercase {},
    Lowercase {},
}

fn enabled() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameStep {
    pub name: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub operation: RenameOperation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenamePipeline {
    pub input: NamingInput,
    pub steps: Vec<RenameStep>,
}

/// Server-observed top-level identities protected for this write authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxBaseline {
    /// Current observation only. Never carried forward by the saved rule.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub downloading: std::collections::BTreeSet<String>,
    pub revision: uuid::Uuid,
    pub protected: std::collections::BTreeSet<String>,
}

pub const MAX_PROTECTED: usize = 1000;

/// Untrusted configuration parameters. Construct an engine before using them.
/// Version 2 replaces the undeployed fixed naming configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OrganizerRuleConfig {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub addons: Vec<super::NamingAddon>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub addon_order: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    // Retained only to reproduce hashes of existing execution snapshots.
    pub check_minutes: Option<u16>,
    #[serde(skip_serializing_if = "is_false")]
    pub auto_execute: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub rename_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox_baseline: Option<InboxBaseline>,
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub isolated_sources: std::collections::BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolation_revision: Option<uuid::Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<FolderLayout>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub append_folder: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub merge_existing_folders: bool,
    pub version: u8,
    pub min_video_bytes: u64,
    pub folder_pipeline: RenamePipeline,
    pub filename_pipeline: RenamePipeline,
    pub folder_fallback_to_directory: bool,
    pub cleanup_mode: CleanupMode,
    #[serde(skip_serializing_if = "is_false")]
    pub preserve_sidecars: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub keep_subtitles: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub follow_nfo: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub follow_images: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub naming_profile: Option<super::NamingProfile>,
    #[serde(skip_serializing_if = "is_false")]
    pub ai_fallback_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_provider_version: Option<uuid::Uuid>,
    #[serde(skip_serializing_if = "is_false")]
    pub ai_allow_external: bool,
}

impl Default for OrganizerRuleConfig {
    fn default() -> Self {
        // Editable example only: none of these patterns have engine semantics.
        let clean = vec![
            replacement("去广告域名", r"(?i)[a-z0-9.-]+\.com@", ""),
            replacement("去方括号标签", r"\[[^\]]*\]", ""),
        ];
        let mut folder_steps = clean.clone();
        folder_steps.push(extraction(
            "提取编号",
            r"(?i)\b([a-z]{2,8}-[0-9]{2,6})\b",
            "${1}",
        ));
        folder_steps.push(RenameStep {
            name: "转大写".into(),
            enabled: true,
            operation: RenameOperation::Uppercase {},
        });
        let mut filename_steps = clean;
        filename_steps.push(RenameStep {
            name: "转大写".into(),
            enabled: true,
            operation: RenameOperation::Uppercase {},
        });
        filename_steps.extend([
            replacement("中文标记", r"\b(?:CH|CHINESE)\b", "C"),
            replacement("合并连续中文标记", r"(?:-C){2,}\b", "-C"),
            replacement(
                "数字分片标记",
                r"-(?:CD|DISC|DISK|PART|PT)[-_ ]?0*([1-9][0-9]?)\b",
                "-CD${1}",
            ),
            replacement("字母 A 分片", r"-A$", "-CD1"),
            replacement("字母 B 分片", r"-B$", "-CD2"),
            replacement("字母 D 分片", r"-D$", "-CD4"),
            replacement(
                "末尾数字分片",
                r"^([A-Z]{2,8}-[0-9]{2,6}.*)-0*([1-9][0-9]?)$",
                "${1}-CD${2}",
            ),
            extraction(
                "保留编号与示例后缀",
                r"\b([A-Z]{2,8}-[0-9]{2,6}(?:-(?:LTX|C|UC|4K|U|CD[1-9][0-9]?))*)\b",
                "${1}",
            ),
        ]);
        Self {
            version: 2,
            min_video_bytes: 100 * 1024 * 1024,
            folder_pipeline: RenamePipeline {
                input: NamingInput::VideoStem,
                steps: folder_steps,
            },
            filename_pipeline: RenamePipeline {
                input: NamingInput::MatchedSource,
                steps: filename_steps,
            },
            layout: None,
            check_minutes: None,
            auto_execute: false,
            rename_only: false,
            inbox_baseline: None,
            isolated_sources: Default::default(),
            isolation_revision: None,
            append_folder: None,
            merge_existing_folders: false,
            folder_fallback_to_directory: true,
            addons: Vec::new(),
            addon_order: Vec::new(),
            cleanup_mode: CleanupMode::Keep,
            preserve_sidecars: false,
            keep_subtitles: false,
            follow_nfo: false,
            follow_images: false,
            naming_profile: None,
            ai_fallback_enabled: false,
            ai_provider_version: None,
            ai_allow_external: false,
        }
    }
}

fn replacement(name: &str, pattern: &str, replacement: &str) -> RenameStep {
    RenameStep {
        name: name.into(),
        enabled: true,
        operation: RenameOperation::Replace {
            pattern: pattern.into(),
            replacement: replacement.into(),
            replace_all: true,
            require_match: false,
        },
    }
}
fn extraction(name: &str, pattern: &str, replacement: &str) -> RenameStep {
    RenameStep {
        name: name.into(),
        enabled: true,
        operation: RenameOperation::Extract {
            pattern: pattern.into(),
            replacement: replacement.into(),
        },
    }
}

pub(super) fn compile(pattern: &str) -> Result<Regex, OrganizerError> {
    if pattern.is_empty() || pattern.len() > 256 || pattern.chars().any(char::is_control) {
        return Err(OrganizerError::InvalidRule(
            "patterns must be 1..256 bytes without control characters",
        ));
    }
    RegexBuilder::new(pattern)
        .size_limit(128 * 1024)
        .dfa_size_limit(128 * 1024)
        .nest_limit(32)
        .build()
        .map_err(|_| OrganizerError::InvalidRule("pattern is invalid or exceeds regex limits"))
}

pub(super) fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value.trim() == value
        && !matches!(value, "." | "..")
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        && !value.ends_with('.')
}

pub(super) fn canonical_id(id: &str) -> bool {
    vane_core::ids::FileId::new(id).is_ok() && (id == "0" || !id.starts_with('0'))
}

pub(crate) fn is_season_dir(name: &str) -> bool {
    name.strip_prefix("Season ")
        .is_some_and(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()))
}

fn is_false(value: &bool) -> bool {
    !*value
}
