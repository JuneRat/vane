//! Validated policy for task-scoped, low-speed MediaInfo probing.
use chrono::{DateTime, Utc};
use time::OffsetDateTime;
use vane_core::entity::InvariantError;

mod progress;
pub use progress::{Attempt, Failure, Progress, ProgressError, Status};
mod commands;
pub use commands::{
    CommandError, ManualRequest, PrewarmCommandStore, PrewarmCommands, PrewarmSnapshot,
};
mod ownership;
pub use ownership::{ManagedVideo, ManagedVideoStore, Ownership, VideoStoreError};
mod work;
pub use work::{
    EnvironmentError, PrewarmEnvironment, PrewarmWorkStore, ResourceState, RunSnapshot, Target,
    TargetDisposition, WorkMode, WorkStoreError,
};
mod service;
pub use service::{PrewarmError, PrewarmService};

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("invalid prewarm cron_expr or no future execution")]
pub struct ScheduleError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrewarmPolicy {
    enabled: bool,
    cron_expr: String,
    interval_secs: u32,
    max_items: u32,
}

impl Default for PrewarmPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            cron_expr: "0 0 18 * * *".into(),
            interval_secs: 60,
            max_items: 100,
        }
    }
}

impl PrewarmPolicy {
    /// Both API input and storage rehydration parse the same UTC schedule.
    pub fn new(
        enabled: bool,
        cron_expr: String,
        interval_secs: u32,
        max_items: u32,
    ) -> Result<Self, InvariantError> {
        let cron_expr = cron_expr.trim();
        if cron_expr.is_empty() || cron_expr.len() > 64 || cron_expr.chars().any(char::is_control) {
            return Err(InvariantError(
                "prewarm cron_expr must contain 1..=64 printable characters".into(),
            ));
        }
        let fields: Vec<_> = cron_expr.split_whitespace().collect();
        let cron_expr = match fields.len() {
            5 => format!("0 {}", fields.join(" ")),
            6 | 7 => fields.join(" "),
            _ => return Err(InvariantError("invalid prewarm cron_expr".into())),
        };
        if cron_expr.len() > 64 || cron_expr.parse::<cron::Schedule>().is_err() {
            return Err(InvariantError("invalid prewarm cron_expr".into()));
        }
        if !(10..=3600).contains(&interval_secs) {
            return Err(InvariantError(
                "prewarm interval_secs must be 10..=3600".into(),
            ));
        }
        if !(1..=1000).contains(&max_items) {
            return Err(InvariantError("prewarm max_items must be 1..=1000".into()));
        }
        Ok(Self {
            enabled,
            cron_expr,
            interval_secs,
            max_items,
        })
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn cron_expr(&self) -> &str {
        &self.cron_expr
    }
    pub fn interval_secs(&self) -> u32 {
        self.interval_secs
    }
    pub fn max_items(&self) -> u32 {
        self.max_items
    }
    /// Syntax remains valid when a fixed-year schedule has expired. Loading a
    /// backup is read-only; command admission separately requires a future run.
    pub fn next_schedule(&self, now: OffsetDateTime) -> Result<OffsetDateTime, ScheduleError> {
        let schedule: cron::Schedule = self.cron_expr.parse().map_err(|_| ScheduleError)?;
        let now: DateTime<Utc> = DateTime::from_timestamp(now.unix_timestamp(), now.nanosecond())
            .ok_or(ScheduleError)?;
        let next = schedule.after(&now).next().ok_or(ScheduleError)?;
        OffsetDateTime::from_unix_timestamp(next.timestamp()).map_err(|_| ScheduleError)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    #[test]
    fn defaults_are_disabled_and_rehydration_checks_bounds() {
        let p = PrewarmPolicy::default();
        assert!(!p.enabled());
        for (interval, items, accepted) in [
            (9, 100, false),
            (10, 1, true),
            (3600, 1000, true),
            (3601, 100, false),
            (60, 0, false),
            (60, 1001, false),
        ] {
            for enabled in [false, true] {
                assert_eq!(
                    PrewarmPolicy::new(enabled, p.cron_expr().into(), interval, items).is_ok(),
                    accepted,
                    "enabled={enabled}, interval={interval}, items={items}"
                );
            }
        }
    }
    #[test]
    fn cron_syntax_normalization_and_future_admission_are_domain_rules() {
        let p = PrewarmPolicy::new(true, "  0  18 * * *  ".into(), 60, 100).unwrap();
        assert_eq!(p.cron_expr(), "0 0 18 * * *");
        let now = OffsetDateTime::from_unix_timestamp(1796688000).unwrap();
        assert_eq!(p.next_schedule(now).unwrap().hour(), 18);
        for raw in ["", "nonsense", "99 * * * * *", "0 0 3 * * 8", "* * * *"] {
            assert!(PrewarmPolicy::new(true, raw.into(), 60, 100).is_err());
        }
        let expired = PrewarmPolicy::new(false, "0 0 0 1 1 * 2020".into(), 60, 100).unwrap();
        assert!(expired.next_schedule(now).is_err());
    }
}
