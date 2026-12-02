//! Gauges reflecting database state and the live process at scrape time.
use crate::App;
use std::fmt::Write;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::ids::AccountId;

pub(crate) async fn scrape(app: &App) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let mut out = vane_core::metrics::encode()?;
    writeln!(
        out,
        "# TYPE vane_token_buffered_accounts gauge\nvane_token_buffered_accounts {}",
        app.tokens.pending_count()
    )?;
    let (create, moved, pending): (i64,i64,i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE status='CONFLICT_CREATE'), count(*) FILTER (WHERE status='CONFLICT_MOVE'), (SELECT count(*) FROM pending_deletes WHERE resolution='PENDING') FROM media_files WHERE status IN ('CONFLICT_CREATE','CONFLICT_MOVE')"
    ).fetch_one(&app.pool).await?;
    writeln!(
        out,
        "# TYPE vane_sync_backlog gauge\nvane_sync_backlog{{status=\"CONFLICT_CREATE\"}} {create}\nvane_sync_backlog{{status=\"CONFLICT_MOVE\"}} {moved}\nvane_sync_backlog{{status=\"PENDING\"}} {pending}"
    )?;
    let accounts: Vec<(Uuid, OffsetDateTime)> =
        sqlx::query_as("SELECT id, refresh_token_expires_at FROM accounts ORDER BY id")
            .fetch_all(&app.pool)
            .await?;
    let now = OffsetDateTime::now_utc();
    let mut expiry = String::from("# TYPE vane_refresh_token_remaining_days gauge\n");
    let mut utilization = String::from("# TYPE vane_quota_window_utilization_ratio gauge\n");
    let mut factors = String::from("# TYPE vane_breaker_effective_factor gauge\n");
    let mut states = String::from("# TYPE vane_breaker_state gauge\n");
    for (id, expires) in accounts {
        writeln!(
            expiry,
            "vane_refresh_token_remaining_days{{account=\"{id}\"}} {}",
            (expires - now).as_seconds_f64() / 86400.
        )?;
        if let Some(s) = app.governor.snapshot(AccountId::from_uuid(id)) {
            for (window, limit) in [("minute", "qpm"), ("hour", "qph")] {
                if let (Some(n), Some(max)) =
                    (s["windows"][window].as_f64(), s["limits"][limit].as_f64())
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
                for state in ["closed", "half_open", "open"] {
                    writeln!(
                        states,
                        "vane_breaker_state{{account=\"{id}\",domain=\"{domain}\",state=\"{state}\"}} {}",
                        u8::from(breaker["state"] == state)
                    )?;
                }
            }
        }
    }
    for family in [expiry, utilization, factors, states] {
        out.push_str(&family);
    }
    Ok(out)
}
