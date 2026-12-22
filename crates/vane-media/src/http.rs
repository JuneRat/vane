//! HTTP adapter for background media work. Shared global and per-server admission.
use crate::{
    MediaServer, ServerKind,
    control::{ControlError, MediaControl, MediaPermit, VideoQuery, valid_library_id},
    metadata::Page,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use time::OffsetDateTime;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use vane_core::ids::MediaServerId;

pub struct MediaClient {
    client: reqwest::Client,
    owner: Arc<()>,
    global: Arc<Semaphore>,
    servers: Mutex<HashMap<MediaServerId, Weak<Semaphore>>>,
}
impl MediaClient {
    pub fn new() -> Result<Self, ControlError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ControlError::Transport)?;
        Ok(Self {
            client,
            owner: Arc::new(()),
            global: Arc::new(Semaphore::new(4)),
            servers: Mutex::new(HashMap::new()),
        })
    }
    async fn permits(
        &self,
        id: MediaServerId,
    ) -> Result<(OwnedSemaphorePermit, OwnedSemaphorePermit), ControlError> {
        let server = {
            let mut servers = self.servers.lock().unwrap_or_else(|e| e.into_inner());
            servers.retain(|_, gate| gate.strong_count() > 0);
            if let Some(gate) = servers.get(&id).and_then(Weak::upgrade) {
                gate
            } else {
                let gate = Arc::new(Semaphore::new(1));
                servers.insert(id, Arc::downgrade(&gate));
                gate
            }
        };
        // Server waiters do not consume global slots needed by other instances.
        let server = server
            .acquire_owned()
            .await
            .map_err(|_| ControlError::Transport)?;
        let global = self
            .global
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| ControlError::Transport)?;
        Ok((server, global))
    }
    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value, ControlError> {
        let mut response = request.send().await.map_err(|_| ControlError::Transport)?;
        if !response.status().is_success() {
            return Err(ControlError::Http(response.status().as_u16()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| ControlError::Transport)?
        {
            if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(ControlError::Protocol);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| ControlError::Protocol)
    }
}
/// Build the dialect-appropriate authentication header `(name, value)` for
/// requests to a media server:
/// - **Jellyfin**: `Authorization: MediaBrowser Token="<token>"` (required by
///   Jellyfin 12.0+, where legacy `X-Emby-Token` is disabled by default, and
///   accepted by Jellyfin 10.10.x).
/// - **Emby**: `X-Emby-Token: <token>`.
///
/// Returns `None` if `token` is empty or contains bytes that cannot safely
/// appear in the resulting HTTP header value (control characters, non-ASCII, or
/// for Jellyfin's quoted `Token="..."` parameter: `"`, `\`, `,`, or whitespace).
#[must_use]
pub fn auth_header(kind: ServerKind, token: &str) -> Option<(&'static str, String)> {
    if token.is_empty() {
        return None;
    }
    match kind {
        ServerKind::Emby => {
            if token.bytes().any(|b| !(0x20..0x7f).contains(&b)) {
                return None;
            }
            Some(("X-Emby-Token", token.to_owned()))
        }
        ServerKind::Jellyfin => {
            if token
                .bytes()
                .any(|b| !(0x21..0x7f).contains(&b) || matches!(b, b'"' | b'\\' | b','))
            {
                return None;
            }
            Some(("Authorization", format!("MediaBrowser Token=\"{token}\"")))
        }
    }
}
fn with_auth(
    request: reqwest::RequestBuilder,
    server: &MediaServer,
) -> Result<reqwest::RequestBuilder, ControlError> {
    let (name, value) = auth_header(server.server_kind(), server.api_key().expose())
        .ok_or(ControlError::InvalidRequest)?;
    Ok(request.header(name, value))
}
fn endpoint(server: &MediaServer, path: &str) -> String {
    format!(
        "{}{}{path}",
        server.upstream_url().as_str(),
        if server.server_kind() == ServerKind::Emby {
            "/emby"
        } else {
            ""
        }
    )
}
pub fn refresh_path(kind: ServerKind, library: Option<&str>) -> String {
    let prefix = if kind == ServerKind::Emby {
        "/emby"
    } else {
        ""
    };
    match library.filter(|id| !id.is_empty()) {
        Some(id) if kind == ServerKind::Jellyfin => format!(
            "/Items/{id}/Refresh?metadataRefreshMode=Default&imageRefreshMode=Default&replaceAllMetadata=false&replaceAllImages=false&regenerateTrickplay=false"
        ),
        Some(id) => format!("{prefix}/Items/{id}/Refresh?Recursive=true"),
        None => format!("{prefix}/Library/Refresh"),
    }
}
#[async_trait]
impl MediaControl for MediaClient {
    async fn admit(&self, server: MediaServerId) -> Result<MediaPermit, ControlError> {
        Ok(MediaPermit::new(
            server,
            &self.owner,
            self.permits(server).await?,
        ))
    }
    async fn videos(
        &self,
        permit: &MediaPermit,
        server: &MediaServer,
        query: &VideoQuery,
    ) -> Result<Page, ControlError> {
        if !permit.matches(server.id(), &self.owner) {
            return Err(ControlError::InvalidRequest);
        }
        let mut fields = vec![
            ("Recursive", "true".to_owned()),
            ("Fields", "Path,MediaSources,MediaStreams".into()),
            ("MediaTypes", "Video".into()),
            ("Limit", query.limit().to_string()),
            ("StartIndex", query.offset().to_string()),
            ("SortBy", "SortName".into()),
            ("SortOrder", "Ascending".into()),
        ];
        if let Some(id) = query.library() {
            fields.push(("ParentId", id.into()));
        }
        let request = with_auth(self.client.get(endpoint(server, "/Items")), server)?;
        let value = self.json(request.query(&fields)).await?;
        Page::parse(value, usize::from(query.limit()))
    }
    async fn item(
        &self,
        permit: &MediaPermit,
        server: &MediaServer,
        item: &str,
    ) -> Result<Page, ControlError> {
        if !permit.matches(server.id(), &self.owner) || !valid_library_id(item) {
            return Err(ControlError::InvalidRequest);
        }
        let request = with_auth(self.client.get(endpoint(server, "/Items")), server)?;
        let value = self
            .json(request.query(&[("Ids", item), ("Fields", "Path,MediaSources,MediaStreams")]))
            .await?;
        let page = Page::parse(value, 1)?;
        if page.items().iter().any(|fact| fact.id() != item) {
            return Err(ControlError::Protocol);
        }
        Ok(page)
    }
    async fn probe(
        &self,
        permit: &MediaPermit,
        server: &MediaServer,
        item: &str,
        source: &str,
    ) -> Result<(), ControlError> {
        if !permit.matches(server.id(), &self.owner)
            || !valid_library_id(item)
            || !valid_library_id(source)
        {
            return Err(ControlError::InvalidRequest);
        }
        let request = with_auth(
            self.client
                .post(endpoint(server, &format!("/Items/{item}/PlaybackInfo"))),
            server,
        )?;
        self.json(request.json(&json!({"MediaSourceId":source})))
            .await?;
        Ok(())
    }
    async fn refresh(
        &self,
        permit: &MediaPermit,
        server: &MediaServer,
        library: Option<&str>,
    ) -> Result<OffsetDateTime, ControlError> {
        if !permit.matches(server.id(), &self.owner)
            || library.is_some_and(|id| !valid_library_id(id))
        {
            return Err(ControlError::InvalidRequest);
        }
        let path = refresh_path(server.server_kind(), library);
        let before = OffsetDateTime::now_utc();
        let response = with_auth(
            self.client
                .post(format!(
                    "{}{}",
                    server.upstream_url().as_str().trim_end_matches('/'),
                    path
                ))
                .timeout(Duration::from_secs(15)),
            server,
        )?
        .send()
        .await
        .map_err(|_| ControlError::Transport)?;
        if !response.status().is_success() {
            return Err(ControlError::Http(response.status().as_u16()));
        }
        Ok(before)
    }
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
