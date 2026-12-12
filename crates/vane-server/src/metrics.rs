//! Gauges reflecting database state and the live process at scrape time.
use crate::App;
use std::fmt::Write;
use time::OffsetDateTime;
use vane_library::enums::PendingDeleteResolution;

use vane_core::ids::AccountId;
use vane_db::repos::{accounts, media_files};
use vane_library::enums::FileStatus;

mod operations;

pub(crate) async fn scrape(app: &App) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let mut out = vane_core::metrics::encode()?;
    writeln!(
        out,
        "# HELP vane_build_info Binary version and source revision.\n# TYPE vane_build_info gauge\nvane_build_info{{version=\"{}\",revision=\"{}\"}} 1",
        env!("CARGO_PKG_VERSION"),
        crate::BUILD_REVISION
    )?;
    out.push_str(&app.proxy.usage().prometheus());
    let cfg = app.cfg();
    out.push_str(&vane_core::metrics::node_info(&cfg.node_id, cfg.role));
    writeln!(
        out,
        "# HELP vane_connected_proxy_nodes Active authenticated proxy nodes.\n# TYPE vane_connected_proxy_nodes gauge\nvane_connected_proxy_nodes {}",
        app.nodes.active().len()
    )?;
    writeln!(
        out,
        "# HELP vane_token_buffered_accounts Accounts awaiting credential persistence.\n# TYPE vane_token_buffered_accounts gauge\nvane_token_buffered_accounts {}",
        app.tokens.pending_count()
    )?;
    for (name, help, samples) in [
        (
            "vane_db_pool_connections",
            "Open PostgreSQL sessions by pool.",
            vec![("query", app.pool.size() as f64)],
        ),
        (
            "vane_db_pool_idle",
            "Idle PostgreSQL sessions by pool.",
            vec![("query", app.pool.num_idle() as f64)],
        ),
    ] {
        writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge")?;
        for (pool, value) in samples {
            writeln!(out, "{name}{{pool=\"{pool}\"}} {value}")?;
        }
        for lane in app.locks.snapshots() {
            let value = if name == "vane_db_pool_connections" {
                lane.connections as f64
            } else {
                lane.idle as f64
            };
            writeln!(out, "{name}{{pool=\"{}\"}} {value}", lane.lane)?;
        }
    }
    let snapshots = app.locks.snapshots();
    for (name, kind, help, values) in [
        (
            "vane_lock_limit",
            "gauge",
            "Maximum admitted lock requests.",
            snapshots.map(|s| s.limit as f64),
        ),
        (
            "vane_lock_admitted",
            "gauge",
            "Lock holders and admitted SQL acquisitions.",
            snapshots.map(|s| s.admitted as f64),
        ),
        (
            "vane_lock_waiting",
            "gauge",
            "Requests awaiting admission without a session.",
            snapshots.map(|s| s.waiting as f64),
        ),
        (
            "vane_lock_busy_total",
            "counter",
            "Try-lock requests rejected by process admission.",
            snapshots.map(|s| s.busy as f64),
        ),
        (
            "vane_lock_wait_seconds_sum",
            "counter",
            "Cumulative admission wait, including cancellation.",
            snapshots.map(|s| s.wait_seconds),
        ),
        (
            "vane_lock_wait_seconds_count",
            "counter",
            "Completed or cancelled admission waits.",
            snapshots.map(|s| s.wait_count as f64),
        ),
    ] {
        writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}")?;
        for (s, value) in snapshots.iter().zip(values) {
            writeln!(out, "{name}{{lane=\"{}\"}} {value}", s.lane)?;
        }
    }
    let backlog = media_files::backlog(&app.pool).await?;
    writeln!(
        out,
        "# HELP vane_library_adapter_backlog Outstanding conflicts and pending delete approvals.\n# TYPE vane_library_adapter_backlog gauge"
    )?;
    for (status, count) in [
        (FileStatus::ConflictCreate.as_str(), backlog.conflict_create),
        (FileStatus::ConflictMove.as_str(), backlog.conflict_move),
        (PendingDeleteResolution::Pending.as_str(), backlog.pending),
    ] {
        writeln!(
            out,
            "vane_library_adapter_backlog{{status=\"{status}\"}} {count}"
        )?;
    }
    let now = OffsetDateTime::now_utc();
    let mut expiry = String::new();
    let mut utilization = String::new();
    let mut factors = String::new();
    let mut states = String::new();
    for account in accounts::quota_samples(&app.pool).await? {
        let id = account.id;
        writeln!(
            expiry,
            "vane_refresh_token_remaining_days{{account=\"{id}\"}} {}",
            (account.refresh_token_expires_at - now).as_seconds_f64() / 86400.
        )?;
        if let Some(s) = app
            .governor
            .snapshot(AccountId::from_uuid(id))
            .or(account.window_snapshot)
        {
            for (window, limit) in [("minute", "qpm"), ("hour", "qph")] {
                if let (Some(n), Some(max)) =
                    (s["windows"][window].as_f64(), s["limits"][limit].as_f64())
                    && max > 0.0
                {
                    writeln!(
                        utilization,
                        "vane_quota_window_utilization_ratio{{account=\"{id}\",window=\"{window}\"}} {}",
                        n / max
                    )?;
                }
            }
            for domain in ["sync", "playback"] {
                let breaker = &s["breakers"][domain];
                if let Some(factor) = breaker["effective_factor"].as_f64() {
                    writeln!(
                        factors,
                        "vane_breaker_effective_factor{{account=\"{id}\",domain=\"{domain}\"}} {factor}"
                    )?;
                }
                let Some(current @ ("closed" | "half_open" | "open")) = breaker["state"].as_str()
                else {
                    continue;
                };
                for state in ["closed", "half_open", "open"] {
                    writeln!(
                        states,
                        "vane_breaker_state{{account=\"{id}\",domain=\"{domain}\",state=\"{state}\"}} {}",
                        u8::from(current == state)
                    )?;
                }
            }
        }
    }
    for (name, help, samples) in [
        (
            "vane_refresh_token_remaining_days",
            "Days until the account refresh token expires.",
            expiry,
        ),
        (
            "vane_quota_window_utilization_ratio",
            "Fraction of the configured quota window used.",
            utilization,
        ),
        (
            "vane_breaker_effective_factor",
            "Effective AIMD quota multiplier.",
            factors,
        ),
        (
            "vane_breaker_state",
            "One when the breaker is in the labelled state.",
            states,
        ),
    ] {
        if !samples.is_empty() {
            writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge")?;
            out.push_str(&samples);
        }
    }
    operations::append(&app.pool, &mut out).await?;
    Ok(out)
}
