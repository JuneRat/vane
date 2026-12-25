//! Explicit bounded repair selections and recovery eligibility.
use crate::{
    entity::MediaFile,
    enums::{FileCategory, FileStatus},
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use uuid::Uuid;

/// The operation is preserved when a run pauses or the process restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RepairAction {
    /// Retry selected files using live remote facts and normal materialisation.
    Retry,
    /// Only recreate missing ACTIVE video STRMs at their registered paths.
    RebuildStrm,
    /// Explicitly retire one managed STRM absent from its recorded parent.
    CleanStrm,
}

/// Snapshot selected by the operator; versions are validated under the task lock.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepairFile {
    pub id: Uuid,
    pub row_version: u64,
}

/// Validated bounded selection; no caller-supplied paths or remote identifiers.
#[derive(Debug, Clone, Serialize)]
pub struct RepairRequest {
    action: RepairAction,
    files: Vec<RepairFile>,
}

impl RepairRequest {
    pub fn new(action: RepairAction, files: Vec<RepairFile>) -> Result<Self, RepairError> {
        let request = Self { action, files };
        request.validate()?;
        Ok(request)
    }

    pub fn files(&self) -> &[RepairFile] {
        &self.files
    }

    pub fn action(&self) -> RepairAction {
        self.action
    }

    pub fn validate(&self) -> Result<(), RepairError> {
        let mut ids = HashSet::new();
        if self.action == RepairAction::CleanStrm && self.files.len() != 1 {
            return Err(RepairError("confirm exactly one STRM".into()));
        }
        if self.files.is_empty()
            || self.files.len() > 100
            || self.files.iter().any(|f| {
                f.id.is_nil()
                    || !ids.insert(f.id)
                    || f.row_version == 0
                    || f.row_version > i64::MAX as u64
            })
        {
            return Err(RepairError(
                "select 1..=100 distinct files with valid versions".into(),
            ));
        }
        Ok(())
    }

    pub fn matches(&self, row: &MediaFile) -> bool {
        self.files
            .iter()
            .any(|f| f.id == row.id().as_uuid() && f.row_version == row.row_version())
            && eligible(row, self.action)
    }
}

fn eligible(row: &MediaFile, action: RepairAction) -> bool {
    match action {
        RepairAction::Retry => {
            !matches!(row.status(), FileStatus::Deleted | FileStatus::DeleteFrozen)
        }
        RepairAction::CleanStrm => {
            row.status() == FileStatus::Active
                && row.category() == FileCategory::Video
                && !row.delete_protected()
                && row.pending_target_path().is_none()
                && row.local_rel_path().is_some()
                && row.play_key().is_some()
        }
        RepairAction::RebuildStrm => {
            row.status() == FileStatus::Active && row.category() == FileCategory::Video
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RepairError(pub String);
impl<'de> Deserialize<'de> for RepairRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            action: RepairAction,
            files: Vec<RepairFile>,
        }
        let raw = Raw::deserialize(deserializer)?;
        Self::new(raw.action, raw.files).map_err(serde::de::Error::custom)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_empty_duplicate_and_invalid_version_selections() {
        let file = RepairFile {
            id: Uuid::now_v7(),
            row_version: 1,
        };
        assert!(
            RepairRequest::new(
                RepairAction::CleanStrm,
                vec![
                    file.clone(),
                    RepairFile {
                        id: Uuid::now_v7(),
                        row_version: 1
                    }
                ]
            )
            .is_err()
        );
        assert!(RepairRequest::new(RepairAction::Retry, vec![]).is_err());
        assert!(RepairRequest::new(RepairAction::Retry, vec![file.clone(), file.clone()]).is_err());
        assert!(
            RepairRequest::new(
                RepairAction::Retry,
                vec![RepairFile {
                    row_version: 0,
                    ..file.clone()
                }]
            )
            .is_err()
        );
        assert!(RepairRequest::new(RepairAction::Retry, vec![file]).is_ok());
    }
}

#[cfg(test)]
mod restore_tests {
    use super::*;
    #[test]
    fn json_restore_cannot_bypass_selection_invariants() {
        for files in [
            serde_json::json!([]),
            serde_json::json!([{"id":Uuid::nil(),"row_version":1}]),
            serde_json::json!([{"id":Uuid::now_v7(),"row_version":0}]),
        ] {
            assert!(
                serde_json::from_value::<RepairRequest>(
                    serde_json::json!({"action":"RETRY","files":files})
                )
                .is_err()
            );
        }
        let valid = RepairRequest::new(
            RepairAction::Retry,
            vec![RepairFile {
                id: Uuid::now_v7(),
                row_version: 4,
            }],
        )
        .unwrap();
        let restored: RepairRequest =
            serde_json::from_value(serde_json::to_value(&valid).unwrap()).unwrap();
        assert_eq!(restored.files()[0].id, valid.files()[0].id);
        assert_eq!(restored.files()[0].row_version, 4);
    }
}
