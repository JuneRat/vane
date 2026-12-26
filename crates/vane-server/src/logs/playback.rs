//! Failure views over existing bounded log snapshots; no new playback storage.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    Authorization,
    Routing,
    Scope,
    Mapping,
    Quota,
    Upstream,
    Response,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Listener {
    Client,
    Internal,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    pub node_id: Option<NodeId>,
    pub server_id: Option<Uuid>,
    pub task_id: Option<Uuid>,
    pub stage: Option<Stage>,
    pub listener: Option<Listener>,
    pub status: Option<u16>,
    pub minutes: Option<u16>,
    pub before: Option<Uuid>,
    pub limit: Option<usize>,
}

impl Query {
    pub(super) fn valid(&self) -> bool {
        (1..=1440).contains(&self.minutes.unwrap_or(60))
            && (1..=200).contains(&self.limit.unwrap_or(50))
            && self.status.is_none_or(|s| (400..=599).contains(&s))
    }
}

#[derive(Serialize)]
struct Failure {
    id: Uuid,
    node_id: NodeId,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
    status: u16,
    stage: Stage,
    reason: Option<String>,
    action: Option<String>,
    listener: Option<Listener>,
    kind: Option<String>,
    method: Option<String>,
    server_id: Option<Uuid>,
    task_id: Option<Uuid>,
    media_file_id: Option<Uuid>,
    elapsed_ms: Option<f64>,
}

impl Failure {
    fn from_entry(node_id: &NodeId, entry: &Entry) -> Option<Self> {
        if entry.kind != Kind::Playback {
            return None;
        }
        let status = entry.fields.get("status")?.parse::<u16>().ok()?;
        if !(400..=599).contains(&status) || !entry.valid() {
            return None;
        }
        let reason = entry.fields.get("reason").cloned();
        let stage = if status == 429 {
            Stage::Quota
        } else {
            match reason.as_deref() {
                Some(
                    "missing_token"
                    | "invalid_token"
                    | "authorization_lookup"
                    | "policy_user_lookup",
                ) => Stage::Authorization,
                Some("unknown_server") => Stage::Routing,
                Some("resolver_scope" | "empty_scope" | "task_scope") => Stage::Scope,
                Some("invalid_path" | "file_not_found" | "ambiguous_file") => Stage::Mapping,
                Some("link_rate_limited") => Stage::Quota,
                Some(
                    "resolver_upstream"
                    | "internal_resolve"
                    | "unmanaged_source"
                    | "streaming_manifest"
                    | "progressive_transcode"
                    | "head_passthrough"
                    | "playback_policy",
                ) => Stage::Upstream,
                Some("invalid_redirect" | "invalid_rewrite") => Stage::Response,
                _ => Stage::Unknown,
            }
        };
        Some(Self {
            id: entry.id,
            node_id: node_id.clone(),
            at: entry.at,
            status,
            stage,
            reason,
            action: entry.fields.get("action").cloned(),
            listener: match entry.fields.get("listener").map(String::as_str) {
                Some("client") => Some(Listener::Client),
                Some("internal") => Some(Listener::Internal),
                _ => None,
            },
            kind: entry.fields.get("kind").cloned(),
            method: entry.fields.get("method").cloned(),
            server_id: entry
                .fields
                .get("server_id")
                .and_then(|v| Uuid::parse_str(v).ok()),
            task_id: entry
                .fields
                .get("task_id")
                .and_then(|v| Uuid::parse_str(v).ok()),
            media_file_id: entry.fields.get("file").and_then(|v| v.parse().ok()),
            elapsed_ms: entry.fields.get("elapsed_ms").and_then(|v| v.parse().ok()),
        })
    }

    fn matches(&self, query: &Query) -> bool {
        query.node_id.as_ref().is_none_or(|n| n == &self.node_id)
            && query.server_id.is_none_or(|v| Some(v) == self.server_id)
            && query.task_id.is_none_or(|v| Some(v) == self.task_id)
            && query.stage.is_none_or(|v| v == self.stage)
            && query.listener.is_none_or(|v| Some(v) == self.listener)
            && query.status.is_none_or(|v| v == self.status)
    }
}

#[derive(Default, Serialize)]
struct Summary {
    #[serde(skip_serializing_if = "Option::is_none")]
    redirects: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transcodes: Option<usize>,
    failures: usize,
    affected_nodes: usize,
    affected_servers: usize,
    affected_tasks: usize,
    by_stage: BTreeMap<Stage, usize>,
    by_status: BTreeMap<u16, usize>,
    #[serde(with = "time::serde::rfc3339::option")]
    latest_at: Option<OffsetDateTime>,
}

#[derive(Serialize)]
pub(super) struct Page {
    items: Vec<Failure>,
    summary: Summary,
    next_before: Option<Uuid>,
    sources: Vec<Source>,
    scope: &'static str,
    #[serde(with = "time::serde::rfc3339")]
    as_of: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    window_start: OffsetDateTime,
}

impl LogStore {
    pub(super) fn failures(&self, query: &Query) -> Page {
        self.failures_at(query, OffsetDateTime::now_utc())
    }

    fn failures_at(&self, query: &Query, as_of: OffsetDateTime) -> Page {
        let minutes = query.minutes.unwrap_or(60).clamp(1, 1440);
        let window_start = as_of - time::Duration::minutes(i64::from(minutes));
        let unfiltered = query.node_id.is_none()
            && query.server_id.is_none()
            && query.task_id.is_none()
            && query.stage.is_none()
            && query.listener.is_none()
            && query.status.is_none();
        let (mut redirects, mut transcodes) = (0, 0);
        let mut rows: Vec<_> = self
            .local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|e| (window_start..=as_of).contains(&e.at))
            .inspect(|e| {
                if unfiltered && e.kind == Kind::Playback {
                    match (
                        e.fields.get("action").map(String::as_str),
                        e.fields.get("status").and_then(|s| s.parse::<u16>().ok()),
                    ) {
                        (Some("redirect"), Some(302)) if e.valid() => redirects += 1,
                        (Some("transcode"), Some(200..=299)) if e.valid() => transcodes += 1,
                        _ => {}
                    }
                }
            })
            .filter_map(|e| Failure::from_entry(&self.node, e))
            .filter(|row| row.matches(query))
            .collect();
        let sources = vec![Source {
            node_id: self.node.clone(),
            local: true,
            stale: false,
            capacity: LOCAL_CAPACITY,
            last_report_at: None,
        }];
        let mut summary = Summary {
            redirects: unfiltered.then_some(redirects),
            transcodes: unfiltered.then_some(transcodes),
            failures: rows.len(),
            ..Summary::default()
        };
        let mut affected_nodes = HashSet::new();
        let mut servers = HashSet::new();
        let mut tasks = HashSet::new();
        for row in &rows {
            affected_nodes.insert(&row.node_id);
            servers.extend(row.server_id);
            tasks.extend(row.task_id);
            *summary.by_stage.entry(row.stage).or_default() += 1;
            *summary.by_status.entry(row.status).or_default() += 1;
            summary.latest_at = Some(summary.latest_at.map_or(row.at, |at| at.max(row.at)));
        }
        summary.affected_nodes = affected_nodes.len();
        summary.affected_servers = servers.len();
        summary.affected_tasks = tasks.len();
        // Summaries cover all matching cached failures, independently of pagination.
        rows.retain(|r| query.before.is_none_or(|before| r.id < before));
        rows.sort_unstable_by_key(|r| std::cmp::Reverse(r.id));
        let limit = query.limit.unwrap_or(50).clamp(1, 200);
        let more = rows.len() > limit;
        rows.truncate(limit);
        Page {
            next_before: if more {
                rows.last().map(|r| r.id)
            } else {
                None
            },
            items: rows,
            summary,
            sources,
            scope: self.scope(),
            as_of,
            window_start,
        }
    }
}

#[cfg(test)]
mod tests;
