//! Bounded local checkpoint, independent of database migrations and playback.
//! Never put inventory names, lookup keys or diagnostic payloads on disk.
use super::*;
use std::{
    io::{self, Read, Write as _},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    vane_activity_v1: NodeId,
    rows: VecDeque<Entry>,
}

struct Archive {
    path: PathBuf,
    previous: Option<blake3::Hash>,
}
impl Archive {
    fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
        let metadata = match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        if !metadata.is_file() || metadata.len() > 16 * 1024 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }
    fn load(path: PathBuf, store: &LogStore) -> io::Result<Self> {
        let mut previous = None;
        if let Some(bytes) = Self::read(&path)? {
            let mut snapshot: Snapshot = serde_json::from_slice(&bytes)?;
            let now = OffsetDateTime::now_utc();
            if snapshot.vane_activity_v1 != store.node
                || snapshot.rows.len() > LOCAL_CAPACITY
                || snapshot.rows.iter().any(|e| !e.valid())
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            snapshot
                .rows
                .retain(|e| e.at >= now - time::Duration::days(7) && e.at <= now);
            let mut rows = store.local.lock().unwrap_or_else(|e| e.into_inner());
            snapshot.rows.append(&mut rows);
            let excess = snapshot.rows.len().saturating_sub(LOCAL_CAPACITY);
            snapshot.rows.drain(..excess);
            *rows = snapshot.rows;
            previous = Some(blake3::hash(&bytes));
        }
        Ok(Self { path, previous })
    }
    fn save(&mut self, store: &LogStore) -> io::Result<()> {
        let cutoff = OffsetDateTime::now_utc() - time::Duration::days(7);
        let rows = {
            let mut rows = store.local.lock().unwrap_or_else(|e| e.into_inner());
            rows.retain(|e| e.at >= cutoff);
            rows.clone()
        };
        let bytes = serde_json::to_vec(&Snapshot {
            vane_activity_v1: store.node.clone(),
            rows,
        })?;
        let digest = blake3::hash(&bytes);
        if Some(digest) == self.previous {
            return Ok(());
        }
        let dir = self.path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        if let Some(expected) = self.previous {
            if Self::read(&self.path)?.as_deref().map(blake3::hash) != Some(expected) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            temp.persist(&self.path)?;
        } else {
            temp.persist_noclobber(&self.path)?;
        }
        self.previous = Some(digest);
        Ok(())
    }
}

pub struct Journal {
    stop: oneshot::Sender<()>,
    worker: tokio::task::JoinHandle<()>,
}
impl Journal {
    pub async fn finish(self) {
        let _ = self.stop.send(());
        let _ = self.worker.await;
    }
}

impl LogStore {
    pub(super) fn scope(&self) -> &'static str {
        if self.persisted.load(Ordering::Relaxed) {
            "local_archive"
        } else {
            "recent_memory"
        }
    }
    pub async fn start_archive(self: &Arc<Self>, dir: &Path, pool: sqlx::PgPool) -> Journal {
        let (stop, mut end) = oneshot::channel();
        let (tx, mut rx) = mpsc::channel(128);
        let _ = self.inventory.set(pool.clone());
        let _ = self.lookup.set(tx);
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some((id, reference)) = rx.recv().await {
                let result = vane_db::repos::media_files::resolve_candidates(
                    &pool,
                    reference.driver,
                    &reference.user_id,
                    &reference.play_key,
                    None,
                );
                let Ok(Ok(hits)) = tokio::time::timeout(Duration::from_secs(1), result).await
                else {
                    continue;
                };
                let [hit] = hits.as_slice() else { continue };
                let Some(store) = weak.upgrade() else { break };
                if let Some(row) = store
                    .local
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter_mut()
                    .rev()
                    .find(|e| e.id == id)
                {
                    row.fields.insert("file".into(), hit.id.to_string());
                    row.fields.insert("task_id".into(), hit.task_id.to_string());
                }
            }
        });
        let store = self.clone();
        let path = dir.join("vane-activity-v1.json");
        let loaded = tokio::task::spawn_blocking(move || Archive::load(path, &store)).await;
        let store = self.clone();
        let worker = tokio::spawn(async move {
            let Ok(Ok(mut archive)) = loaded else {
                tracing::warn!("activity archive unavailable");
                return;
            };
            store.persisted.store(true, Ordering::Relaxed);
            loop {
                let closing = tokio::select! {
                    _=&mut end=>true,
                    _=tokio::time::sleep(Duration::from_secs(60))=>false,
                };
                let current = store.clone();
                let saved = tokio::task::spawn_blocking(move || {
                    let ok = archive.save(&current).is_ok();
                    (archive, ok)
                })
                .await;
                let Ok((next, true)) = saved else {
                    store.persisted.store(false, Ordering::Relaxed);
                    tracing::warn!("activity archive unavailable");
                    break;
                };
                archive = next;
                if closing {
                    break;
                }
            }
        });
        Journal { stop, worker }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use tracing_subscriber::prelude::*;
    #[test]
    fn checkpoint_expires_old_rows_revalidates_input_and_preserves_foreign_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("activity");
        let store = LogStore::new(NodeId::new("all").unwrap());
        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(store.layer()),
            || {
                tracing::info!(target:"vane_server", "scheduler started");
                tracing::info!(target:"vane_media",token="secret", "prewarm confirmed");
            },
        );
        store.local.lock().unwrap()[0].at -= time::Duration::days(8);
        let mut archive = Archive::load(path.clone(), &store).unwrap();
        archive.save(&store).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(!content.contains("secret") && !content.contains("scheduler started"));
        let restored = LogStore::new(store.node.clone());
        Archive::load(path.clone(), &restored).unwrap();
        assert_eq!(restored.page(&Query::default()).items.len(), 1);
        std::fs::write(
            &path,
            content.replace("prewarm confirmed", "unknown secret"),
        )
        .unwrap();
        assert!(Archive::load(path.clone(), &restored).is_err());
        std::fs::write(&path, "foreign").unwrap();
        store.local.lock().unwrap().clear();
        assert!(archive.save(&store).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "foreign");
    }
}
