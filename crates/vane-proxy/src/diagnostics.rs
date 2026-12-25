//! Operator-initiated, process-local playback traces. No arbitrary header,
//! URL, item identifier, session token or upstream message enters the snapshot.
use arc_swap::ArcSwapOption;
use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, Method, header},
    middleware::Next,
    response::Response,
};
use http_body_util::BodyExt;
use serde::Serialize;
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use uuid::Uuid;

const LIMIT: usize = 200;
const WINDOW: Duration = Duration::from_secs(900);
const MAX_REPORT: usize = 16384;

#[derive(Clone)]
pub(crate) struct TraceId(pub String);

#[derive(Clone, Serialize)]
struct Step {
    stage: &'static str,
    elapsed_ms: u64,
}

#[derive(Clone, Serialize)]
struct Row {
    id: String,
    at_ms: i64,
    listener: &'static str,
    kind: &'static str,
    method: &'static str,
    player: &'static str,
    range: Option<String>,
    content_range: Option<String>,
    start_ticks: Option<String>,
    position_ticks: Option<String>,
    server_id: Option<String>,
    session: Option<String>,
    item: Option<String>,
    resource: Option<String>,
    status: u16,
    action: &'static str,
    reason: &'static str,
    elapsed_ms: u64,
    steps: Vec<Step>,
}

#[derive(Serialize)]
pub struct Snapshot {
    remaining_secs: u64,
    capacity: usize,
    rows: Vec<Row>,
}

#[derive(Default)]
pub struct Diagnostics(ArcSwapOption<Window>);

struct Window {
    until: Instant,
    key: [u8; 32],
    rows: Mutex<VecDeque<Row>>,
}

impl Diagnostics {
    pub fn start(&self) {
        let mut key = [0; 32];
        for chunk in key.as_chunks_mut::<16>().0 {
            chunk.copy_from_slice(Uuid::now_v7().as_bytes());
        }
        self.0.rcu(|old| {
            old.clone()
                .filter(|w| Instant::now() < w.until)
                .or_else(|| {
                    Some(Arc::new(Window {
                        until: Instant::now() + WINDOW,
                        key,
                        rows: Mutex::default(),
                    }))
                })
        });
    }

    pub fn clear(&self) {
        self.0.store(None);
    }

    pub fn snapshot(&self) -> Snapshot {
        let current = self.0.load_full();
        Snapshot {
            remaining_secs: current.as_ref().map_or(0, |w| {
                w.until
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .div_ceil(1000) as u64
            }),
            capacity: LIMIT,
            rows: current
                .map(|w| {
                    w.rows
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .rev()
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    pub(crate) async fn observe(
        &self,
        listener: &'static str,
        kind: Option<&'static str>,
        req: Request,
        next: Next,
    ) -> Response {
        let window = self.0.load_full().filter(|w| Instant::now() < w.until);
        let kind = kind.or_else(|| extra_kind(&req, listener, window.is_some()));
        if window.is_none() && !matches!(kind, Some("start" | "progress")) {
            return next.run(req).await;
        }
        let (mut req, report) = observe_report(req, kind.unwrap_or_default());
        if matches!(kind, Some("start" | "progress"))
            && let Some(cell) = &report
        {
            req.extensions_mut().insert(cell.clone());
        }
        let Some(window) = window else {
            return next.run(req).await;
        };
        let Some(kind) = kind else {
            return next.run(req).await;
        };
        let started = Instant::now();
        let query = req.uri().query().unwrap_or_default();
        let row = Row {
            id: Uuid::now_v7().to_string(),
            at_ms: (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64,
            listener,
            kind,
            method: crate::access::method_label(req.method()),
            player: player(req.headers()),
            range: byte_range(req.headers(), false),
            content_range: None,
            start_ticks: crate::query_param(query, "StartTimeTicks").and_then(decimal),
            position_ticks: crate::query_param(query, "PositionTicks").and_then(decimal),
            session: crate::query_param(query, "PlaySessionId")
                .map(|id| tag(&window.key, "session", id)),
            item: None,
            resource: None,
            server_id: None,
            status: 0,
            elapsed_ms: 0,
            action: "passthrough",
            reason: kind,
            steps: Vec::new(),
        };
        let trace = RefCell::new(Trace {
            started,
            key: window.key,
            row,
        });
        ACTIVE
            .scope(trace, async {
                let mut res = next.run(req).await;
                // Only the original window can receive this result, even after a clear/restart.
                if Instant::now() < window.until {
                    ACTIVE.with(|trace| {
                        let mut trace = trace.borrow_mut();
                        if let Some(report) = report.as_ref().and_then(|r| r.get()) {
                            if let Some(ticks) = &report.ticks {
                                trace.row.position_ticks = Some(ticks.clone());
                            }
                            if let Some(session) = &report.session {
                                trace.row.session = Some(tag(&trace.key, "session", session));
                            }
                            if let Some(item) = &report.item {
                                trace.set_item(item);
                            }
                        }
                        let row = &mut trace.row;
                        if let Some((action, reason)) = crate::access::decision(&res)
                            && (reason != "streaming_manifest" || kind == "manifest")
                        {
                            row.action = action;
                            row.reason = reason;
                        }
                        row.status = res.status().as_u16();
                        row.content_range = byte_range(res.headers(), true);
                        row.elapsed_ms = started.elapsed().as_millis() as u64;
                        let mut rows = window.rows.lock().unwrap_or_else(|e| e.into_inner());
                        if rows.len() >= LIMIT {
                            rows.pop_front();
                        }
                        res.extensions_mut().insert(TraceId(row.id.clone()));
                        rows.push_back(row.clone());
                    });
                }
                res
            })
            .await
    }
}

fn extra_kind(req: &Request, listener: &str, tracing: bool) -> Option<&'static str> {
    if listener != "client" {
        return None;
    }
    let path = req.uri().path();
    if tracing && crate::proxy::is_playback_info(req.method(), path).is_some() {
        return Some("info");
    }
    if req.method() != Method::POST {
        return None;
    }
    let path = path
        .strip_prefix("/emby")
        .unwrap_or(path)
        .trim_end_matches('/');
    [
        ("/Sessions/Playing", "start"),
        ("/Sessions/Playing/Progress", "progress"),
        ("/Sessions/Playing/Stopped", "stop"),
    ]
    .into_iter()
    .find_map(|(p, k)| path.eq_ignore_ascii_case(p).then_some(k))
}

// Request-local correlation for the admin log. The reference never goes
// through tracing, serialization or the diagnostic export.
#[derive(Default)]
pub(crate) struct Activity {
    pub player: Option<&'static str>,
    reference: Option<vane_core::strm::PlayRef>,
    cache: Option<&'static str>,
}
tokio::task_local! {
    pub(crate) static ACTIVITY: std::cell::RefCell<Activity>;
}
pub(crate) fn associate(reference: vane_core::strm::PlayRef) {
    let _ = ACTIVITY.try_with(|a| a.borrow_mut().reference = Some(reference));
}
/// Only used synchronously by the access subscriber for background inventory lookup.
pub fn activity_reference() -> Option<vane_core::strm::PlayRef> {
    ACTIVITY
        .try_with(|a| a.borrow().reference.clone())
        .ok()
        .flatten()
}
pub(crate) fn activity_labels() -> (Option<&'static str>, Option<&'static str>) {
    ACTIVITY
        .try_with(|a| (a.borrow().player, a.borrow().cache))
        .unwrap_or_default()
}

pub(crate) fn player(headers: &HeaderMap) -> &'static str {
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let client = crate::proxy::client_name(headers);
    [
        "VidHub",
        "Infuse",
        "SenPlayer",
        "Fileball",
        "Jellyfin",
        "Emby",
        "Lavf",
        "VLC",
    ]
    .into_iter()
    .find(|name| client.eq_ignore_ascii_case(name) || ua.contains(&name.to_ascii_lowercase()))
    .unwrap_or("unknown")
}
fn decimal(s: &str) -> Option<String> {
    if !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok().map(|v| v.to_string())
}
fn byte_range(h: &HeaderMap, response: bool) -> Option<String> {
    let key = if response {
        header::CONTENT_RANGE
    } else {
        header::RANGE
    };
    let mut values = h.get_all(key).iter();
    let first = values.next()?;
    let raw = first.to_str().unwrap_or_default();
    let prefix = if response { "bytes " } else { "bytes=" };
    let Some(value) = raw.strip_prefix(prefix) else {
        return Some("invalid".into());
    };
    if values.next().is_some() || value.contains(',') {
        return Some("multiple".into());
    }
    // Canonicalize only byte offsets, never retain arbitrary header text.
    let parsed = (|| {
        let (part, total) = if response {
            let (part, total) = value.split_once('/')?;
            (
                part,
                format!(
                    "/{}",
                    if total == "*" {
                        "*".into()
                    } else {
                        decimal(total)?
                    }
                ),
            )
        } else {
            (value, String::new())
        };
        if response && part == "*" {
            return Some(format!("bytes *{total}"));
        }
        let (a, b) = part.split_once('-')?;
        if a.is_empty() && b.is_empty() {
            return None;
        }
        let bound = |s: &str| {
            if !response && s.is_empty() {
                Some(String::new())
            } else {
                decimal(s)
            }
        };
        Some(format!("{prefix}{}-{}{total}", bound(a)?, bound(b)?))
    })();
    Some(parsed.unwrap_or_else(|| "invalid".into()))
}

pub(crate) struct Report {
    ticks: Option<String>,
    session: Option<String>,
    pub(crate) item: Option<String>,
}
pub(crate) type ReportCell = Arc<OnceLock<Report>>;
fn ticks(v: &serde_json::Value) -> Option<String> {
    v.as_u64()
        .map(|n| n.to_string())
        .or_else(|| v.as_str().and_then(decimal))
}

// Tap small, known-size reports as the upstream client reads them. Do not
// delay forwarding, consume the stream twice, or change failures into 400s.
fn observe_report(req: Request, kind: &str) -> (Request, Option<ReportCell>) {
    if !matches!(kind, "start" | "progress" | "stop") {
        return (req, None);
    }
    let Some(len) = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<usize>().ok())
        .filter(|n| (1..=MAX_REPORT).contains(n))
    else {
        return (req, None);
    };
    let cell = ReportCell::default();
    let copy = cell.clone();
    let mut data = Vec::new();
    let (parts, body) = req.into_parts();
    let body = body.map_frame(move |frame| {
        if let Some(chunk) = frame.data_ref()
            && data.len() + chunk.len() <= len
        {
            data.extend_from_slice(chunk);
            if data.len() == len
                && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&data)
            {
                let _ = copy.set(Report {
                    ticks: ticks(&v["PositionTicks"]),
                    session: v["PlaySessionId"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    item: v["ItemId"].as_str().map(str::to_owned),
                });
            }
        }
        frame
    });
    (Request::from_parts(parts, Body::new(body)), Some(cell))
}

struct Trace {
    started: Instant,
    key: [u8; 32],
    row: Row,
}
impl Trace {
    fn mark(&mut self, stage: &'static str) {
        self.row.steps.push(Step {
            stage,
            elapsed_ms: self.started.elapsed().as_millis() as u64,
        });
    }
    fn set_item(&mut self, item: &str) {
        if let Some(server) = &self.row.server_id {
            self.row.item = Some(tag(&self.key, server, item));
        }
    }
}
fn tag(key: &[u8; 32], scope: &str, value: &str) -> String {
    let mut h = blake3::Hasher::new_keyed(key);
    h.update(scope.as_bytes())
        .update(&[0])
        .update(value.as_bytes());
    h.finalize().to_hex()[..16].to_owned()
}

tokio::task_local! {static ACTIVE:RefCell<Trace>;}
fn update(f: impl FnOnce(&mut Trace)) {
    let _ = ACTIVE.try_with(|t| f(&mut t.borrow_mut()));
}
pub(crate) fn mark(stage: &'static str) {
    update(|t| t.mark(stage));
}
pub(crate) fn routed(id: vane_core::ids::MediaServerId, path: &str) {
    update(|t| {
        t.row.server_id = Some(id.as_uuid().to_string());
        let mut parts = path
            .strip_prefix("/emby")
            .unwrap_or(path)
            .trim_matches('/')
            .split('/');
        if let (Some(group), Some(item)) = (parts.next(), parts.next())
            && (group.eq_ignore_ascii_case("Items") || group.eq_ignore_ascii_case("Videos"))
        {
            t.set_item(item);
        }
        t.mark("routed");
    });
}
pub(crate) fn resource(uid: &vane_core::ids::UserIdentity, key: &vane_core::ids::PlayKey) {
    update(|t| t.row.resource = Some(tag(&t.key, uid.as_str(), key.as_str())));
}
pub(crate) fn playback_info(body: &[u8]) {
    update(|t| {
        if body.len() <= MAX_REPORT
            && let Ok(v) = serde_json::from_slice::<serde_json::Value>(body)
            && let Some(n) = ticks(&v["StartTimeTicks"])
        {
            t.row.start_ticks = Some(n);
        }
    })
}

pub enum CacheEvent {
    Hit,
    Miss,
    Shared,
    RecheckHit,
    Fetch,
}
pub fn record_cache(event: CacheEvent) {
    let label = match event {
        CacheEvent::Hit => "link_hit",
        CacheEvent::Miss => "link_miss",
        CacheEvent::Shared => "link_shared",
        CacheEvent::RecheckHit => "link_recheck_hit",
        CacheEvent::Fetch => "link_fetch",
    };
    let _ = ACTIVITY.try_with(|a| a.borrow_mut().cache = Some(label));
    mark(label);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_window_is_inactive_and_replaced_on_start() {
        let store = Diagnostics::default();
        store.0.store(Some(Arc::new(Window {
            until: Instant::now(),
            key: [0; 32],
            rows: Mutex::default(),
        })));
        assert_eq!(store.snapshot().remaining_secs, 0);
        store.start();
        assert!((1..=900).contains(&store.snapshot().remaining_secs));
    }

    #[test]
    fn only_canonical_byte_offsets_survive() {
        for (raw, expected) in [
            ("bytes 80-99/100", "bytes 80-99/100"),
            ("bytes */500", "bytes */500"),
            ("bytes 80-99/private", "invalid"),
        ] {
            let mut h = HeaderMap::new();
            h.insert(header::CONTENT_RANGE, header::HeaderValue::from_static(raw));
            assert_eq!(byte_range(&h, true).as_deref(), Some(expected));
        }
    }
}
