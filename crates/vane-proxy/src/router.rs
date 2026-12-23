//! Multi-instance routing table (architecture.md §3.1–§3.2).
//!
//! `Host` exact match → same-port explicit fallback (`route_host IS NULL`
//! instance bound to the port the request arrived on) → default deny. The
//! table lives behind `ArcSwap` so Admin API writes take effect without a restart.
use vane_media::{PathPrefixMapping, ServerKind};

use std::{collections::HashSet, sync::Arc};

use vane_core::{
    entity::UpstreamUrl,
    ids::{MediaServerId, TaskId},
};

/// Client route and optional diagnostic mappings for one media server.
#[derive(Clone)]
pub struct MediaServerRoute {
    pub id: MediaServerId,
    pub kind: ServerKind,
    pub upstream: UpstreamUrl,
    /// Lower-case `Host` to match exactly, if any.
    pub route_host: Option<String>,
    /// Dedicated listen port, if any.
    pub listen_port: Option<u16>,
    /// `task_media_servers` bindings for usage reporting only.
    pub bound_tasks: Arc<HashSet<TaskId>>,
    /// Container → host path prefixes.
    pub path_prefix_map: Arc<[PathPrefixMapping]>,
}

impl std::fmt::Debug for MediaServerRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaServerRoute")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("upstream", &self.upstream)
            .field("route_host", &self.route_host)
            .field("listen_port", &self.listen_port)
            .field("bound_tasks", &self.bound_tasks.len())
            .finish()
    }
}

impl MediaServerRoute {
    /// The client authorization cache is independent of sync bindings.
    pub fn cache_namespace(&self) -> [u8; 32] {
        *blake3::hash(
            format!(
                "{:?}",
                (
                    &self.upstream,
                    self.kind,
                    &self.route_host,
                    self.listen_port,
                )
            )
            .as_bytes(),
        )
        .as_bytes()
    }
    /// Map an upstream `Item.Path` (container view) onto the host view using
    /// the longest matching `path_prefix_map` entry; `None` when none applies.
    #[must_use]
    pub fn map_item_path_to_host(&self, item_path: &str) -> Option<String> {
        let under = |prefix: &str| -> bool {
            let p = prefix.trim_end_matches('/');
            (p.is_empty() && item_path.starts_with('/'))
                || item_path == p
                || item_path
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let best = self
            .path_prefix_map
            .iter()
            .filter(|m| under(m.container()))
            .max_by_key(|m| m.container().len())?;
        let rest = item_path
            .strip_prefix(best.container().trim_end_matches('/'))
            .unwrap_or("");
        let host = best.host().trim_end_matches('/');
        Some(if host.is_empty() && rest.is_empty() {
            "/".to_owned()
        } else {
            format!("{host}{rest}")
        })
    }
}

/// Immutable routing table.
#[derive(Debug, Default)]
pub struct ServerTable {
    servers: Arc<[Arc<MediaServerRoute>]>,
}

impl ServerTable {
    /// Build from routes.
    #[must_use]
    pub fn new(servers: Vec<MediaServerRoute>) -> Self {
        Self {
            servers: servers.into_iter().map(Arc::new).collect::<Vec<_>>().into(),
        }
    }

    /// Routes in table order.
    #[must_use]
    pub fn servers(&self) -> &[Arc<MediaServerRoute>] {
        &self.servers
    }

    /// Route by `Host` and the local port the request arrived on:
    /// exact (case-insensitive, port-stripped) `Host` match first, then the
    /// port-bound instance without a `route_host`, else `None` (default deny).
    pub fn route(
        &self,
        host: Option<&str>,
        local_port: Option<u16>,
    ) -> Option<Arc<MediaServerRoute>> {
        let raw = host.map(str::trim).filter(|h| !h.is_empty());
        let port = local_port.or_else(|| raw.and_then(host_port));
        if let Some(raw) = raw {
            let norm = normalize_host(raw);
            if let Some(s) = self
                .servers
                .iter()
                .find(|s| s.route_host.as_deref() == Some(norm.as_str()))
            {
                return Some(s.clone());
            }
        }
        let port = port?;
        self.servers
            .iter()
            .find(|s| s.route_host.is_none() && s.listen_port == Some(port))
            .cloned()
    }
}

/// Lower-case and strip a `:port` suffix (IPv6 `[...]` aware).
fn normalize_host(host: &str) -> String {
    let h = host.to_ascii_lowercase();
    if h.starts_with('[') {
        // IPv6 literal: keep the bracketed address, drop any port.
        return h
            .split_once(']')
            .map_or(h.clone(), |(ip, _)| format!("{ip}]"));
    }
    match h.rsplit_once(':') {
        Some((host, _)) => host.to_owned(),
        None => h,
    }
}

fn host_port(host: &str) -> Option<u16> {
    if let Some(rest) = host.strip_prefix('[') {
        let (_, tail) = rest.split_once(']')?;
        return tail.trim_start_matches(':').parse().ok();
    }
    host.rsplit_once(':').and_then(|(_, p)| p.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(id: u8, host: Option<&str>, port: Option<u16>) -> MediaServerRoute {
        MediaServerRoute {
            id: MediaServerId::from_uuid(uuid::Uuid::from_u128(u128::from(id))),
            kind: ServerKind::Emby,
            upstream: UpstreamUrl::new("http://upstream").unwrap(),
            route_host: host.map(|h| h.to_ascii_lowercase()),
            listen_port: port,
            bound_tasks: Arc::new(HashSet::new()),
            path_prefix_map: Arc::from(vec![]),
        }
    }

    #[test]
    fn host_exact_then_port_fallback_then_deny() {
        let a = route(1, Some("media.example.com"), Some(8097));
        let b = route(2, None, Some(8097));
        let c = route(3, None, Some(8098));
        let t = ServerTable::new(vec![a.clone(), b.clone(), c.clone()]);
        assert_eq!(t.route(Some("Media.Example.COM"), None).unwrap().id, a.id);
        assert_eq!(
            t.route(Some("media.example.com:8097"), None).unwrap().id,
            a.id
        );
        assert_eq!(
            t.route(Some("other.example.com"), Some(8097)).unwrap().id,
            b.id,
            "same-port fallback"
        );
        assert_eq!(
            t.route(Some("other.example.com:8098"), None).unwrap().id,
            c.id,
            "port taken from Host when local port unknown"
        );
        assert_eq!(
            t.route(None, Some(8098)).unwrap().id,
            c.id,
            "no Host but known port still routes"
        );
        assert!(
            t.route(Some("other.example.com"), Some(9999)).is_none(),
            "default deny"
        );
        assert!(
            t.route(Some("other.example.com"), None).is_none(),
            "no port information → deny"
        );
        assert_eq!(t.route(Some("[::1]:8098"), None).unwrap().id, c.id);
    }

    #[test]
    fn path_prefix_mapping_uses_longest_match() {
        let mut s = route(1, Some("h"), None);
        s.path_prefix_map = Arc::from(vec![
            PathPrefixMapping::new("/media", "/volume1/media").unwrap(),
            PathPrefixMapping::new("/media/movies", "/volume2/movies").unwrap(),
        ]);
        assert_eq!(
            s.map_item_path_to_host("/media/movies/a.strm").as_deref(),
            Some("/volume2/movies/a.strm")
        );
        assert_eq!(
            s.map_item_path_to_host("/media/tv/a.strm").as_deref(),
            Some("/volume1/media/tv/a.strm")
        );
        assert_eq!(s.map_item_path_to_host("/elsewhere/a.strm"), None);
    }
}
