#![cfg(test)]
#![allow(dead_code)]
//! Shared fixtures for the proxy integration tests (test-only: helpers may unwrap).

use vane_media::{PathPrefixMapping, ServerKind};

use std::{collections::HashSet, net::IpAddr, sync::Arc};

use async_trait::async_trait;
use vane_core::{
    entity::UpstreamUrl,
    enums::{DriverKind, QuotaClass},
    ids::{MediaServerId, PlayKey, TaskId},
    path::LocalRoot,
};
use vane_proxy::{
    LinkResolver, MediaServerRoute, ProxyConfig, ProxyState, ResolveError, ResolveRequest,
    ResolvedLink,
};

/// What the resolver was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub driver: DriverKind,
    pub play_key: String,
    pub allowed: Option<HashSet<TaskId>>,
    pub ua: String,
    pub client_ip: Option<IpAddr>,
    /// Quota class hint carried in the request (§5.3).
    pub class: QuotaClass,
}

/// Records every call and answers per play key.
pub struct RecordingResolver {
    pub calls: tokio::sync::Mutex<Vec<Recorded>>,
    pub replies: std::sync::Mutex<Vec<(String, std::result::Result<ResolvedLink, ResolveError>)>>,
}

impl RecordingResolver {
    pub fn new() -> Self {
        Self {
            calls: tokio::sync::Mutex::new(Vec::new()),
            replies: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Reply to `play_key` with a redirect to this location.
    pub fn link(&self, play_key: &str, location: &str) {
        self.replies.lock().unwrap().push((
            play_key.to_owned(),
            Ok(ResolvedLink {
                location: location.to_owned(),
                expires_at: None,
            }),
        ));
    }

    /// Reply to `play_key` with an error.
    pub fn fail(&self, play_key: &str, err: ResolveError) {
        self.replies
            .lock()
            .unwrap()
            .push((play_key.to_owned(), Err(err)));
    }

    pub async fn calls(&self) -> Vec<Recorded> {
        self.calls.lock().await.clone()
    }
}

#[async_trait]
impl LinkResolver for RecordingResolver {
    async fn resolve(&self, req: ResolveRequest<'_>) -> Result<ResolvedLink, ResolveError> {
        self.calls.lock().await.push(Recorded {
            driver: req.driver,
            play_key: req.play_key.as_str().to_owned(),
            allowed: req.allowed_tasks.cloned(),
            ua: req.user_agent.to_owned(),
            client_ip: req.client_ip,
            class: req.class,
        });
        let replies = self.replies.lock().unwrap();
        replies
            .iter()
            .find(|(k, _)| k == req.play_key.as_str())
            .map_or_else(|| Err(ResolveError::NotFound), |(_, r)| r.clone())
    }
}

pub const BASE: &str = "http://vane.lan:19798";

pub fn config() -> ProxyConfig {
    ProxyConfig {
        internal_bases: vec![vane_core::strm::InternalBase::new(BASE).unwrap()],
        ..ProxyConfig::default()
    }
}

pub fn state(
    cfg: ProxyConfig,
    servers: Vec<MediaServerRoute>,
    resolver: Arc<RecordingResolver>,
) -> Arc<ProxyState> {
    Arc::new(
        ProxyState::new(cfg, vane_proxy::ServerTable::new(servers), resolver)
            .expect("upstream client must build"),
    )
}

pub struct ServerSpec {
    pub host: Option<&'static str>,
    pub port: Option<u16>,
    pub upstream: String,
    /// Task scope (`task_media_servers`).
    pub scope: Vec<TaskId>,
    /// Every task root the proxy may use for inference.
    pub roots: Vec<(TaskId, &'static str)>,
    pub prefixes: Vec<(&'static str, &'static str)>,
}

pub fn root(raw: &str) -> LocalRoot {
    vane_core::path::normalize_local_root(raw).unwrap()
}

pub fn server(id: u8, spec: ServerSpec) -> MediaServerRoute {
    server_with_kind(id, spec, ServerKind::Emby)
}

/// Same as [`server`] with an explicit dialect (Emby vs Jellyfin oracle path).
pub fn server_with_kind(id: u8, spec: ServerSpec, kind: ServerKind) -> MediaServerRoute {
    MediaServerRoute {
        id: MediaServerId::from_uuid(uuid::Uuid::from_u128(u128::from(id))),
        kind,
        upstream: UpstreamUrl::new(&spec.upstream).unwrap(),
        route_host: spec.host.map(str::to_owned),
        resolver_host: None,
        resolver_allow_cidrs: Arc::from([]),
        listen_port: spec.port,
        allowed_tasks: Arc::new(spec.scope.into_iter().collect()),
        task_roots: Arc::from(
            spec.roots
                .iter()
                .map(|(t, r)| (*t, root(r)))
                .collect::<Vec<_>>(),
        ),
        path_prefix_map: Arc::from(
            spec.prefixes
                .iter()
                .map(|(c, h)| PathPrefixMapping::new(c, h).unwrap())
                .collect::<Vec<_>>(),
        ),
    }
}

pub fn play(key: &str) -> PlayKey {
    PlayKey::new(key).unwrap()
}

/// Request builder that injects the connection info the server layer normally
/// adds. The peer port is deliberately an ephemeral one: nothing may derive the
/// listening port from it (`proxy_router(listen_port)` carries that instead).
pub fn request(method: axum::http::Method, uri: &str) -> axum::extract::Request {
    let mut req = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    req.extensions_mut().insert(axum::extract::ConnectInfo(
        "127.0.0.1:54321".parse::<std::net::SocketAddr>().unwrap(),
    ));
    req
}

pub struct EmbySessionResponder {
    pub user_id: Option<String>,
}

impl wiremock::Respond for EmbySessionResponder {
    fn respond(&self, req: &wiremock::Request) -> wiremock::ResponseTemplate {
        let device_id = req
            .url
            .query_pairs()
            .find_map(|(k, v)| (k == "DeviceId").then(|| v.into_owned()));
        wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([{
            "DeviceId": device_id,
            "UserId": self.user_id,
        }]))
    }
}

pub async fn mount_emby_session(up: &wiremock::MockServer, user_id: Option<&str>) {
    use wiremock::{
        Mock,
        matchers::{method, path},
    };
    Mock::given(method("GET"))
        .and(path("/emby/Sessions"))
        .respond_with(EmbySessionResponder {
            user_id: user_id.map(str::to_owned),
        })
        .mount(up)
        .await;
}

pub async fn mount_policy(up: &wiremock::MockServer) {
    use wiremock::{
        Mock, ResponseTemplate,
        matchers::{method, path},
    };
    let user = serde_json::json!({"Id":"actual-user","Policy":{
        "IsDisabled":false,"EnableMediaPlayback":true,"EnableContentDownloading":true
    }});
    mount_emby_session(up, Some("actual-user")).await;
    for endpoint in ["/emby/Users/actual-user", "/Users/Me"] {
        Mock::given(method("GET"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(&user))
            .mount(up)
            .await;
    }
}
