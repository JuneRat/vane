//! Current JSONB configuration codecs and their documented defaults.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use vane_cloud::account::QuotaParams;
use vane_library::entity::{BudgetThresholds, DeleteBudget};
use vane_media::PathPrefixMapping;

use crate::error::{DbError, Result};

/// JSONB must be an object. Serde also accepts positional arrays for structs.
pub(crate) fn quota_params(value: &Value) -> Result<QuotaParams> {
    if !value.is_object() {
        return Err(DbError::invariant(
            "accounts.quota_config must be an object",
        ));
    }
    QuotaParams::deserialize(value).map_err(|_| DbError::invariant("invalid accounts.quota_config"))
}

fn video_thresholds() -> ThresholdsJson {
    ThresholdsJson::from(BudgetThresholds::VIDEO_DEFAULT)
}

fn meta_thresholds() -> ThresholdsJson {
    ThresholdsJson::from(BudgetThresholds::META_DEFAULT)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct ThresholdsJson {
    max_count: u32,
    min_count: u32,
    percent: u32,
}

impl Default for ThresholdsJson {
    fn default() -> Self {
        video_thresholds()
    }
}

impl From<BudgetThresholds> for ThresholdsJson {
    fn from(t: BudgetThresholds) -> Self {
        Self {
            max_count: t.max_count(),
            min_count: t.min_count(),
            percent: t.percent(),
        }
    }
}

/// `sync_tasks.delete_budget_config` — `{}` decodes to the documented defaults.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DeleteBudgetJson {
    video: ThresholdsJson,
    #[serde(default = "meta_thresholds")]
    meta: ThresholdsJson,
}

impl DeleteBudgetJson {
    /// Encode a domain budget.
    #[must_use]
    pub fn from_budget(b: DeleteBudget) -> Self {
        Self {
            video: b.video.into(),
            meta: b.meta.into(),
        }
    }

    /// Decode into a domain budget (validates thresholds).
    pub fn to_budget(self) -> Result<DeleteBudget> {
        let conv = |t: ThresholdsJson| {
            Ok::<_, DbError>(BudgetThresholds::new(t.max_count, t.min_count, t.percent)?)
        };
        Ok(DeleteBudget {
            video: conv(self.video)?,
            meta: conv(self.meta)?,
        })
    }

    /// As a JSONB value.
    #[must_use]
    pub fn to_value(self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Object(Default::default()))
    }
}

/// `media_servers.path_prefix_map` entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathPrefixJson {
    /// Path as seen inside the media-server container.
    pub container: String,
    /// Path as seen on the Vane host.
    pub host: String,
}

/// Encode the mapping list as a JSONB array.
#[must_use]
pub fn path_prefix_map_to_value(map: &[PathPrefixMapping]) -> Value {
    let items: Vec<PathPrefixJson> = map
        .iter()
        .map(|m| PathPrefixJson {
            container: m.container().to_owned(),
            host: m.host().to_owned(),
        })
        .collect();
    serde_json::to_value(items).unwrap_or(Value::Array(Vec::new()))
}

/// Decode a JSONB array into domain mappings (validates both sides are absolute).
pub fn path_prefix_map_from_value(v: &Value) -> Result<Vec<PathPrefixMapping>> {
    let items: Vec<PathPrefixJson> = if v.is_null() {
        Vec::new()
    } else {
        serde_json::from_value(v.clone())?
    };
    items
        .iter()
        .map(|m| PathPrefixMapping::new(&m.container, &m.host).map_err(Into::into))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_budget_defaults_and_partial_overrides() {
        let b: DeleteBudgetJson = serde_json::from_str("{}").unwrap();
        assert_eq!(b.to_budget().unwrap(), DeleteBudget::DEFAULT);
        // partial override keeps the other default
        let b: DeleteBudgetJson =
            serde_json::from_str(r#"{"video":{"max_count":5,"min_count":1,"percent":50}}"#)
                .unwrap();
        let d = b.to_budget().unwrap();
        assert_eq!(d.video.max_count(), 5);
        assert_eq!(d.meta, BudgetThresholds::META_DEFAULT);
    }

    #[test]
    fn path_prefix_mapping_roundtrips() {
        let map = vec![PathPrefixMapping::new("/media", "/volume1/media").unwrap()];
        let v = path_prefix_map_to_value(&map);
        assert_eq!(path_prefix_map_from_value(&v).unwrap(), map);
        assert_eq!(
            path_prefix_map_from_value(&Value::Array(vec![])).unwrap(),
            Vec::<PathPrefixMapping>::new()
        );
        assert!(
            path_prefix_map_from_value(&serde_json::json!([{"container":"rel","host":"/x"}]))
                .is_err()
        );
    }

    #[test]
    fn invalid_budget_is_rejected_on_decode() {
        let b: DeleteBudgetJson =
            serde_json::from_str(r#"{"meta":{"max_count":1,"min_count":5,"percent":1}}"#).unwrap();
        assert!(b.to_budget().is_err());
    }

    #[test]
    fn account_quota_requires_a_known_object_shape() {
        use serde_json::json;
        for invalid in [
            Value::Null,
            json!([]),
            json!({"qpm":"30"}),
            json!({"qmp":30}),
        ] {
            assert!(quota_params(&invalid).is_err());
        }
        let params = quota_params(&json!({"qpm": 30, "list_qps": 0.5})).unwrap();
        assert_eq!(
            params,
            QuotaParams {
                qpm: 30,
                list_qps: 0.5,
                ..QuotaParams::DEFAULT
            }
        );
    }
}
