//! Controlled process identity for metrics and authenticated heartbeats.
use serde::{Deserialize, Deserializer, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct NodeId(Box<str>);
#[derive(Debug, thiserror::Error)]
#[error("node_id must match ^[A-Za-z0-9._-]{{1,64}}$")]
pub struct NodeIdError;
impl NodeId {
    pub fn new(raw: &str) -> Result<Self, NodeIdError> {
        if raw.is_empty()
            || raw.len() > 64
            || !raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(NodeIdError);
        }
        Ok(Self(raw.into()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn for_role(role: NodeRole) -> Self {
        Self(
            match role {
                NodeRole::All => "vane-all",
                NodeRole::Core => "vane-core",
                NodeRole::Proxy => "vane-proxy",
            }
            .into(),
        )
    }
}
impl<'de> Deserialize<'de> for NodeId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

/// A durable node identity with an explicit, bounded media-instance scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProxyGrant {
    node_id: NodeId,
    enabled: bool,
    generation: i64,
    server_ids: Vec<uuid::Uuid>,
}
#[derive(Debug, thiserror::Error)]
#[error("invalid proxy grant scope or generation")]
pub struct ProxyGrantError;
impl ProxyGrant {
    pub fn new(
        node_id: NodeId,
        enabled: bool,
        generation: i64,
        mut server_ids: Vec<uuid::Uuid>,
    ) -> Result<Self, ProxyGrantError> {
        server_ids.sort();
        if generation < 1
            || server_ids.len() > 256
            || server_ids.iter().any(uuid::Uuid::is_nil)
            || server_ids.windows(2).any(|pair| pair[0] == pair[1])
        {
            return Err(ProxyGrantError);
        }
        Ok(Self {
            node_id,
            enabled,
            generation,
            server_ids,
        })
    }
    pub fn node_id(&self) -> &NodeId {
        &self.node_id
    }
    pub fn generation(&self) -> i64 {
        self.generation
    }
    pub fn allows(&self, server: uuid::Uuid) -> bool {
        self.enabled && self.server_ids.binary_search(&server).is_ok()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeRole {
    All,
    Core,
    Proxy,
}
impl NodeRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Core => "core",
            Self::Proxy => "proxy",
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proxy_scope_requires_distinct_instances_and_a_positive_generation() {
        let node = NodeId::new("edge-a").unwrap();
        let instance = uuid::Uuid::now_v7();
        assert!(ProxyGrant::new(node.clone(), true, 0, vec![instance]).is_err());
        assert!(ProxyGrant::new(node.clone(), true, 1, vec![uuid::Uuid::nil()]).is_err());
        assert!(ProxyGrant::new(node.clone(), true, 1, vec![instance, instance]).is_err());
        let grant = ProxyGrant::new(node.clone(), true, 1, vec![instance]).unwrap();
        assert!(grant.allows(instance));
        assert!(!grant.allows(uuid::Uuid::now_v7()));
        assert!(
            !ProxyGrant::new(node, false, 2, vec![instance])
                .unwrap()
                .allows(instance)
        );
    }
    #[test]
    fn identities_are_bounded_and_cannot_inject_metric_labels() {
        for s in ["node-1", "host.local", "EDGE_2", "x"] {
            assert_eq!(NodeId::new(s).unwrap().as_str(), s);
        }
        assert!(NodeId::new(&"x".repeat(64)).is_ok());
        for s in [
            "",
            "node 1",
            "node/ip",
            "x\"}\nsecret",
            "中文",
            &"x".repeat(65),
        ] {
            assert!(NodeId::new(s).is_err());
            assert!(serde_json::from_str::<NodeId>(&serde_json::to_string(s).unwrap()).is_err());
        }
        for role in [NodeRole::All, NodeRole::Core, NodeRole::Proxy] {
            assert!(NodeId::new(NodeId::for_role(role).as_str()).is_ok());
        }
    }
}
