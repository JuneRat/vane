//! Validated, reloadable limits for the shared cloud and background services.
use crate::entity::InvariantError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResourceParams {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(try_from = "serde_json::Value", into = "ResourceParams")]
pub struct ResourcePolicy(ResourceParams);
// Older installations persisted the whole resource group, including the retired
// process-wide rates. Load their concurrency settings without exporting old keys.
impl TryFrom<serde_json::Value> for ResourcePolicy {
    type Error = InvariantError;
    fn try_from(mut value: serde_json::Value) -> Result<Self, Self::Error> {
        if let Some(fields) = value.as_object_mut() {
            for key in [
                "cloud_qps",
                "playback_reserve",
                "read_qps",
                "downurl_qps",
                "write_qps",
                "auth_qps",
                "event_qps",
                "content_qps",
            ] {
                fields.remove(key);
            }
        }
        let params: ResourceParams = serde_json::from_value(value)
            .map_err(|_| InvariantError("invalid resource settings".into()))?;
        Self::try_from(params)
    }
}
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
            return Err(InvariantError("concurrency must be 1..16, organizer unfinished 1..1024, waiting 0..64 and wait seconds 1..30".into()));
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
        let old = serde_json::json!({"cloud_qps":1, "playback_reserve":0.4, "downurl_qps":3, "sync_running":5});
        let loaded: ResourcePolicy = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(loaded.params().sync_running, 5);
        let saved = serde_json::to_value(loaded).unwrap();
        assert!(
            saved
                .as_object()
                .unwrap()
                .keys()
                .all(|key| !key.ends_with("_qps") && key != "playback_reserve")
        );
        assert!(serde_json::from_value::<ResourceParams>(old).is_err());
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
            "cloud_background_in_flight",
            "cloud_playback_in_flight",
            "sync_running",
            "organizer_running",
            "prewarm_running",
            "refresh_running",
        ] {
            check(field, [0, 1, 16, 17]);
        }
        check("organizer_unfinished", [0, 1, 1024, 1025]);
        check("organizer_waiting", [-1, 0, 64, 65]);
        check("organizer_wait_secs", [0, 1, 30, 31]);
    }
}
