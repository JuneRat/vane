//! JSONB column codecs. Every column keeps a `{}`-compatible default so rows
//! written by earlier phases decode without migration.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use vane_core::entity::{BudgetThresholds, DeleteBudget, PathPrefixMapping, RateLimits};

use crate::error::{DbError, Result};

fn default_list_qps() -> f32 {
    RateLimits::DEFAULT_LIST_QPS
}

fn default_downurl_qps() -> f32 {
    RateLimits::DEFAULT_DOWNURL_QPS
}

/// `accounts.quota_config`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct QuotaConfigJson {
    /// Directory listing QPS.
    #[serde(default = "default_list_qps")]
    pub list_qps: f32,
    /// Download-link QPS.
    #[serde(default = "default_downurl_qps")]
    pub downurl_qps: f32,
}

impl QuotaConfigJson {
    /// Encode domain limits.
    #[must_use]
    pub fn from_limits(limits: RateLimits) -> Self {
        Self {
            list_qps: limits.list_qps(),
            downurl_qps: limits.downurl_qps(),
        }
    }

    /// Decode into domain limits (validates bounds).
    pub fn to_limits(self) -> Result<RateLimits> {
        Ok(RateLimits::new(self.list_qps, self.downurl_qps)?)
    }

    /// As a JSONB value.
    #[must_use]
    pub fn to_value(self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Object(Default::default()))
    }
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
    fn empty_objects_decode_to_documented_defaults() {
        let q: QuotaConfigJson = serde_json::from_str("{}").unwrap();
        assert_eq!(q.to_limits().unwrap(), RateLimits::default());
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
    fn roundtrips() {
        let limits = RateLimits::new(0.5, 7.25).unwrap();
        assert_eq!(
            QuotaConfigJson::from_limits(limits).to_limits().unwrap(),
            limits
        );
        assert!(QuotaConfigJson::from_limits(limits).to_value().is_object());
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
    fn invalid_numbers_are_rejected_on_decode() {
        let q: QuotaConfigJson = serde_json::from_str(r#"{"list_qps":0}"#).unwrap();
        assert!(q.to_limits().is_err());
        let b: DeleteBudgetJson =
            serde_json::from_str(r#"{"meta":{"max_count":1,"min_count":5,"percent":1}}"#).unwrap();
        assert!(b.to_budget().is_err());
    }
}
