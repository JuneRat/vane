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
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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
    /// Refresh every bound server; a confirmed empty Jellyfin library needs discovery.
    async fn refresh(&self, task_id: TaskId);
}

/// One quiet period per task, capped at twice the quiet period from its first event.
pub struct Debouncer {
    queue: Arc<RefreshQueue>,
    delay: Duration,
    handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Default)]
struct RefreshQueue {
    closed: AtomicBool,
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
            handle: Mutex::new(Some(handle)),
        })
    }

    /// Coalesce before waking the worker: a burst costs one entry per task.
    pub fn schedule(&self, task_id: TaskId) {
        let due = Instant::now() + self.delay;
        let mut pending = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
        if self.queue.closed.load(Ordering::Acquire) {
            return;
        }
        let entry = pending.entry(task_id).or_insert(RefreshDeadline {
            due,
            latest: due + self.delay,
        });
        entry.due = due.min(entry.latest);
        drop(pending);
        self.queue.changed.notify_one();
    }

    pub fn shutdown(&self) {
        let mut pending = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
        self.queue.closed.store(true, Ordering::Release);
        pending.clear();
        self.queue.changed.notify_one();
    }

    /// Cancel and join the worker and its HTTP children before closing DB pools.
    pub async fn shutdown_until(&self, deadline: Instant) {
        self.shutdown();
        let handle = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut handle) = handle
            && tokio::time::timeout_at(deadline, &mut handle)
                .await
                .is_err()
        {
            // The worker owns its JoinSet and must finish cancelling AND
            // joining its children. Aborting it here would detach that join.
            tracing::warn!("library refresh cancellation exceeded the shutdown deadline");
            let _ = handle.await;
        }
    }
}

impl Drop for Debouncer {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(handle) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
            handle.abort();
        }
    }
}

async fn run_refreshes(queue: Arc<RefreshQueue>, notifier: Arc<dyn RefreshNotifier>) {
    const MAX_IN_FLIGHT: usize = 4;
    let mut jobs = JoinSet::new();
    let mut job_tasks = HashMap::new();
    loop {
        if queue.closed.load(Ordering::Acquire) {
            jobs.shutdown().await;
            break;
        }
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

/// Item metadata refresh does not discover the first root-level files in an
/// empty Jellyfin library. Widen only after an authenticated, bounded response
/// explicitly confirms there are no videos; unknown results remain scoped.
async fn refresh_request_path(
    client: &reqwest::Client,
    kind: ServerKind,
    upstream: &str,
    api_key: &str,
    library: Option<&str>,
) -> String {
    let scoped = HttpLibraryNotifier::refresh_path(kind, library);
    let Some(library) = library.filter(|id| !id.is_empty()) else {
        return scoped;
    };
    if kind != ServerKind::Jellyfin {
        return scoped;
    }
    let response = client
        .get(format!("{}/Items", upstream.trim_end_matches('/')))
        .header("X-Emby-Token", api_key)
        .query(&[
            ("ParentId", library),
            ("Recursive", "true"),
            ("MediaTypes", "Video"),
            ("Limit", "1"),
        ])
        .send()
        .await;
    let Ok(mut response) = response else {
        return scoped;
    };
    if !response.status().is_success() {
        return scoped;
    }
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() <= 2 * 1024 * 1024 => {
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            _ => return scoped,
        }
    }
    let Ok(page) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return scoped;
    };
    if page["TotalRecordCount"].as_u64() == Some(0)
        && page["Items"].as_array().is_some_and(Vec::is_empty)
    {
        HttpLibraryNotifier::refresh_path(kind, None)
    } else {
        scoped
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
            let path = refresh_request_path(
                &self.client,
                server.server_kind(),
                server.upstream_url().as_str(),
                server.api_key().expose(),
                b.library_id.as_deref(),
            )
            .await;
            let url = format!(
                "{}{path}",
                server.upstream_url().as_str().trim_end_matches('/'),
            );
            let before = time::OffsetDateTime::now_utc();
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
                    if vane_db::repos::prewarm::refreshed(&self.pool, task_id, id.as_uuid(), before)
                        .await
                        .is_err()
                    {
                        tracing::warn!(server = %id, "prewarm refresh receipt could not be saved");
                    }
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

    #[tokio::test(start_paused = true)]
    async fn shutdown_joins_active_refreshes_and_rejects_late_schedules() {
        struct Held(Arc<AtomicBool>);
        impl Drop for Held {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        struct Blocked {
            active: Arc<AtomicBool>,
            started: Notify,
        }
        #[async_trait]
        impl RefreshNotifier for Blocked {
            async fn refresh(&self, _: TaskId) {
                self.active.store(true, Ordering::SeqCst);
                let _guard = Held(self.active.clone());
                self.started.notify_one();
                std::future::pending::<()>().await;
            }
        }
        let notifier = Arc::new(Blocked {
            active: Arc::new(AtomicBool::new(false)),
            started: Notify::new(),
        });
        let d = Debouncer::new(Duration::from_secs(1), notifier.clone());
        d.schedule(TaskId::generate());
        notifier.started.notified().await;
        assert!(notifier.active.load(Ordering::SeqCst));
        d.shutdown_until(Instant::now() + Duration::from_secs(1))
            .await;
        assert!(!notifier.active.load(Ordering::SeqCst));
        d.schedule(TaskId::generate());
        assert!(d.queue.pending.lock().unwrap().is_empty());
    }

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

    #[tokio::test]
    async fn empty_jellyfin_library_uses_discovery_but_unknown_results_stay_scoped() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers};
        let cases = [
            (
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "TotalRecordCount": 0, "Items": []
                })),
                true,
            ),
            (
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "TotalRecordCount": 1, "Items": [{"Id":"video"}]
                })),
                false,
            ),
            (
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "TotalRecordCount": 0, "Items": [{"Id":"video"}]
                })),
                false,
            ),
            (
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "Items": []
                })),
                false,
            ),
            (ResponseTemplate::new(401), false),
            (
                ResponseTemplate::new(200).set_body_string("not JSON"),
                false,
            ),
            (
                ResponseTemplate::new(200).set_body_bytes(vec![b' '; 2 * 1024 * 1024 + 1]),
                false,
            ),
        ];
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        for (response, discovery) in cases {
            let up = MockServer::start().await;
            Mock::given(matchers::method("GET"))
                .and(matchers::path("/Items"))
                .and(matchers::header("X-Emby-Token", "test-library-key"))
                .and(matchers::query_param("ParentId", "42"))
                .and(matchers::query_param("Recursive", "true"))
                .and(matchers::query_param("MediaTypes", "Video"))
                .and(matchers::query_param("Limit", "1"))
                .respond_with(response)
                .expect(1)
                .mount(&up)
                .await;
            let path = refresh_request_path(
                &client,
                ServerKind::Jellyfin,
                &up.uri(),
                "test-library-key",
                Some("42"),
            )
            .await;
            assert_eq!(
                path,
                HttpLibraryNotifier::refresh_path(
                    ServerKind::Jellyfin,
                    if discovery { None } else { Some("42") },
                )
            );
        }
    }

    #[tokio::test]
    async fn emby_and_unbound_jellyfin_refresh_need_no_discovery_query() {
        let up = wiremock::MockServer::start().await;
        let client = reqwest::Client::new();
        for (kind, library) in [(ServerKind::Emby, Some("42")), (ServerKind::Jellyfin, None)] {
            assert_eq!(
                refresh_request_path(&client, kind, &up.uri(), "key", library).await,
                HttpLibraryNotifier::refresh_path(kind, library)
            );
        }
        assert!(up.received_requests().await.unwrap().is_empty());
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
