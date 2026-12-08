//! Validated policy for task-scoped, low-speed MediaInfo probing.
use vane_core::entity::InvariantError;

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
    /// Cron syntax is normalized by the composition root; storage rehydration
    /// still checks shape, bounds and all numeric policy invariants here.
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
            cron_expr: cron_expr.into(),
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
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    #[test]
    fn defaults_are_disabled_and_rehydration_checks_bounds() {
        let p = PrewarmPolicy::default();
        assert!(!p.enabled());
        for (cron, interval, items) in [
            ("", 60, 100),
            ("* * * * *", 9, 100),
            ("* * * * *", 60, 1001),
        ] {
            assert!(PrewarmPolicy::new(true, cron.into(), interval, items).is_err());
        }
        assert!(PrewarmPolicy::new(true, "0 0 18 * * *".into(), 60, 100).is_ok());
    }
}
