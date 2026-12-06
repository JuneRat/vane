//! Bounded, monotonic-TTL proxy presence. Never persisted to PostgreSQL.
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use time::OffsetDateTime;
use vane_core::node::NodeId;
pub const NODE_TTL: Duration = Duration::from_secs(90);
const MAX_NODES: usize = 1024;
#[derive(Debug, Clone, Serialize)]
pub struct NodePresence {
    pub node_id: NodeId,
    #[serde(with = "time::serde::rfc3339")]
    pub last_seen_at: OffsetDateTime,
    pub snapshot_etag: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_snapshot_etag: Option<String>,
}
pub struct NodeRegistry {
    entries: Mutex<BTreeMap<NodeId, (Instant, NodePresence)>>,
    usage: Mutex<BTreeMap<NodeId, (Instant, Vec<vane_proxy::usage::Row>)>>,
}
impl Default for NodeRegistry {
    fn default() -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
            usage: Mutex::new(BTreeMap::new()),
        }
    }
}
impl NodeRegistry {
    pub fn record_usage(&self, id: NodeId, rows: Vec<vane_proxy::usage::Row>) {
        self.record_usage_at(id, rows, Instant::now());
    }
    fn record_usage_at(&self, id: NodeId, rows: Vec<vane_proxy::usage::Row>, now: Instant) {
        let mut usage = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        usage.retain(|_, (seen, _)| now.saturating_duration_since(*seen) < NODE_TTL);
        if rows.len() > 1024
            || rows.iter().any(|r| !r.valid())
            || (usage.len() >= 64 && !usage.contains_key(&id))
        {
            return;
        }
        usage.insert(id, (now, rows));
    }
    pub fn usage(&self) -> Vec<(NodeId, Vec<vane_proxy::usage::Row>)> {
        self.usage_at(Instant::now())
    }
    fn usage_at(&self, now: Instant) -> Vec<(NodeId, Vec<vane_proxy::usage::Row>)> {
        let mut usage = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        usage.retain(|_, (seen, _)| now.saturating_duration_since(*seen) < NODE_TTL);
        usage
            .iter()
            .map(|(id, (_, rows))| (id.clone(), rows.clone()))
            .collect()
    }
    pub fn record(&self, id: NodeId, etag: String) {
        self.record_at(id, etag, Instant::now(), OffsetDateTime::now_utc());
    }
    pub fn record_at(&self, id: NodeId, etag: String, now: Instant, wall: OffsetDateTime) {
        self.record_with_ack_at(id, etag, None, now, wall);
    }
    pub fn record_acknowledged(&self, id: NodeId, etag: String, acknowledged: Option<String>) {
        self.record_with_ack_at(
            id,
            etag,
            acknowledged,
            Instant::now(),
            OffsetDateTime::now_utc(),
        );
    }
    fn record_with_ack_at(
        &self,
        id: NodeId,
        etag: String,
        acknowledged: Option<String>,
        now: Instant,
        wall: OffsetDateTime,
    ) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, (seen, _)| now.saturating_duration_since(*seen) < NODE_TTL);
        if entries.len() >= MAX_NODES
            && !entries.contains_key(&id)
            && let Some(old) = entries
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(id, _)| id.clone())
        {
            entries.remove(&old);
        }
        entries.insert(
            id.clone(),
            (
                now,
                NodePresence {
                    node_id: id,
                    last_seen_at: wall,
                    snapshot_etag: etag,
                    applied_snapshot_etag: acknowledged,
                },
            ),
        );
    }
    pub fn active(&self) -> Vec<NodePresence> {
        self.active_at(Instant::now())
    }
    pub fn active_at(&self, now: Instant) -> Vec<NodePresence> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, (seen, _)| now.saturating_duration_since(*seen) < NODE_TTL);
        entries.values().map(|(_, node)| node.clone()).collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usage_reports_replace_cumulative_snapshots_and_expire_at_ttl() {
        let nodes = NodeRegistry::default();
        let now = Instant::now();
        let id = NodeId::new("edge-a").unwrap();
        let mut row = vane_proxy::usage::Row {
            server_id: vane_core::ids::MediaServerId::generate().to_string(),
            task_id: None,
            redirects: "9007199254740993".into(),
            origins: "1".into(),
            transcodes: "0".into(),
        };
        nodes.record_usage_at(id.clone(), vec![row.clone()], now);
        row.redirects = "9007199254740994".into();
        nodes.record_usage_at(id.clone(), vec![row], now + Duration::from_secs(10));
        assert_eq!(
            nodes.usage_at(now + Duration::from_secs(99))[0].1[0].redirects,
            "9007199254740994"
        );
        assert!(nodes.usage_at(now + Duration::from_secs(100)).is_empty());
        for i in 0..70 {
            nodes.record_usage_at(NodeId::new(&format!("n{i}")).unwrap(), vec![], now);
        }
        assert_eq!(nodes.usage_at(now).len(), 64);
    }
    #[test]
    fn presence_expires_at_ttl_and_heartbeats_refresh_only_their_node() {
        let nodes = NodeRegistry::default();
        let now = Instant::now();
        let wall = OffsetDateTime::UNIX_EPOCH;
        nodes.record_at(NodeId::new("a").unwrap(), "first".into(), now, wall);
        nodes.record_at(
            NodeId::new("b").unwrap(),
            "second".into(),
            now + Duration::from_secs(10),
            wall,
        );
        nodes.record_at(
            NodeId::new("a").unwrap(),
            "new".into(),
            now + Duration::from_secs(80),
            wall,
        );
        assert_eq!(nodes.active_at(now + Duration::from_secs(99)).len(), 2);
        let active = nodes.active_at(now + Duration::from_secs(100));
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].snapshot_etag, "new");
        assert!(nodes.active_at(now + Duration::from_secs(170)).is_empty());
    }
    #[test]
    fn authenticated_node_table_has_a_fixed_capacity() {
        let nodes = NodeRegistry::default();
        let now = Instant::now();
        for i in 0..MAX_NODES + 10 {
            nodes.record_at(
                NodeId::new(&format!("n{i}")).unwrap(),
                "etag".into(),
                now,
                OffsetDateTime::UNIX_EPOCH,
            );
        }
        assert_eq!(nodes.active_at(now).len(), MAX_NODES);
    }
}
