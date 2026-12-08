//! Media instance identity, routing and container path ownership.
use crate::ServerKind;
use vane_core::{
    entity::{InvariantError, UpstreamUrl},
    ids::MediaServerId,
    path,
    secret::SecretString,
};
fn fail(message: impl Into<String>) -> InvariantError {
    InvariantError(message.into())
}
fn check_name(field: &str, name: &str, max: usize) -> Result<(), InvariantError> {
    if name.trim().is_empty()
        || name.trim().chars().count() > max
        || name.chars().any(char::is_control)
    {
        return Err(fail(format!(
            "{field} must contain 1..={max} printable characters"
        )));
    }
    Ok(())
}
/// One `media_servers.path_prefix_map` entry: how a path as seen *inside the
/// media-server container* maps onto the host path Vane writes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathPrefixMapping {
    container: String,
    host: String,
}

impl PathPrefixMapping {
    /// Both sides must be absolute, normalised paths.
    pub fn new(container: &str, host: &str) -> Result<Self, InvariantError> {
        let c = path::normalize_local_root(container).map_err(|_| {
            fail(format!(
                "path_prefix_map.container {container:?} must be an absolute path"
            ))
        })?;
        let h = path::normalize_local_root(host).map_err(|_| {
            fail(format!(
                "path_prefix_map.host {host:?} must be an absolute path"
            ))
        })?;
        Ok(Self {
            container: c.as_str().to_owned(),
            host: h.as_str().to_owned(),
        })
    }

    /// Prefix as seen inside the container.
    #[must_use]
    pub fn container(&self) -> &str {
        &self.container
    }

    /// Prefix as seen on the host.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }
}

/// An Emby / Jellyfin instance (`media_servers`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaServer {
    id: MediaServerId,
    name: String,
    server_kind: ServerKind,
    upstream_url: UpstreamUrl,
    api_key: SecretString,
    route_host: Option<Box<str>>,
    resolver_host: Option<String>,
    resolver_allow_cidrs: Vec<vane_core::isolation::ResolverCidr>,
    listen_port: Option<u16>,
    path_prefix_map: Vec<PathPrefixMapping>,
    enabled: bool,
}

/// Everything needed to rebuild a [`MediaServer`] from a database row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaServerParams {
    /// Primary key.
    pub id: MediaServerId,
    /// Name.
    pub name: String,
    /// Emby or Jellyfin.
    pub server_kind: ServerKind,
    /// Upstream root URL.
    pub upstream_url: UpstreamUrl,
    /// Admin API key (background refresh only).
    pub api_key: SecretString,
    /// Exact `Host` match (lower-case) — optional.
    pub route_host: Option<String>,
    /// Internal resolver host without a port.
    pub resolver_host: Option<String>,
    /// Trusted source CIDRs for the internal resolver.
    pub resolver_allow_cidrs: Vec<vane_core::isolation::ResolverCidr>,
    /// Dedicated listen port — optional.
    pub listen_port: Option<u16>,
    /// Container→host path prefixes.
    pub path_prefix_map: Vec<PathPrefixMapping>,
    /// Whether the instance is served.
    pub enabled: bool,
}

impl MediaServer {
    /// Register an instance; at least one of `route_host` / `listen_port` is required.
    pub fn register(
        name: &str,
        server_kind: ServerKind,
        upstream_url: UpstreamUrl,
        api_key: SecretString,
        route_host: Option<&str>,
        listen_port: Option<u16>,
        path_prefix_map: Vec<PathPrefixMapping>,
    ) -> Result<Self, InvariantError> {
        Self::rehydrate(MediaServerParams {
            id: MediaServerId::generate(),
            name: name.to_owned(),
            server_kind,
            upstream_url,
            api_key,
            route_host: route_host.map(str::to_owned),
            resolver_host: None,
            resolver_allow_cidrs: Vec::new(),
            listen_port,
            path_prefix_map,
            enabled: true,
        })
    }

    /// Rebuild from stored values, enforcing every invariant.
    pub fn rehydrate(p: MediaServerParams) -> Result<Self, InvariantError> {
        check_name("media server name", &p.name, 128)?;
        if p.api_key.is_empty() {
            return Err(fail("media server api_key must not be empty"));
        }
        let route_host = match p
            .route_host
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
        {
            None => None,
            Some(h) => Some(validate_route_host(h)?),
        };
        if p.listen_port == Some(0) {
            return Err(fail("listen_port must be 1..=65535"));
        }
        if route_host.is_none() && p.listen_port.is_none() {
            return Err(fail(
                "media server needs at least one of route_host or listen_port",
            ));
        }
        Ok(Self {
            id: p.id,
            name: p.name.trim().to_owned(),
            server_kind: p.server_kind,
            upstream_url: p.upstream_url,
            api_key: p.api_key,
            route_host,
            resolver_host: vane_core::isolation::resolver_host(p.resolver_host.as_deref())?,
            resolver_allow_cidrs: p.resolver_allow_cidrs,
            listen_port: p.listen_port,
            path_prefix_map: p.path_prefix_map,
            enabled: p.enabled,
        })
    }

    /// Primary key.
    #[must_use]
    pub fn id(&self) -> MediaServerId {
        self.id
    }
    /// Name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Emby or Jellyfin.
    #[must_use]
    pub fn server_kind(&self) -> ServerKind {
        self.server_kind
    }
    /// Upstream root.
    #[must_use]
    pub fn upstream_url(&self) -> &UpstreamUrl {
        &self.upstream_url
    }
    /// Admin API key.
    #[must_use]
    pub fn api_key(&self) -> &SecretString {
        &self.api_key
    }
    /// Normalised lower-case `Host` to match, if any.
    #[must_use]
    pub fn route_host(&self) -> Option<&str> {
        self.route_host.as_deref()
    }
    /// Normalized internal resolver host.
    #[must_use]
    pub fn resolver_host(&self) -> Option<&str> {
        self.resolver_host.as_deref()
    }
    /// Validated internal source networks.
    #[must_use]
    pub fn resolver_allow_cidrs(&self) -> &[vane_core::isolation::ResolverCidr] {
        &self.resolver_allow_cidrs
    }
    /// Dedicated listen port, if any.
    #[must_use]
    pub fn listen_port(&self) -> Option<u16> {
        self.listen_port
    }
    /// Container→host path prefixes.
    #[must_use]
    pub fn path_prefix_map(&self) -> &[PathPrefixMapping] {
        &self.path_prefix_map
    }
    /// Whether the instance is enabled.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Map an `Item.Path` reported by this server onto a host path using the
    /// longest matching `path_prefix_map` entry. Returns `None` when no mapping
    /// applies (the server already sees host paths).
    #[must_use]
    pub fn map_item_path_to_host(&self, item_path: &str) -> Option<String> {
        let under = |prefix: &str| -> bool {
            let p = prefix.trim_end_matches('/');
            p.is_empty() && item_path.starts_with('/')
                || item_path == p
                || item_path
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let best = self
            .path_prefix_map
            .iter()
            .filter(|m| under(&m.container))
            .max_by_key(|m| m.container.len())?;
        let rest = item_path
            .strip_prefix(best.container.trim_end_matches('/'))
            .unwrap_or("");
        Some(format!("{}{}", best.host.trim_end_matches('/'), rest))
    }
}

fn validate_route_host(h: &str) -> Result<Box<str>, InvariantError> {
    let lower = h.to_ascii_lowercase();
    let ok = !lower.is_empty()
        && lower.len() <= 253
        && !lower.contains('/')
        && lower.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || b == b'.'
                || b == b'-'
                || b == b':'
                || b == b'['
                || b == b']'
        });
    if ok {
        Ok(lower.into_boxed_str())
    } else {
        Err(fail(format!(
            "route_host {h:?} must be a lower-case host name (optionally with :port)"
        )))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    fn server(route: Option<&str>, port: Option<u16>) -> Result<MediaServer, InvariantError> {
        MediaServer::register(
            "emby",
            ServerKind::Emby,
            UpstreamUrl::new("http://emby:8096").unwrap(),
            SecretString::new("k"),
            route,
            port,
            vec![],
        )
    }

    #[test]
    fn media_server_requires_route_or_port_and_normalises_host() {
        assert!(server(None, None).is_err());
        let s = server(Some("Media.Example.COM"), None).unwrap();
        assert_eq!(s.route_host(), Some("media.example.com"));
        assert!(server(Some("bad host"), None).is_err());
        assert!(server(Some("host/path"), None).is_err());
        assert!(server(None, Some(0)).is_err());
        assert!(server(None, Some(8098)).is_ok());
        assert!(UpstreamUrl::new("emby:8096").is_err());
        assert!(
            MediaServer::register(
                "x",
                ServerKind::Jellyfin,
                UpstreamUrl::new("http://j:8096").unwrap(),
                SecretString::default(),
                Some("h"),
                None,
                vec![]
            )
            .is_err()
        );
    }

    #[test]
    fn path_prefix_mapping_picks_longest_match() {
        let map = vec![
            PathPrefixMapping::new("/media", "/volume1/media").unwrap(),
            PathPrefixMapping::new("/media/movies", "/volume2/movies").unwrap(),
        ];
        let s = MediaServer::register(
            "emby",
            ServerKind::Emby,
            UpstreamUrl::new("http://e:8096").unwrap(),
            SecretString::new("k"),
            Some("e"),
            None,
            map,
        )
        .unwrap();
        assert_eq!(
            s.map_item_path_to_host("/media/movies/x/y.strm").as_deref(),
            Some("/volume2/movies/x/y.strm")
        );
        assert_eq!(
            s.map_item_path_to_host("/media/tv/a.strm").as_deref(),
            Some("/volume1/media/tv/a.strm")
        );
        assert_eq!(s.map_item_path_to_host("/media-sibling/a.strm"), None);
        assert!(PathPrefixMapping::new("relative", "/x").is_err());
        let root_map = MediaServer::register(
            "root",
            ServerKind::Emby,
            UpstreamUrl::new("http://e:8096").unwrap(),
            SecretString::new("k"),
            Some("r"),
            None,
            vec![PathPrefixMapping::new("/", "/").unwrap()],
        )
        .unwrap();
        assert_eq!(
            root_map.map_item_path_to_host("/media/x.strm").as_deref(),
            Some("/media/x.strm")
        );
        assert_eq!(root_map.map_item_path_to_host("/").as_deref(), Some("/"));
    }
}
