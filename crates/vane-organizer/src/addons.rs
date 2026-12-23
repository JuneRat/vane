//! Decorations apply only to accepted names, before subtitle binding and conflict checks.
use crate::{OrganizerError, OrganizerRuleConfig, config::valid_name};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AddonPosition {
    Prefix,
    Suffix,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamingAddon {
    pub name: String,
    pub position: AddonPosition,
    pub text: String,
    pub separator: String,
    pub file: bool,
    pub folder: bool,
}

fn fold(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}

impl OrganizerRuleConfig {
    pub(super) fn validate_addons(&self) -> Result<(), OrganizerError> {
        let mut names = HashSet::new();
        if self.addons.len() > 16
            || self.addons.iter().any(|a| {
                !valid_name(&a.name)
                    || a.name.len() > 64
                    || !names.insert(fold(&a.name))
                    || !valid_name(&a.text)
                    || a.text.len() > 64
                    || (!a.file && !a.folder)
                    || a.separator.len() > 16
                    || !valid_name(&format!("a{}b", a.separator))
            })
        {
            return Err(OrganizerError::InvalidRule(
                "最多 16 个附加策略，名称不可重复，请检查标记、分隔符和作用范围",
            ));
        }
        let mut selected = HashSet::new();
        if self.addon_order.len() > self.addons.len()
            || self
                .addon_order
                .iter()
                .any(|name| !selected.insert(name) || !self.addons.iter().any(|a| a.name == *name))
        {
            return Err(OrganizerError::InvalidRule(
                "附加策略不存在或重复，请重新选择",
            ));
        }
        Ok(())
    }

    pub(super) fn decorate(&self, base: &str, folder: bool) -> String {
        if self.addon_order.is_empty() {
            return base.to_owned();
        }
        let mut prefix = String::new();
        let mut suffix = String::new();
        let original = fold(base);
        let mut used = HashSet::new();
        let selected: Vec<_> = self
            .addon_order
            .iter()
            .filter_map(|name| self.addons.iter().find(|a| a.name == *name))
            .filter(|a| if folder { a.folder } else { a.file })
            .collect();
        // Peel known edges only for detection. This also handles adjacent tags
        // without separators, while preserving the original spelling.
        let mut remainder = original.as_str();
        for addon in selected
            .iter()
            .filter(|a| a.position == AddonPosition::Prefix)
            .chain(
                selected
                    .iter()
                    .rev()
                    .filter(|a| a.position == AddonPosition::Suffix),
            )
        {
            let tag = fold(&addon.text);
            let separator = fold(&addon.separator);
            let stripped = match addon.position {
                AddonPosition::Prefix => remainder.strip_prefix(&format!("{tag}{separator}")),
                AddonPosition::Suffix => remainder.strip_suffix(&format!("{separator}{tag}")),
            };
            if let Some(rest) = stripped {
                used.insert(tag);
                remainder = rest;
            }
        }
        let separators: Vec<_> = selected
            .iter()
            .filter(|a| !a.separator.is_empty())
            .map(|a| fold(&a.separator))
            .collect();
        for a in selected {
            let tag = fold(&a.text);
            // A substring in a title is not a tag. Empty separators match only at the relevant edge.
            let present = original.match_indices(&tag).any(|(i, _)| {
                let before = &original[..i];
                let after = &original[i + tag.len()..];
                if a.separator.is_empty() {
                    return match a.position {
                        AddonPosition::Prefix => before.is_empty(),
                        AddonPosition::Suffix => after.is_empty(),
                    };
                }
                let left = before.ends_with(['-', '_', '.', ' '])
                    || separators.iter().any(|s| before.ends_with(s));
                let right = after.starts_with(['-', '_', '.', ' '])
                    || separators.iter().any(|s| after.starts_with(s));
                original == tag
                    || match a.position {
                        AddonPosition::Suffix => left && (after.is_empty() || right),
                        AddonPosition::Prefix => right && (before.is_empty() || left),
                    }
            });
            if !used.insert(tag) || present {
                continue;
            }
            match a.position {
                AddonPosition::Prefix => {
                    prefix.push_str(&a.text);
                    prefix.push_str(&a.separator);
                }
                AddonPosition::Suffix => {
                    suffix.push_str(&a.separator);
                    suffix.push_str(&a.text);
                }
            }
        }
        format!("{prefix}{base}{suffix}")
    }
}
