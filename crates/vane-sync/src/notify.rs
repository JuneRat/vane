//! Debounced media-server library refresh (architecture.md §6.6).
//!
//! After a run reaches a terminal state the task id is handed to
//! [`Debouncer`]; once the configured delay (30–60 s) has elapsed without
//! another run, every `task_media_servers`-bound instance is asked to refresh
//! using **its own admin API key** — the only place that key is ever used.
//! Emby (`/emby/...`) and Jellyfin (`/...`, no `/emby` prefix) dialects are
//! both served.

use std::{collections::HashSet, sync::Arc, time::Duration};

use async_trait::async_trait;
use tokio::sync::mpsc;
#[allow(unused_imports)]
use vane_core::ids::MediaServerId as _MediaServerId;
use vane_core::{
    crypto::MasterKey,
    enums::ServerKind,
    ids::{MediaServerId, TaskId},
};
use vane_db::repos::media_servers;

use crate::{SyncError, error::Result};

/// Asks the media servers bound to a task to refresh their libraries.
#[async_trait]
pub trait RefreshNotifier: Send + Sync {
    /// Refresh every bound server (per library when bound with one).
    async fn refresh(&self, task_id: TaskId);
}

/// Debounced scheduler: every [`Debouncer::schedule`] restarts the timer; the
/// notifier runs once after `delay` of quiet. Runs on its own tokio task.
pub struct Debouncer {
    tx: mpsc::UnboundedSender<TaskId>,
    handle: tokio::task::JoinHandle<()>,
}

impl Debouncer {
    /// Spawn the background task.
    pub fn new(delay: Duration, notifier: Arc<dyn RefreshNotifier>) -> Arc<Self> {
        let (tx, mut rx) = mpsc::unbounded_channel::<TaskId>();
        let handle = tokio::spawn(async move {
            let mut pending: HashSet<TaskId> = HashSet::new();
            let mut deadline: Option<tokio::time::Instant> = None;
            loop {
                if let Some(d) = deadline {
                    tokio::select! {
                        Some(id) = rx.recv() => {
                            pending.insert(id);
                            deadline = Some(tokio::time::Instant::now() + delay);
                        }
                        _ = tokio::time::sleep_until(d) => {
                            for id in pending.drain() {
                                notifier.refresh(id).await;
                            }
                            deadline = None;
                        }
                    }
                } else {
                    match rx.recv().await {
                        Some(id) => {
                            pending.insert(id);
                            deadline = Some(tokio::time::Instant::now() + delay);
                        }
                        None => break,
                    }
                }
            }
        });
        Arc::new(Self { tx, handle })
    }

    /// Schedule (or re-arm) a refresh for `task_id`.
    pub fn schedule(&self, task_id: TaskId) {
        let _ = self.tx.send(task_id);
    }

    /// Stop the background task (shutdown); pending refreshes are dropped.
    pub fn shutdown(&self) {
        self.handle.abort();
    }
}

/// `reqwest` notifier: decrypts each server's admin key with the running
/// master key and posts the refresh request. Never raises; failures are logged
/// (a missed refresh is re-triggered by the next run).
pub struct HttpLibraryNotifier {
    /// Database.
    pub pool: sqlx::PgPool,
    /// Master key for `media_servers.api_key_enc`.
    pub key: Arc<MasterKey>,
    client: reqwest::Client,
}

impl HttpLibraryNotifier {
    /// Build with rustls, no redirects and a 15 s timeout.
    pub fn new(pool: sqlx::PgPool, key: Arc<MasterKey>) -> Result<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| SyncError::Credentials(format!("building HTTP client: {e}")))?;
        Ok(Self { pool, key, client })
    }

    /// Request path for a server dialect / optional library binding.
    #[must_use]
    pub fn refresh_path(kind: ServerKind, library_id: Option<&str>) -> String {
        let prefix = match kind {
            ServerKind::Emby => "/emby",
            ServerKind::Jellyfin => "",
        };
        match library_id.filter(|l| !l.is_empty()) {
            Some(lib) if kind == ServerKind::Jellyfin => format!(
                "/Items/{lib}/Refresh?metadataRefreshMode=Default&imageRefreshMode=Default&replaceAllMetadata=false&replaceAllImages=false&regenerateTrickplay=false"
            ),
            Some(lib) => format!("{prefix}/Items/{lib}/Refresh?Recursive=true"),
            None => format!("{prefix}/Library/Refresh"),
        }
    }
}

/// IDs used as opaque URL segments by the two supported dialects.
pub fn valid_library_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[async_trait]
impl RefreshNotifier for HttpLibraryNotifier {
    async fn refresh(&self, task_id: TaskId) {
        let bindings = match media_servers::bindings_for_task(&self.pool, task_id).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(task = %task_id, error = %e, "loading media-server bindings failed");
                return;
            }
        };
        for b in bindings {
            let id = MediaServerId::from_uuid(b.media_server_id);
            let row = match media_servers::get(&self.pool, id).await {
                Ok(Some(r)) => r,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(server = %id, error = %e, "loading media server failed");
                    continue;
                }
            };
            if !row.enabled {
                continue;
            }
            let server = match row.into_domain(&self.key) {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!(server = %id, error = %e, "decrypting media server api key failed");
                    continue;
                }
            };
            if b.library_id
                .as_deref()
                .is_some_and(|id| !valid_library_id(id))
            {
                tracing::warn!(server = %id, "invalid library binding; refresh skipped");
                vane_core::metrics::refresh(server.server_kind().as_str(), "error");
                continue;
            }
            let url = format!(
                "{}{}",
                server.upstream_url().as_str().trim_end_matches('/'),
                Self::refresh_path(server.server_kind(), b.library_id.as_deref())
            );
            let res = self
                .client
                .post(&url)
                .header("X-Emby-Token", server.api_key().expose())
                .send()
                .await;
            vane_core::metrics::refresh(
                server.server_kind().as_str(),
                if res.as_ref().is_ok_and(|r| r.status().is_success()) {
                    "ok"
                } else {
                    "error"
                },
            );
            match res {
                Ok(r) if r.status().is_success() => {
                    tracing::info!(server = %id, url = %url, "library refresh requested");
                }
                Ok(r) if r.status().as_u16() == 401 => {
                    tracing::warn!(server = %id, "library refresh rejected (401); configure a server API key issued via Auth/Keys; user sessions can expire");
                }
                Ok(r) => {
                    tracing::warn!(server = %id, url = %url, status = r.status().as_u16(), "library refresh refused")
                }
                Err(e) => {
                    tracing::warn!(server = %id, url = %url, error = %e, "library refresh failed")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_paths_follow_the_server_dialect() {
        assert_eq!(
            HttpLibraryNotifier::refresh_path(ServerKind::Emby, None),
            "/emby/Library/Refresh"
        );
        assert_eq!(
            HttpLibraryNotifier::refresh_path(ServerKind::Emby, Some("42")),
            "/emby/Items/42/Refresh?Recursive=true"
        );
        assert_eq!(
            HttpLibraryNotifier::refresh_path(ServerKind::Jellyfin, None),
            "/Library/Refresh"
        );
        assert_eq!(
            HttpLibraryNotifier::refresh_path(ServerKind::Jellyfin, Some("")),
            "/Library/Refresh",
            "empty library id means whole library"
        );
    }
}
