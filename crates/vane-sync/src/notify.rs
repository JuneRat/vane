//! Debounced media-server library refresh (architecture.md §6.6).
//!
//! After a run reaches a terminal state the task id is handed to
//! [`Debouncer`]; once the configured delay (30–60 s) has elapsed without
//! another run of the same task, every `task_media_servers`-bound instance is asked to refresh
//! using **its own admin API key** — the only place that key is ever used.
//! Emby (`/emby/...`) and Jellyfin (`/...`, no `/emby` prefix) dialects are
//! both served.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use tokio::{sync::Notify, task::JoinSet, time::Instant};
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

/// One quiet period per task, capped at twice the quiet period from its first event.
pub struct Debouncer {
    queue: Arc<RefreshQueue>,
    delay: Duration,
    handle: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct RefreshQueue {
    pending: Mutex<HashMap<TaskId, RefreshDeadline>>,
    changed: Notify,
}

struct RefreshDeadline {
    due: Instant,
    latest: Instant,
}

impl Debouncer {
    pub fn new(delay: Duration, notifier: Arc<dyn RefreshNotifier>) -> Arc<Self> {
        let queue = Arc::new(RefreshQueue::default());
        let handle = tokio::spawn(run_refreshes(queue.clone(), notifier));
        Arc::new(Self {
            queue,
            delay,
            handle,
        })
    }

    /// Coalesce before waking the worker: a burst costs one entry per task.
    pub fn schedule(&self, task_id: TaskId) {
        let due = Instant::now() + self.delay;
        let mut pending = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
        let entry = pending.entry(task_id).or_insert(RefreshDeadline {
            due,
            latest: due + self.delay,
        });
        entry.due = due.min(entry.latest);
        drop(pending);
        self.queue.changed.notify_one();
    }

    pub fn shutdown(&self) {
        self.handle.abort();
    }
}

impl Drop for Debouncer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn run_refreshes(queue: Arc<RefreshQueue>, notifier: Arc<dyn RefreshNotifier>) {
    const MAX_IN_FLIGHT: usize = 4;
    let mut jobs = JoinSet::new();
    let mut job_tasks = HashMap::new();
    loop {
        let next = {
            let mut pending = queue.pending.lock().unwrap_or_else(|e| e.into_inner());
            let next = pending
                .iter()
                .filter(|(id, _)| !job_tasks.values().any(|active| active == *id))
                .map(|(&id, window)| (window.due, id))
                .min();
            if let Some((due, id)) = next
                && jobs.len() < MAX_IN_FLIGHT
                && due <= Instant::now()
            {
                pending.remove(&id);
                let notifier = notifier.clone();
                let job = jobs.spawn(async move { notifier.refresh(id).await });
                job_tasks.insert(job.id(), id);
                continue;
            }
            next.map(|(due, _)| due)
        };
        tokio::select! {
            _ = queue.changed.notified() => {},
            Some(result) = jobs.join_next_with_id(), if !jobs.is_empty() => {
                let job = match result {
                    Ok((job, ())) => job,
                    Err(e) => { tracing::warn!("library refresh worker stopped early"); e.id() }
                };
                job_tasks.remove(&job);
            },
            _ = async { if let Some(due) = next { tokio::time::sleep_until(due).await } },
                if next.is_some() && jobs.len() < MAX_IN_FLIGHT => {},
        }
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

    struct Recorder {
        started: tokio::sync::mpsc::UnboundedSender<TaskId>,
        slow: TaskId,
        release: Notify,
    }

    #[async_trait]
    impl RefreshNotifier for Recorder {
        async fn refresh(&self, task: TaskId) {
            self.started.send(task).unwrap();
            if task == self.slow {
                self.release.notified().await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn busy_task_cannot_postpone_other_tasks_or_its_own_deadline() {
        let (started, mut calls) = tokio::sync::mpsc::unbounded_channel();
        let a = TaskId::generate();
        let b = TaskId::generate();
        let recorder = Arc::new(Recorder {
            started,
            slow: b,
            release: Notify::new(),
        });
        let d = Debouncer::new(Duration::from_secs(45), recorder.clone());
        d.schedule(a);
        d.schedule(b);
        let start = Instant::now();
        tokio::time::advance(Duration::from_secs(30)).await;
        d.schedule(a);
        assert_eq!(calls.recv().await, Some(b));
        assert_eq!(start.elapsed(), Duration::from_secs(45));
        // B remains in flight. A's next deadline still cannot exceed t=90.
        d.schedule(b);
        tokio::time::advance(Duration::from_secs(15)).await;
        d.schedule(a);
        assert_eq!(calls.recv().await, Some(a));
        assert_eq!(start.elapsed(), Duration::from_secs(90));
        assert!(calls.is_empty());
        recorder.release.notify_one();
        assert_eq!(
            calls.recv().await,
            Some(b),
            "a new request during delivery is retained"
        );
        d.shutdown();
    }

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
