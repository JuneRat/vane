//! Frozen naming decisions and the narrow external naming port.
use super::{InputEntry, ItemStatus, OrganizerError, OrganizerPlan, config::valid_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamingProfile {
    pub name: String,
    pub instructions: String,
    pub fields: Vec<String>,
    #[serde(default)]
    pub required_fields: Vec<String>,
    pub folder_template: String,
    pub filename_template: String,
    pub folder_pattern: Option<String>,
    pub filename_pattern: Option<String>,
}
impl NamingProfile {
    pub(crate) fn validate(&self) -> Result<(), OrganizerError> {
        if self.name.is_empty()
            || self.name.len() > 128
            || self.instructions.len() > 4096
            || self.fields.is_empty()
            || self.fields.len() > 8
            || self.fields.iter().any(|f| {
                f.is_empty()
                    || f.len() > 32
                    || !f.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            })
            || self.fields.iter().collect::<BTreeSet<_>>().len() != self.fields.len()
        {
            return Err(OrganizerError::InvalidRule("invalid naming profile"));
        }
        if self
            .required_fields
            .iter()
            .any(|f| !self.fields.contains(f))
            || self.required_fields.iter().collect::<BTreeSet<_>>().len()
                != self.required_fields.len()
        {
            return Err(OrganizerError::InvalidRule(
                "invalid required naming fields",
            ));
        }
        for template in [&self.folder_template, &self.filename_template] {
            if template.len() > 1024 || template.chars().any(char::is_control) {
                return Err(OrganizerError::InvalidRule("invalid naming template"));
            }
            render(
                template,
                &self
                    .fields
                    .iter()
                    .map(|f| (f.clone(), String::new()))
                    .collect(),
            )?;
        }
        for pattern in [&self.folder_pattern, &self.filename_pattern]
            .into_iter()
            .flatten()
        {
            if pattern.is_empty() || pattern.len() > 256 {
                return Err(OrganizerError::InvalidRule(
                    "invalid naming validation pattern",
                ));
            }
            regex::RegexBuilder::new(pattern)
                .size_limit(128 * 1024)
                .dfa_size_limit(128 * 1024)
                .build()
                .map_err(|_| OrganizerError::InvalidRule("invalid naming validation pattern"))?;
        }
        Ok(())
    }
    pub(crate) fn accepts(&self, folder: &str, filename: &str) -> bool {
        [&self.folder_pattern, &self.filename_pattern]
            .into_iter()
            .zip([folder, filename])
            .all(|(pattern, value)| {
                pattern
                    .as_ref()
                    .is_none_or(|p| regex::Regex::new(p).is_ok_and(|r| r.is_match(value)))
            })
    }
    pub fn render(
        &self,
        fields: &BTreeMap<String, String>,
    ) -> Result<(String, String), OrganizerError> {
        if fields.keys().any(|k| !self.fields.contains(k))
            || self.fields.iter().any(|k| !fields.contains_key(k))
        {
            return Err(OrganizerError::InvalidSnapshot(
                "naming fields do not match profile",
            ));
        }
        if self
            .required_fields
            .iter()
            .any(|key| fields.get(key).is_none_or(|v| v.is_empty()))
        {
            return Err(OrganizerError::InvalidSnapshot(
                "required naming field is empty",
            ));
        }
        Ok((
            render(&self.folder_template, fields)?,
            render(&self.filename_template, fields)?,
        ))
    }
}
fn render(template: &str, fields: &BTreeMap<String, String>) -> Result<String, OrganizerError> {
    let mut out = String::new();
    let mut rest = template;
    while let Some((prefix, tail)) = rest.split_once('{') {
        if prefix.contains('}') {
            return Err(OrganizerError::InvalidRule("invalid naming template"));
        }
        out.push_str(prefix);
        let (key, tail) = tail
            .split_once('}')
            .ok_or(OrganizerError::InvalidRule("invalid naming template"))?;
        out.push_str(
            fields
                .get(key)
                .ok_or(OrganizerError::InvalidRule("unknown naming field"))?,
        );
        rest = tail;
    }
    if rest.contains('}') {
        return Err(OrganizerError::InvalidRule("invalid naming template"));
    }
    out.push_str(rest);
    if out.len() > 1024 {
        return Err(OrganizerError::WorkLimit);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamingOrigin {
    Ai,
    Manual,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamingEvidence {
    pub source_id: String,
    pub quote: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamingField {
    pub value: String,
    pub evidence: Option<NamingEvidence>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamingCandidate {
    pub file_id: String,
    pub folder_name: String,
    pub file_stem: String,
    pub origin: NamingOrigin,
    pub fields: BTreeMap<String, NamingField>,
    pub model: Option<String>,
    pub prompt_hash: Option<String>,
}
impl NamingCandidate {
    pub(crate) fn validate(
        &self,
        entries: &[InputEntry],
        profile: Option<&NamingProfile>,
    ) -> Result<(), OrganizerError> {
        if !entries
            .iter()
            .any(|e| e.file_id == self.file_id && !e.is_dir)
            || !valid_name(&self.folder_name)
            || !valid_name(&self.file_stem)
        {
            return Err(OrganizerError::InvalidSnapshot(
                "invalid frozen naming candidate",
            ));
        }
        if self.origin == NamingOrigin::Manual {
            if !self.fields.is_empty() || self.model.is_some() || self.prompt_hash.is_some() {
                return Err(OrganizerError::InvalidSnapshot(
                    "invalid manual naming provenance",
                ));
            }
        } else {
            let profile = profile.ok_or(OrganizerError::InvalidSnapshot(
                "AI naming requires a profile",
            ))?;
            if self
                .model
                .as_ref()
                .is_none_or(|m| m.is_empty() || m.len() > 128 || m.chars().any(char::is_control))
                || self
                    .prompt_hash
                    .as_ref()
                    .is_none_or(|h| h.len() != 64 || !h.bytes().all(|c| c.is_ascii_hexdigit()))
            {
                return Err(OrganizerError::InvalidSnapshot(
                    "invalid AI naming provenance",
                ));
            }
            for field in self.fields.values() {
                if field.value.len() > 255 || field.value.chars().any(char::is_control) {
                    return Err(OrganizerError::InvalidSnapshot("invalid AI field"));
                }
                if field.value.is_empty() {
                    if field.evidence.is_some() {
                        return Err(OrganizerError::InvalidSnapshot(
                            "empty AI field has evidence",
                        ));
                    }
                    continue;
                }
                let evidence = field
                    .evidence
                    .as_ref()
                    .ok_or(OrganizerError::InvalidSnapshot("AI field lacks evidence"))?;
                let entry = entries
                    .iter()
                    .find(|e| e.file_id == evidence.source_id)
                    .ok_or(OrganizerError::InvalidSnapshot(
                        "AI evidence source is unknown",
                    ))?;
                if evidence.quote.is_empty()
                    || !entry.name.contains(&evidence.quote)
                    || normalized(&field.value) != normalized(&evidence.quote)
                {
                    return Err(OrganizerError::InvalidSnapshot(
                        "AI field is not supported by input",
                    ));
                }
            }
            if !profile.accepts(&self.folder_name, &self.file_stem) {
                return Err(OrganizerError::InvalidSnapshot(
                    "AI naming fails profile validation",
                ));
            }
            let values = self
                .fields
                .iter()
                .map(|(k, v)| (k.clone(), v.value.clone()))
                .collect();
            if profile.render(&values)? != (self.folder_name.clone(), self.file_stem.clone()) {
                return Err(OrganizerError::InvalidSnapshot(
                    "AI naming differs from template",
                ));
            }
        }
        Ok(())
    }
}
fn normalized(value: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    value
        .nfc()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}
#[derive(Debug, Clone, Serialize)]
pub struct NamingGroup {
    pub source_id: String,
    pub source_name: String,
    pub status: ItemStatus,
    pub videos: Vec<InputEntry>,
}
impl OrganizerPlan {
    pub fn ai_naming_groups(&self) -> Vec<NamingGroup> {
        self.naming_groups()
            .into_iter()
            .filter(|g| {
                !g.videos.is_empty()
                    && matches!(
                        g.status,
                        ItemStatus::SkipUnmatched
                            | ItemStatus::SkipNamingRequired
                            | ItemStatus::SkipAmbiguousFolder
                            | ItemStatus::SkipInvalidName
                    )
                    && g.videos.iter().any(|v| {
                        !self
                            .snapshot
                            .naming_candidates
                            .iter()
                            .any(|c| c.file_id == v.file_id)
                    })
            })
            .collect()
    }
    pub fn naming_groups(&self) -> Vec<NamingGroup> {
        self.items
            .iter()
            .filter(|item| {
                item.status() != ItemStatus::SkipIsolated
                    && self.snapshot.config.layout != Some(super::FolderLayout::Preserve)
            })
            .map(|item| {
                let root = self
                    .snapshot
                    .entries
                    .iter()
                    .find(|e| e.file_id == item.source.source_id);
                let videos = self
                    .snapshot
                    .entries
                    .iter()
                    .filter(|e| {
                        !e.is_dir
                            && self.snapshot.video_extensions.iter().any(|ext| {
                                super::engine::extension(&e.name).eq_ignore_ascii_case(ext)
                            })
                            && e.size_bytes
                                .parse::<u64>()
                                .is_ok_and(|n| n >= self.snapshot.config.min_video_bytes)
                            && root.is_some_and(|root| {
                                if root.is_dir {
                                    e.relative_path
                                        .starts_with(&format!("{}/", root.relative_path))
                                } else {
                                    e.file_id == root.file_id
                                }
                            })
                    })
                    .cloned()
                    .collect();
                NamingGroup {
                    source_id: item.source.source_id.clone(),
                    source_name: item.source.source_name.clone(),
                    status: item.status,
                    videos,
                }
            })
            .collect()
    }
    pub fn with_naming_candidates(
        &self,
        mut replacements: Vec<NamingCandidate>,
    ) -> Result<Self, OrganizerError> {
        let mut snapshot = self.snapshot.clone();
        let ids = replacements
            .iter()
            .map(|c| c.file_id.clone())
            .collect::<BTreeSet<_>>();
        if ids.len() != replacements.len() {
            return Err(OrganizerError::InvalidSnapshot(
                "duplicate naming candidate",
            ));
        }
        let groups = self.naming_groups();
        for candidate in &replacements {
            let group = groups
                .iter()
                .find(|g| g.videos.iter().any(|v| v.file_id == candidate.file_id))
                .ok_or(OrganizerError::InvalidSnapshot(
                    "candidate is not a main video",
                ))?;
            let allowed: Vec<_> = snapshot
                .entries
                .iter()
                .filter(|e| {
                    e.file_id == group.source_id
                        || group.videos.iter().any(|v| v.file_id == e.file_id)
                })
                .cloned()
                .collect();
            candidate.validate(&allowed, snapshot.config.naming_profile.as_ref())?;
        }
        snapshot
            .naming_candidates
            .retain(|c| !ids.contains(&c.file_id));
        snapshot.naming_candidates.append(&mut replacements);
        let engine = super::OrganizerEngine::with_video_extensions(
            snapshot.config.clone(),
            &snapshot.video_extensions,
        )?;
        let mut plan = engine.plan_with_candidates(
            snapshot.entries,
            snapshot.existing_target_names,
            snapshot.binding,
            snapshot.naming_candidates,
            snapshot.naming_issues,
        )?;
        let ready: BTreeSet<_> = plan
            .naming_groups()
            .into_iter()
            .filter(|g| g.status == ItemStatus::Ready)
            .map(|g| g.source_id)
            .collect();
        if plan
            .snapshot
            .naming_issues
            .keys()
            .any(|id| ready.contains(id))
        {
            let mut snapshot = plan.snapshot.clone();
            snapshot.naming_issues.retain(|id, _| !ready.contains(id));
            plan = engine.plan_with_candidates(
                snapshot.entries,
                snapshot.existing_target_names,
                snapshot.binding,
                snapshot.naming_candidates,
                snapshot.naming_issues,
            )?;
        }
        Ok(plan)
    }
}

/// Safe provider diagnostics frozen with a preview, without upstream text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamingIssue {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

impl From<&str> for NamingIssue {
    fn from(code: &str) -> Self {
        Self {
            code: code.to_owned(),
            http_status: None,
        }
    }
}

impl NamingIssue {
    pub fn with_http_status(mut self, status: u16) -> Self {
        self.http_status = Some(status);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamingBatchResult {
    pub candidates: Vec<NamingCandidate>,
    pub issues: BTreeMap<String, NamingIssue>,
}
#[async_trait::async_trait]
pub trait NamingProvider: Send + Sync {
    async fn suggest(
        &self,
        profile: &NamingProfile,
        groups: &[NamingGroup],
        locked: &[NamingCandidate],
    ) -> NamingBatchResult;
}
