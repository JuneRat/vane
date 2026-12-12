//! Database gauges for 115 event collection and MediaInfo work. Labels contain
//! only entity UUIDs and fixed enums, never names, paths, credentials or errors.
use std::{
    collections::BTreeMap,
    fmt::{self, Write},
};
use vane_library::enums::EventIssue;

use time::OffsetDateTime;

use vane_db::repos::{events, prewarm};

use crate::prewarm::{Progress, Status};

#[derive(Default)]
struct Gauges(BTreeMap<&'static str, String>);

impl Gauges {
    fn sample(
        &mut self,
        name: &'static str,
        labels: fmt::Arguments<'_>,
        value: impl fmt::Display,
    ) -> fmt::Result {
        writeln!(
            self.0.entry(name).or_default(),
            "{name}{{{labels}}} {value}"
        )
    }

    fn render(self, out: &mut String) -> fmt::Result {
        for (name, help) in [
            (
                "vane_event_queue",
                "Outstanding event hints by task and status.",
            ),
            (
                "vane_event_oldest_pending_seconds",
                "Age of the oldest pending hint; zero for an empty queue.",
            ),
            (
                "vane_event_source_enabled",
                "One when event collection is enabled.",
            ),
            (
                "vane_event_source_coverage_gap",
                "One when an observation gap awaits operator acknowledgment.",
            ),
            (
                "vane_event_source_last_success_timestamp_seconds",
                "Unix timestamp of the last complete snapshot; zero if none.",
            ),
            (
                "vane_event_source_issue",
                "One for the current event issue, NONE or UNKNOWN.",
            ),
            (
                "vane_prewarm_enabled",
                "Configured scheduled or automatic MediaInfo probing.",
            ),
            (
                "vane_prewarm_manual_requested",
                "One while a manual probe request is queued or active.",
            ),
            (
                "vane_prewarm_state",
                "Persisted scheduled or manual probe state; not automatic queue progress.",
            ),
            (
                "vane_prewarm_items",
                "Item counts in the current or last scheduled/manual batch, not lifetime counters.",
            ),
            (
                "vane_prewarm_automatic_pending",
                "Queued file/server probe pairs, including those awaiting library refresh.",
            ),
            (
                "vane_prewarm_oldest_automatic_seconds",
                "Age of the oldest automatic probe intent; zero if none.",
            ),
        ] {
            if let Some(samples) = self.0.get(name) {
                writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge")?;
                out.push_str(samples);
            }
        }
        Ok(())
    }
}

fn age(now: OffsetDateTime, since: Option<OffsetDateTime>) -> f64 {
    since.map_or(0.0, |since| (now - since).as_seconds_f64().max(0.0))
}

pub(super) async fn append(
    pool: &sqlx::PgPool,
    out: &mut String,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let now = OffsetDateTime::now_utc();
    let mut gauges = Gauges::default();
    for q in events::queue_samples(pool).await? {
        let id = q.task_id;
        for (status, count) in [("pending", q.pending), ("needs_review", q.needs_review)] {
            gauges.sample(
                "vane_event_queue",
                format_args!("task=\"{id}\",status=\"{status}\""),
                count,
            )?;
        }
        gauges.sample(
            "vane_event_oldest_pending_seconds",
            format_args!("task=\"{id}\""),
            age(now, q.oldest_pending_at),
        )?;
    }
    for s in events::source_samples(pool).await? {
        let id = s.account_id;
        gauges.sample(
            "vane_event_source_enabled",
            format_args!("account=\"{id}\""),
            u8::from(s.enabled),
        )?;
        gauges.sample(
            "vane_event_source_coverage_gap",
            format_args!("account=\"{id}\""),
            u8::from(s.coverage_gap),
        )?;
        gauges.sample(
            "vane_event_source_last_success_timestamp_seconds",
            format_args!("account=\"{id}\""),
            s.last_success_at.map_or(0, |t| t.unix_timestamp()),
        )?;
        let issue = match s.issue_code.as_deref() {
            None => "NONE",
            Some(code) => code
                .parse::<EventIssue>()
                .map_or("UNKNOWN", EventIssue::as_str),
        };
        for label in EventIssue::ALL
            .iter()
            .map(|v| v.as_str())
            .chain(["NONE", "UNKNOWN"])
        {
            gauges.sample(
                "vane_event_source_issue",
                format_args!("account=\"{id}\",issue=\"{label}\""),
                u8::from(issue == label),
            )?;
        }
    }
    for s in prewarm::samples(pool).await? {
        let id = s.task_id;
        for (mode, enabled) in [("scheduled", s.enabled), ("automatic", s.auto_new)] {
            gauges.sample(
                "vane_prewarm_enabled",
                format_args!("task=\"{id}\",mode=\"{mode}\""),
                u8::from(enabled),
            )?;
        }
        gauges.sample(
            "vane_prewarm_manual_requested",
            format_args!("task=\"{id}\""),
            u8::from(s.manual_requested),
        )?;
        let progress = serde_json::from_value::<Progress>(s.state).ok();
        for status in Status::ALL {
            // The fixed enum's JSON string is already a safe quoted label.
            gauges.sample(
                "vane_prewarm_state",
                format_args!("task=\"{id}\",state={}", serde_json::to_string(&status)?),
                u8::from(progress.as_ref().is_some_and(|p| p.status() == status)),
            )?;
        }
        gauges.sample(
            "vane_prewarm_state",
            format_args!("task=\"{id}\",state=\"UNKNOWN\""),
            u8::from(progress.is_none()),
        )?;
        // Invalid state is explicit; do not report fabricated zero progress.
        if let Some(p) = progress {
            for (result, count) in [
                ("checked", p.checked()),
                ("warmed", p.warmed()),
                ("skipped", p.skipped()),
                ("failed", p.failed()),
            ] {
                gauges.sample(
                    "vane_prewarm_items",
                    format_args!("task=\"{id}\",result=\"{result}\""),
                    count,
                )?;
            }
        }
        gauges.sample(
            "vane_prewarm_automatic_pending",
            format_args!("task=\"{id}\""),
            s.automatic_pending,
        )?;
        gauges.sample(
            "vane_prewarm_oldest_automatic_seconds",
            format_args!("task=\"{id}\""),
            age(now, s.oldest_target_at),
        )?;
    }
    gauges.render(out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_or_future_timestamps_never_produce_negative_ages() {
        let now = OffsetDateTime::now_utc();
        assert_eq!(age(now, None), 0.0);
        assert_eq!(age(now, Some(now + time::Duration::seconds(1))), 0.0);
        assert_eq!(age(now, Some(now - time::Duration::seconds(30))), 30.0);
    }
}
