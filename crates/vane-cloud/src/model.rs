//! Account entities and quota invariants owned by the shared cloud capability.
use crate::enums::{AccountStatus, IpScope};
use crate::{credentials::Credentials, quota::PolicyRevision};
use vane_core::{enums::DriverKind, ids::AccountId};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AccountInvariantError(pub String);

fn fail(msg: impl Into<String>) -> AccountInvariantError {
    AccountInvariantError(msg.into())
}
fn check_name(field: &str, name: &str, max: usize) -> Result<(), AccountInvariantError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max {
        return Err(fail(format!(
            "{field} must be 1..={max} characters, got {name:?}"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(fail(format!("{field} must not contain control characters")));
    }
    Ok(())
}

// ---------------------------------------------------------------- Account

/// Only checked parameters can be installed in the account governor.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RateLimits(QuotaParams);

/// Raw account limits shared by storage and administration. Validate after merging edits.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuotaParams {
    /// Directory-listing QPS (`Channel::List` GCRA bucket).
    pub list_qps: f32,
    /// Download-link QPS (`Channel::Downurl` GCRA bucket).
    pub downurl_qps: f32,
    /// Account-wide download-link requests per minute (ring window shared by
    /// the P0 / P1 / P2 channels).
    pub qpm: u32,
    /// Account-wide download-link requests per hour (ring window).
    pub qph: u32,
    /// Share of QPM/QPH hard-reserved for the P0 playback channel (`>= 0.35`).
    pub p0_reserve_ratio: f32,
    /// P2 (full scans, background probes) is only granted below this share of
    /// the hourly window and only while P0 is idle.
    pub p2_max_hour_utilization: f32,
    /// `SyncBreaker` cooldown after a sync-channel `429`.
    pub sync_cooldown_secs: u64,
    /// `PlaybackBreaker` cooldown after a playback-channel `429` — physically
    /// isolated from the sync cooldown (§5.3 双域熔断).
    pub playback_cooldown_secs: u64,
}

impl Default for QuotaParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl QuotaParams {
    /// Defaults for a new account and absent fields in a stored object.
    pub const DEFAULT: Self = Self {
        list_qps: RateLimits::DEFAULT_LIST_QPS,
        downurl_qps: RateLimits::DEFAULT_DOWNURL_QPS,
        qpm: 120,
        qph: 1_200,
        p0_reserve_ratio: RateLimits::MIN_P0_RESERVE_RATIO,
        p2_max_hour_utilization: 0.50,
        sync_cooldown_secs: 30 * 60,
        playback_cooldown_secs: 60,
    };

    fn validate(self) -> Result<RateLimits, AccountInvariantError> {
        for (which, v) in [
            ("list_qps", self.list_qps),
            ("downurl_qps", self.downurl_qps),
        ] {
            if !v.is_finite() || v <= 0.0 || v > RateLimits::MAX_QPS {
                return Err(fail(format!(
                    "{which} must be finite and within (0, {}], got {v}",
                    RateLimits::MAX_QPS
                )));
            }
        }
        for (which, v) in [("qpm", self.qpm), ("qph", self.qph)] {
            if v == 0 {
                return Err(fail(format!("{which} must be >= 1")));
            }
        }
        let r = self.p0_reserve_ratio;
        if !r.is_finite()
            || r < RateLimits::MIN_P0_RESERVE_RATIO
            || r > RateLimits::MAX_P0_RESERVE_RATIO
        {
            return Err(fail(format!(
                "p0_reserve_ratio must be within [{}, {}] (P0 keeps a hard reserve, P1 keeps a pool), got {r}",
                RateLimits::MIN_P0_RESERVE_RATIO,
                RateLimits::MAX_P0_RESERVE_RATIO
            )));
        }
        let u = self.p2_max_hour_utilization;
        if !u.is_finite() || u <= 0.0 || u > 1.0 {
            return Err(fail(format!(
                "p2_max_hour_utilization must be within (0, 1], got {u}"
            )));
        }
        for (which, v) in [
            ("sync_cooldown_secs", self.sync_cooldown_secs),
            ("playback_cooldown_secs", self.playback_cooldown_secs),
        ] {
            if v == 0 || v > RateLimits::MAX_COOLDOWN_SECS {
                return Err(fail(format!(
                    "{which} must be within 1..={}, got {v}",
                    RateLimits::MAX_COOLDOWN_SECS
                )));
            }
        }
        Ok(RateLimits(self))
    }
}

impl RateLimits {
    /// Default directory listing rate.
    pub const DEFAULT_LIST_QPS: f32 = 1.0;
    /// Default download-link request rate.
    pub const DEFAULT_DOWNURL_QPS: f32 = 2.0;
    /// Upper bound that still counts as a defensive configuration.
    pub const MAX_QPS: f32 = 100.0;
    /// Hard floor of the P0 reserve (architecture.md §5.3: `>= 35%`).
    pub const MIN_P0_RESERVE_RATIO: f32 = 0.35;
    /// P0 may never take the whole window: P1 keeps at least 10 %.
    pub const MAX_P0_RESERVE_RATIO: f32 = 0.90;
    /// Longest breaker cooldown accepted (one day).
    pub const MAX_COOLDOWN_SECS: u64 = 24 * 60 * 60;

    /// Override only the per-second rates.
    pub fn new(list_qps: f32, downurl_qps: f32) -> Result<Self, AccountInvariantError> {
        Self::from_params(QuotaParams {
            list_qps,
            downurl_qps,
            ..QuotaParams::DEFAULT
        })
    }

    /// Build from the full parameter set (validates every field).
    pub fn from_params(p: QuotaParams) -> Result<Self, AccountInvariantError> {
        p.validate()
    }

    /// The raw parameter set (what the JSONB column stores).
    #[must_use]
    pub const fn params(&self) -> QuotaParams {
        self.0
    }

    /// Keep the shortest f32 spelling in JSONB, snapshots and recovery hashes.
    /// Direct conversion to Value widens 0.35 to 0.3499999940395355.
    pub fn to_json(self) -> serde_json::Result<serde_json::Value> {
        serde_json::from_slice(&serde_json::to_vec(&self.0)?)
    }

    /// Directory-listing requests per second.
    #[must_use]
    pub const fn list_qps(&self) -> f32 {
        self.0.list_qps
    }

    /// Download-link requests per second.
    #[must_use]
    pub const fn downurl_qps(&self) -> f32 {
        self.0.downurl_qps
    }

    /// Account-wide download-link requests per minute.
    #[must_use]
    pub const fn qpm(&self) -> u32 {
        self.0.qpm
    }

    /// Account-wide download-link requests per hour.
    #[must_use]
    pub const fn qph(&self) -> u32 {
        self.0.qph
    }

    /// Share of the minute / hour windows reserved for P0 playback.
    #[must_use]
    pub const fn p0_reserve_ratio(&self) -> f32 {
        self.0.p0_reserve_ratio
    }

    /// Hourly utilisation above which P2 is starved.
    #[must_use]
    pub const fn p2_max_hour_utilization(&self) -> f32 {
        self.0.p2_max_hour_utilization
    }

    /// `SyncBreaker` cooldown in seconds.
    #[must_use]
    pub const fn sync_cooldown_secs(&self) -> u64 {
        self.0.sync_cooldown_secs
    }

    /// `PlaybackBreaker` cooldown in seconds.
    #[must_use]
    pub const fn playback_cooldown_secs(&self) -> u64 {
        self.0.playback_cooldown_secs
    }
}

/// A netdisk account (`accounts`).
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    id: AccountId,
    name: String,
    driver_kind: DriverKind,
    status: AccountStatus,
    ip_scope: IpScope,
    limits: RateLimits,
    quota_revision: PolicyRevision,
    credentials: Credentials,
}

/// Everything needed to rebuild an [`Account`] from a database row.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountParams {
    /// Primary key.
    pub id: AccountId,
    /// Human-readable name.
    pub name: String,
    /// Driver family.
    pub driver_kind: DriverKind,
    /// Account status.
    pub status: AccountStatus,
    /// CDN link cache isolation scope.
    pub ip_scope: IpScope,
    /// Rate limits.
    pub limits: RateLimits,
    /// Database-ordered quota policy identity.
    pub quota_revision: PolicyRevision,
    /// Decrypted token pair.
    pub credentials: Credentials,
}

impl Account {
    /// Register a fresh account: `ACTIVE`, global IP scope, default limits.
    pub fn register(
        name: &str,
        driver_kind: DriverKind,
        credentials: Credentials,
    ) -> Result<Self, AccountInvariantError> {
        check_name("account name", name, 128)?;
        Ok(Self {
            id: AccountId::generate(),
            name: name.trim().to_owned(),
            driver_kind,
            status: AccountStatus::Active,
            ip_scope: IpScope::Global,
            limits: RateLimits::default(),
            quota_revision: PolicyRevision::INITIAL,
            credentials,
        })
    }

    /// Rebuild from stored values, enforcing every invariant.
    pub fn rehydrate(p: AccountParams) -> Result<Self, AccountInvariantError> {
        check_name("account name", &p.name, 128)?;
        Ok(Self {
            id: p.id,
            name: p.name.trim().to_owned(),
            driver_kind: p.driver_kind,
            status: p.status,
            ip_scope: p.ip_scope,
            limits: p.limits,
            quota_revision: p.quota_revision,
            credentials: p.credentials,
        })
    }

    /// Primary key.
    #[must_use]
    pub fn id(&self) -> AccountId {
        self.id
    }
    /// Human-readable name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Driver family.
    #[must_use]
    pub fn driver_kind(&self) -> DriverKind {
        self.driver_kind
    }
    /// Account status.
    #[must_use]
    pub fn status(&self) -> AccountStatus {
        self.status
    }
    /// CDN cache isolation scope.
    #[must_use]
    pub fn ip_scope(&self) -> IpScope {
        self.ip_scope
    }
    /// Rate limits.
    #[must_use]
    pub fn limits(&self) -> RateLimits {
        self.limits
    }
    /// Persisted quota policy identity, independent of credential rotation.
    pub fn quota_revision(&self) -> PolicyRevision {
        self.quota_revision
    }
    /// Token pair.
    #[must_use]
    pub fn credentials(&self) -> &Credentials {
        &self.credentials
    }
    /// Replace tokens after a successful refresh (the orchestration layer's job).
    pub fn set_credentials(&mut self, credentials: Credentials) {
        self.credentials = credentials;
    }
    /// Transition the status (state machine enforced by callers/tests).
    pub fn set_status(&mut self, status: AccountStatus) {
        self.status = status;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use time::{Duration, OffsetDateTime};
    use vane_core::secret::SecretString;
    fn creds() -> Credentials {
        let now = OffsetDateTime::UNIX_EPOCH + Duration::days(20_000);
        Credentials::new(
            SecretString::new("ACCESS-TOKEN-XYZ"),
            SecretString::new("REFRESH-TOKEN-XYZ"),
            now,
            now + Duration::days(365),
        )
        .unwrap()
    }

    #[test]
    fn account_register_and_rehydrate() {
        let a = Account::register("  main ", DriverKind::Open115, creds()).unwrap();
        assert_eq!(a.name(), "main");
        assert_eq!(a.status(), AccountStatus::Active);
        assert_eq!(a.limits(), RateLimits::default());
        let dbg = format!("{a:?}");
        assert!(
            dbg.contains("[REDACTED]") && !dbg.contains("TOKEN-XYZ"),
            "Debug must redact credentials: {dbg}"
        );
        let p = AccountParams {
            id: a.id(),
            name: "main".into(),
            driver_kind: DriverKind::Open115,
            status: AccountStatus::ReauthRequired,
            ip_scope: IpScope::ClientIp,
            limits: RateLimits::new(0.5, 1.0).unwrap(),
            quota_revision: PolicyRevision::new(7).unwrap(),
            credentials: creds(),
        };
        let b = Account::rehydrate(p).unwrap();
        assert_eq!(b.status(), AccountStatus::ReauthRequired);
        assert_eq!(b.ip_scope(), IpScope::ClientIp);
        assert_eq!(b.quota_revision().get(), 7);
        for bad in ["", "   ", &"x".repeat(129), "bad\u{7}name"] {
            assert!(
                Account::register(bad, DriverKind::Open115, creds()).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rate_limit_bounds() {
        assert_eq!(RateLimits::default().list_qps(), 1.0);
        assert_eq!(RateLimits::default().downurl_qps(), 2.0);
        assert!(RateLimits::new(0.0, 1.0).is_err());
        assert!(RateLimits::new(f32::NAN, 1.0).is_err());
        assert!(RateLimits::new(1.0, 100.1).is_err());
        assert!(RateLimits::new(100.0, 100.0).is_ok());
    }

    #[test]
    fn quota_defaults_and_json_keep_the_stored_shape() {
        let defaults = RateLimits::default();
        let empty: QuotaParams = serde_json::from_str("{}").unwrap();
        assert_eq!(RateLimits::from_params(empty).unwrap(), defaults);
        let mut expected = serde_json::json!({
            "list_qps": 1.0, "downurl_qps": 2.0, "qpm": 120, "qph": 1200,
            "p0_reserve_ratio": 0.35, "p2_max_hour_utilization": 0.5,
            "sync_cooldown_secs": 1800, "playback_cooldown_secs": 60
        });
        assert_eq!(defaults.to_json().unwrap(), expected);
        expected["list_qps"] = serde_json::json!(0.5);
        expected["downurl_qps"] = serde_json::json!(7.25);
        assert_eq!(
            RateLimits::new(0.5, 7.25).unwrap().to_json().unwrap(),
            expected
        );

        expected["p2_max_hour_utilization"] = serde_json::json!(0.8);
        let params = serde_json::from_value(expected.clone()).unwrap();
        let limits = RateLimits::from_params(params).unwrap();
        assert_eq!(limits.params(), params);
        assert_eq!(limits.to_json().unwrap(), expected);
    }

    #[test]
    fn quota_windows_reserves_and_cooldowns_are_bounds_checked() {
        let ok = QuotaParams {
            qpm: 30,
            qph: 300,
            p0_reserve_ratio: 0.5,
            p2_max_hour_utilization: 1.0,
            sync_cooldown_secs: 3_600,
            playback_cooldown_secs: 5,
            ..QuotaParams::DEFAULT
        };
        let l = RateLimits::from_params(ok).unwrap();
        assert_eq!((l.qpm(), l.qph()), (30, 300));
        assert_eq!(l.p0_reserve_ratio(), 0.5);
        assert_eq!(l.p2_max_hour_utilization(), 1.0);
        assert_eq!(l.sync_cooldown_secs(), 3_600);
        assert_eq!(l.playback_cooldown_secs(), 5);
        // Boundaries: the P0 floor is inclusive, its ceiling leaves P1 a pool.
        assert!(
            RateLimits::from_params(QuotaParams {
                p0_reserve_ratio: RateLimits::MIN_P0_RESERVE_RATIO,
                ..QuotaParams::DEFAULT
            })
            .is_ok()
        );
        for (field, bad) in [
            (
                "qpm",
                QuotaParams {
                    qpm: 0,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "qph",
                QuotaParams {
                    qph: 0,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p0_reserve_ratio",
                QuotaParams {
                    p0_reserve_ratio: 0.34,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p0_reserve_ratio",
                QuotaParams {
                    p0_reserve_ratio: 0.95,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p0_reserve_ratio",
                QuotaParams {
                    p0_reserve_ratio: f32::NAN,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p2_max_hour_utilization",
                QuotaParams {
                    p2_max_hour_utilization: 0.0,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "p2_max_hour_utilization",
                QuotaParams {
                    p2_max_hour_utilization: 1.01,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "sync_cooldown_secs",
                QuotaParams {
                    sync_cooldown_secs: 0,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "sync_cooldown_secs",
                QuotaParams {
                    sync_cooldown_secs: RateLimits::MAX_COOLDOWN_SECS + 1,
                    ..QuotaParams::DEFAULT
                },
            ),
            (
                "playback_cooldown_secs",
                QuotaParams {
                    playback_cooldown_secs: 0,
                    ..QuotaParams::DEFAULT
                },
            ),
        ] {
            let err = bad.validate().unwrap_err();
            assert!(err.to_string().contains(field), "{field}: {err}");
        }
    }
}
