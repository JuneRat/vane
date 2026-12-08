//! Account quota persistence format; validated through the domain constructor.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::account::{QuotaParams, RateLimits};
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
    pub fn to_limits(self) -> Result<RateLimits, crate::model::AccountInvariantError> {
        self.to_params().validate()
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
