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
