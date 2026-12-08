//! JSONB column codecs. Every column keeps a `{}`-compatible default so rows
//! written by earlier phases decode without migration.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use vane_core::entity::{BudgetThresholds, DeleteBudget, QuotaParams, RateLimits};
use vane_media::PathPrefixMapping;

use crate::error::{DbError, Result};

/// `accounts.quota_config`. Every key defaults, so a Phase 1 row — `{}`, or
/// `{"list_qps": …, "downurl_qps": …}` written before the Phase 2 keys
/// existed — decodes without a rewrite, and a Phase 2 row read by older code
/// simply drops the unknown keys. Validation lives in [`RateLimits::from_params`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuotaConfigJson {
    /// Directory listing QPS.
    pub list_qps: f32,
    /// Download-link QPS.
    pub downurl_qps: f32,
    /// Account-wide download-link requests per minute.
    pub qpm: u32,
    /// Account-wide download-link requests per hour.
    pub qph: u32,
    /// Share of QPM/QPH hard-reserved for the P0 playback channel.
    pub p0_reserve_ratio: f32,
    /// Hourly utilisation above which P2 is starved.
    pub p2_max_hour_utilization: f32,
    /// `SyncBreaker` cooldown (seconds).
    pub sync_cooldown_secs: u64,
    /// `PlaybackBreaker` cooldown (seconds).
    pub playback_cooldown_secs: u64,
}

impl Default for QuotaConfigJson {
    fn default() -> Self {
        Self::from_params(QuotaParams::DEFAULT)
    }
}

impl QuotaConfigJson {
    /// Encode domain limits.
    #[must_use]
    pub fn from_limits(limits: RateLimits) -> Self {
        Self::from_params(limits.params())
    }

    /// Encode raw parameters (the column's exact shape).
    #[must_use]
    pub fn from_params(p: QuotaParams) -> Self {
        Self {
            list_qps: p.list_qps,
            downurl_qps: p.downurl_qps,
            qpm: p.qpm,
            qph: p.qph,
            p0_reserve_ratio: p.p0_reserve_ratio,
            p2_max_hour_utilization: p.p2_max_hour_utilization,
            sync_cooldown_secs: p.sync_cooldown_secs,
            playback_cooldown_secs: p.playback_cooldown_secs,
        }
    }

    /// Decode into the raw parameter set (no validation — for PATCH
    /// merge logic that overrides fields before validating).
    #[must_use]
    pub const fn to_params(self) -> QuotaParams {
        QuotaParams {
            list_qps: self.list_qps,
            downurl_qps: self.downurl_qps,
            qpm: self.qpm,
            qph: self.qph,
            p0_reserve_ratio: self.p0_reserve_ratio,
            p2_max_hour_utilization: self.p2_max_hour_utilization,
            sync_cooldown_secs: self.sync_cooldown_secs,
            playback_cooldown_secs: self.playback_cooldown_secs,
        }
    }

    /// Decode into domain limits (validates every field).
    pub fn to_limits(self) -> Result<RateLimits> {
        Ok(self.to_params().validate()?)
    }

    /// As a JSONB value.
    ///
    /// Goes through the text serializer on purpose: it writes `f32` in its
    /// shortest round-trip form (`0.35`), whereas `serde_json::to_value`
    /// widens `f32 → f64` first and would persist `0.3499999940395355` for
    /// the default `p0_reserve_ratio`. Parsing `0.35` back as `f32` lands on
    /// the same `f32`, so the round trip is exact either way — only the
    /// stored (and admin-visible) JSONB is kept clean.
    #[must_use]
    pub fn to_value(self) -> Value {
        serde_json::to_string(&self)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Object(Default::default()))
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
        // Phase 2 knobs are validated too, not merely defaulted.
        let q: QuotaConfigJson = serde_json::from_str(r#"{"p0_reserve_ratio":0.1}"#).unwrap();
        assert!(q.to_limits().is_err());
        let q: QuotaConfigJson = serde_json::from_str(r#"{"qph":0}"#).unwrap();
        assert!(q.to_limits().is_err());
    }

    #[test]
    fn phase1_quota_jsonb_shapes_decode_to_phase2_defaults() {
        // Exactly what Phase 1 wrote: `{}` (column default) and the two QPS
        // knobs, in either combination. No rewrite, every Phase 2 knob at its
        // documented default.
        for raw in [
            "{}",
            r#"{"list_qps":1.0,"downurl_qps":2.0}"#,
            r#"{"list_qps":0.5}"#,
            r#"{"downurl_qps":7.25}"#,
        ] {
            let q: QuotaConfigJson = serde_json::from_str(raw).unwrap();
            let l = q.to_limits().unwrap();
            let d = RateLimits::default();
            assert_eq!(l.qpm(), d.qpm(), "{raw}");
            assert_eq!(l.qph(), d.qph(), "{raw}");
            assert_eq!(l.p0_reserve_ratio(), d.p0_reserve_ratio(), "{raw}");
            assert_eq!(
                l.p2_max_hour_utilization(),
                d.p2_max_hour_utilization(),
                "{raw}"
            );
            assert_eq!(l.sync_cooldown_secs(), d.sync_cooldown_secs(), "{raw}");
            assert_eq!(
                l.playback_cooldown_secs(),
                d.playback_cooldown_secs(),
                "{raw}"
            );
        }
        let partial: QuotaConfigJson = serde_json::from_str(r#"{"list_qps":0.5}"#).unwrap();
        assert_eq!(partial.to_limits().unwrap().list_qps(), 0.5);
        assert_eq!(partial.to_limits().unwrap().downurl_qps(), 2.0);
        // A partial Phase 2 override keeps the other knobs at their defaults.
        let tuned: QuotaConfigJson =
            serde_json::from_str(r#"{"qpm":30,"p0_reserve_ratio":0.5}"#).unwrap();
        let l = tuned.to_limits().unwrap();
        assert_eq!((l.qpm(), l.qph(), l.p0_reserve_ratio()), (30, 1_200, 0.5));
        // Unknown keys from a newer row are ignored by this decoder.
        let future: QuotaConfigJson =
            serde_json::from_str(r#"{"list_qps":1.0,"some_phase3_knob":true}"#).unwrap();
        assert_eq!(future.to_limits().unwrap().list_qps(), 1.0);
    }

    #[test]
    fn quota_json_roundtrips_every_knob_and_matches_the_domain_defaults() {
        let params = QuotaParams {
            qpm: 30,
            qph: 300,
            p0_reserve_ratio: 0.5,
            p2_max_hour_utilization: 0.8,
            sync_cooldown_secs: 3_600,
            playback_cooldown_secs: 5,
            ..QuotaParams::phase1(0.5, 7.25)
        };
        let limits = RateLimits::from_params(params).unwrap();
        assert_eq!(QuotaConfigJson::from_limits(limits).to_params(), params);
        assert_eq!(
            QuotaConfigJson::from_limits(limits).to_limits().unwrap(),
            limits
        );
        assert_eq!(QuotaConfigJson::default().to_params(), QuotaParams::DEFAULT);
        let v = QuotaConfigJson::from_limits(limits).to_value();
        assert_eq!(v["qpm"], 30);
        assert_eq!(v["playback_cooldown_secs"], 5);
        // Ratios keep their shortest `f32` spelling in JSONB — no `f64`
        // widening tail such as 0.3499999940395355 for the default reserve.
        assert_eq!(v["p0_reserve_ratio"], serde_json::json!(0.5));
        assert_eq!(v["p2_max_hour_utilization"], serde_json::json!(0.8));
        let text = v.to_string();
        assert!(text.contains("\"p2_max_hour_utilization\":0.8"), "{text}");
        assert!(!text.contains("0.8000000119"), "{text}");
        let defaults = QuotaConfigJson::from_limits(RateLimits::default()).to_value();
        assert_eq!(defaults["p0_reserve_ratio"], serde_json::json!(0.35));
        assert_eq!(defaults["p2_max_hour_utilization"], serde_json::json!(0.5));
        let text = defaults.to_string();
        assert!(text.contains("\"p0_reserve_ratio\":0.35"), "{text}");
        assert!(!text.contains("0.34999"), "{text}");
        // …and the defaults still decode to the very same `RateLimits`.
        let back: QuotaConfigJson = serde_json::from_value(defaults).unwrap();
        assert_eq!(back.to_limits().unwrap(), RateLimits::default());
        // The JSONB shape is flat snake_case, exactly the column contract.
        let keys: std::collections::BTreeSet<&str> =
            v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "downurl_qps",
                "list_qps",
                "p0_reserve_ratio",
                "p2_max_hour_utilization",
                "playback_cooldown_secs",
                "qph",
                "qpm",
                "sync_cooldown_secs"
            ]
            .into_iter()
            .collect()
        );
    }
}
