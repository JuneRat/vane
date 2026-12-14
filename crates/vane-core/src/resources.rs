//! Validated, reloadable limits for the shared cloud and background services.
use crate::entity::InvariantError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResourceParams {
    pub cloud_qps: f64,
    pub playback_reserve: f64,
    pub read_qps: f64,
    pub downurl_qps: f64,
    pub write_qps: f64,
    pub auth_qps: f64,
    pub event_qps: f64,
    pub content_qps: f64,
    pub cloud_background_in_flight: usize,
    pub cloud_playback_in_flight: usize,
    pub sync_running: usize,
    pub organizer_running: usize,
    pub organizer_waiting: usize,
    pub organizer_unfinished: usize,
    pub organizer_wait_secs: u64,
    pub prewarm_running: usize,
    pub refresh_running: usize,
}
impl Default for ResourceParams {
    fn default() -> Self {
        Self {
            cloud_qps: 8.0,
            playback_reserve: 0.35,
            read_qps: 2.0,
            downurl_qps: 4.0,
            write_qps: 1.0,
            auth_qps: 2.0,
            event_qps: 0.2,
            content_qps: 2.0,
            cloud_background_in_flight: 4,
            cloud_playback_in_flight: 2,
            sync_running: 2,
            organizer_running: 1,
            organizer_waiting: 8,
            organizer_unfinished: 32,
            organizer_wait_secs: 10,
            prewarm_running: 2,
            refresh_running: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(try_from = "ResourceParams", into = "ResourceParams")]
pub struct ResourcePolicy(ResourceParams);
// All floats are finite and non-NaN after construction.
impl Eq for ResourcePolicy {}
impl ResourcePolicy {
    pub fn params(self) -> ResourceParams {
        self.0
    }
}
impl From<ResourcePolicy> for ResourceParams {
    fn from(policy: ResourcePolicy) -> Self {
        policy.0
    }
}
impl TryFrom<ResourceParams> for ResourcePolicy {
    type Error = InvariantError;
    fn try_from(p: ResourceParams) -> Result<Self, Self::Error> {
        if [
            p.cloud_qps,
            p.read_qps,
            p.downurl_qps,
            p.write_qps,
            p.auth_qps,
            p.event_qps,
            p.content_qps,
        ]
        .iter()
        .any(|q| !q.is_finite() || !(0.01..=100.0).contains(q))
            || !p.playback_reserve.is_finite()
            || !(0.35..=0.90).contains(&p.playback_reserve)
            || [
                p.cloud_background_in_flight,
                p.cloud_playback_in_flight,
                p.sync_running,
                p.organizer_running,
                p.prewarm_running,
                p.refresh_running,
            ]
            .iter()
            .any(|n| !(1..=16).contains(n))
            || !(1..=1024).contains(&p.organizer_unfinished)
            || p.organizer_waiting > 64
            || !(1..=30).contains(&p.organizer_wait_secs)
        {
            return Err(InvariantError("QPS must be 0.01..100, playback reserve 0.35..0.90, concurrency 1..16, organizer unfinished 1..1024, waiting 0..64 and wait seconds 1..30".into()));
        }
        Ok(Self(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decoding_validates_limits_and_defaults() {
        assert_eq!(
            serde_json::from_str::<ResourcePolicy>("{}").unwrap(),
            ResourcePolicy::default()
        );
        assert!(serde_json::from_str::<ResourcePolicy>(r#"{"unknown":1}"#).is_err());
        assert!(
            ResourcePolicy::try_from(ResourceParams {
                auth_qps: f64::NAN,
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn each_resource_limit_accepts_its_endpoints_and_rejects_outliers() {
        use serde_json::json;
        fn check(field: &str, [below, min, max, above]: [impl Serialize; 4]) {
            for (value, valid) in [(below, false), (min, true), (max, true), (above, false)] {
                let raw = json!({(field): value});
                assert_eq!(
                    serde_json::from_value::<ResourcePolicy>(raw.clone()).is_ok(),
                    valid,
                    "{raw}"
                );
            }
        }
        for field in [
            "cloud_qps",
            "read_qps",
            "downurl_qps",
            "write_qps",
            "auth_qps",
            "event_qps",
            "content_qps",
        ] {
            check(field, [0.009, 0.01, 100.0, 101.0]);
        }
        for field in [
            "cloud_background_in_flight",
            "cloud_playback_in_flight",
            "sync_running",
            "organizer_running",
            "prewarm_running",
            "refresh_running",
        ] {
            check(field, [0, 1, 16, 17]);
        }
        check("playback_reserve", [0.34, 0.35, 0.90, 0.91]);
        check("organizer_unfinished", [0, 1, 1024, 1025]);
        check("organizer_waiting", [-1, 0, 64, 65]);
        check("organizer_wait_secs", [0, 1, 30, 31]);
    }
}
