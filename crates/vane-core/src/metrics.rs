//! Process-wide measurements shared by the driver, sync engine and proxy.
//! Call sites supply only fixed operation/status labels. Per-scrape gauges
//! are collected separately so removed accounts leave no stale series.
use prometheus::{HistogramOpts, HistogramVec, IntCounterVec, Opts, Registry, TextEncoder};
use std::sync::LazyLock;

static REGISTRY: LazyLock<Registry> = LazyLock::new(Registry::new);

macro_rules! counter {
    ($op:ident, $name:literal, $help:literal, $($label:ident),+) => {
        pub fn $op($($label: &'static str),+) {
            static METRIC: LazyLock<Result<IntCounterVec, prometheus::Error>> = LazyLock::new(|| {
                let v = IntCounterVec::new(Opts::new($name, $help), &[$(stringify!($label)),+])?;
                REGISTRY.register(Box::new(v.clone()))?;
                Ok(v)
            });
            if let Ok(v) = &*METRIC { v.with_label_values(&[$($label),+]).inc(); }
        }
    };
}
macro_rules! duration {
    ($op:ident, $name:literal, $help:literal, $buckets:expr, $($label:ident),+) => {
        pub fn $op(seconds: f64, $($label: &'static str),+) {
            static METRIC: LazyLock<Result<HistogramVec, prometheus::Error>> = LazyLock::new(|| {
                let opts = HistogramOpts::new($name,$help).buckets($buckets);
                let v = HistogramVec::new(opts, &[$(stringify!($label)),+])?;
                REGISTRY.register(Box::new(v.clone()))?;
                Ok(v)
            });
            if let Ok(v) = &*METRIC { v.with_label_values(&[$($label),+]).observe(seconds); }
        }
    };
}
duration!(
    driver_duration,
    "vane_driver_request_duration_seconds",
    "Driver operation latency and count.",
    vec![0.05, 0.25, 1., 5., 15., 60.],
    driver,
    op,
    outcome
);
counter!(
    driver_error,
    "vane_driver_errors_total",
    "Driver failures by classified upstream code.",
    driver,
    op,
    kind,
    code
);
counter!(
    token,
    "vane_token_refresh_total",
    "Credential refresh persistence outcomes.",
    outcome
);
counter!(
    quota,
    "vane_quota_admissions_total",
    "Quota admission attempts, waits and timeouts.",
    class,
    outcome
);
counter!(
    proxy,
    "vane_playback_responses_total",
    "Responses by listener and status group.",
    listener,
    status
);
counter!(
    route,
    "vane_playback_routes_total",
    "Playback routing decisions.",
    action
);
counter!(
    cache,
    "vane_link_cache_total",
    "Initial direct link cache lookups.",
    outcome
);
counter!(
    resolver,
    "vane_link_resolution_events_total",
    "Link resolution events.",
    event
);
duration!(
    sync_duration,
    "vane_sync_run_duration_seconds",
    "Execution time and count of sync attempts including resumed attempts.",
    vec![0.1, 1., 10., 60., 300., 1800., 7200.],
    mode,
    outcome
);
counter!(
    webhook,
    "vane_webhook_rejections_total",
    "Webhook rejections at admission.",
    reason
);
counter!(
    refresh,
    "vane_library_refresh_total",
    "Library refresh HTTP outcomes.",
    dialect,
    outcome
);

pub fn encode() -> Result<String, prometheus::Error> {
    TextEncoder::new().encode_to_string(&REGISTRY.gather())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn driver_measurements_export_the_bounded_label_schema() {
        driver_duration(0.2, "115", "list_dir", "ok");
        driver_error("115", "list_dir", "RateLimited", "429");
        let out = encode().unwrap();
        assert!(out.contains("# TYPE vane_driver_request_duration_seconds histogram"));
        assert!(
            out.lines()
                .any(|line| line.starts_with("vane_driver_errors_total{")
                    && line.contains("code=\"429\""))
        );
        for key in ["file_id=", "play_key=", "client_ip="] {
            assert!(!out.contains(key));
        }
    }
}
