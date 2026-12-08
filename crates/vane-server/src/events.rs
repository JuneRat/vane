//! Account-scoped event polling, bounded by page/work limits and the shared governor.
use crate::{App, ServerError};
use futures_util::{StreamExt, stream};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;
use vane_core::{
    crypto::RowAad,
    enums::{AccountStatus, EventIssue, QuotaClass, SyncRunStatus},
    ids::{AccountId, TaskId},
};
use vane_db::{
    LockDomain,
    repos::{accounts, events},
};
use vane_drivers::open115::events::{
    EventClient, EventCookie, EventError, EventHint, changed_hints,
};
use vane_sync::{
    Channel, Domain, RunStats,
    events::{EventBatch, EventRequest},
};

pub(crate) struct Session {
    pub account: AccountId,
    pub status: &'static str,
    pub error: Option<&'static str>,
    pub cancel: tokio::sync::watch::Sender<bool>,
    pub expires: Instant,
}
pub struct EventService {
    pub client: EventClient,
    pub(crate) sessions: Mutex<HashMap<Uuid, Session>>,
    running: AtomicBool,
    sync_slots: Arc<tokio::sync::Semaphore>,
}

// The shared background lock budget is four; leave room for task locks
// while account pollers still hold their AccountEvents sessions.
const ACCOUNT_CONCURRENCY: usize = 2;
const EVENT_SYNC_CONCURRENCY: usize = 4;
impl EventService {
    pub fn new() -> Result<Self, EventError> {
        Ok(Self::with_client(EventClient::new()?))
    }
    pub fn with_client(client: EventClient) -> Self {
        Self {
            client,
            sessions: Mutex::new(HashMap::new()),
            running: AtomicBool::new(false),
            sync_slots: Arc::new(tokio::sync::Semaphore::new(EVENT_SYNC_CONCURRENCY)),
        }
    }
    pub fn spawn_tick(self: &Arc<Self>, app: Arc<App>) {
        if self.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let service = Arc::clone(self);
        let runs = Arc::clone(&app.runs);
        struct Reset(Arc<EventService>);
        impl Drop for Reset {
            fn drop(&mut self) {
                self.0.running.store(false, Ordering::Release);
            }
        }
        let reset = Reset(Arc::clone(&service));
        runs.spawn(async move {
            let _reset = reset;
            if service.tick(&app).await.is_err() {
                tracing::warn!("event worker could not complete database work");
            }
        });
    }
    pub async fn tick(&self, app: &Arc<App>) -> crate::Result<()> {
        if !vane_db::repos::recovery::allowed(&app.pool).await? {
            return Ok(());
        }
        events::mark_coverage_gaps(&app.pool).await?;
        let ids = events::enabled_accounts(&app.pool).await?;
        let mut results = stream::iter(ids)
            .map(|id| self.tick_account(app, id))
            .buffer_unordered(ACCOUNT_CONCURRENCY);
        let mut first_error = None;
        while let Some(result) = results.next().await {
            if first_error.is_none() {
                first_error = result.err();
            }
        }
        events::cleanup(&app.pool).await?;
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }

    async fn tick_account(&self, app: &Arc<App>, id: Uuid) -> crate::Result<()> {
        let account = AccountId::from_uuid(id);
        let Some(row) = accounts::get(&app.pool, account).await? else {
            return Ok(());
        };
        if row.status != AccountStatus::Active.as_str() {
            return Ok(());
        }
        if accounts::quota_state(&app.pool, account)
            .await?
            .and_then(|q| q.sync_cooldown_until)
            .is_some_and(|t| t > time::OffsetDateTime::now_utc())
        {
            return Ok(());
        }
        let Some(lock) = app.locks.try_acquire(LockDomain::AccountEvents, id).await? else {
            return Ok(());
        };
        let Some(source) = events::source(&app.pool, account).await? else {
            lock.unlock().await?;
            return Ok(());
        };
        if !source.enabled {
            lock.unlock().await?;
            return Ok(());
        }
        Self::reap(app, account).await?;
        let cookie = app
            .key
            .open(&source.cookie_enc, &RowAad::EventCookie(account))
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| EventCookie::new(&s).ok());
        let Some(cookie) = cookie else {
            events::poll_failed(&app.pool, account, source.generation, EventIssue::Auth).await?;
            lock.unlock().await?;
            return Ok(());
        };
        let limits = serde_json::from_value::<vane_db::json::QuotaConfigJson>(row.quota_config)
            .map_err(|_| ServerError::Inconsistent("invalid event quota configuration".into()))?
            .to_limits()
            .map_err(|_| ServerError::Inconsistent("invalid event quota limits".into()))?;
        app.governor.configure(account, limits);
        let mut can_work = true;
        if source.next_poll_at <= time::OffsetDateTime::now_utc() {
            match self.snapshot(app, account, &cookie).await {
                Ok(snapshot) => {
                    let previous: Vec<EventHint> = serde_json::from_value(source.snapshot)
                        .map_err(|_| events::invalid_snapshot())?;
                    let partial: Vec<EventHint> = serde_json::from_value(source.partial_snapshot)
                        .map_err(|_| events::invalid_snapshot())?;
                    let mut known: HashMap<String, EventHint> =
                        previous.into_iter().map(|h| (h.id.clone(), h)).collect();
                    known.extend(partial.into_iter().map(|h| (h.id.clone(), h)));
                    let hints = if snapshot.complete {
                        changed_hints(&known.into_values().collect::<Vec<_>>(), &snapshot.items)
                    } else {
                        // A missing item in a prefix is never evidence of disappearance.
                        snapshot
                            .items
                            .iter()
                            .filter(|h| {
                                h.affects_files() && known.get(&h.id).is_none_or(|old| old != *h)
                            })
                            .cloned()
                            .collect()
                    };
                    let hints = hints
                        .into_iter()
                        .map(|h| {
                            Ok((
                                h.file_id.clone(),
                                serde_json::to_value(h).map_err(|_| events::invalid_snapshot())?,
                            ))
                        })
                        .collect::<Result<Vec<_>, vane_db::DbError>>()?;
                    let value = serde_json::to_value(snapshot.items)
                        .map_err(|_| events::invalid_snapshot())?;
                    if snapshot.complete {
                        events::commit_snapshot(
                            &app.pool,
                            account,
                            source.generation,
                            &value,
                            &hints,
                        )
                        .await?;
                    } else {
                        events::commit_partial(
                            &app.pool,
                            account,
                            source.generation,
                            &value,
                            &hints,
                        )
                        .await?;
                    }
                }
                Err(error) => {
                    self.failure(app, account, source.generation, error).await?;
                    can_work = false;
                }
            }
        } else if source
            .issue_code
            .as_deref()
            .is_some_and(|code| code != EventIssue::Coverage.as_str())
        {
            can_work = false;
        }
        if can_work {
            let mut batches: Vec<(Uuid, Vec<events::Job>)> = Vec::new();
            for job in events::due_jobs(&app.pool, account).await? {
                if let Some((_, jobs)) = batches.iter_mut().find(|(id, _)| *id == job.task_id) {
                    jobs.push(job);
                } else {
                    batches.push((job.task_id, vec![job]));
                }
            }
            let mut positions = HashMap::new();
            for (task, jobs) in batches {
                if let Err(error) = self
                    .process_batch(
                        app,
                        account,
                        &cookie,
                        TaskId::from_uuid(task),
                        &jobs,
                        &mut positions,
                    )
                    .await
                {
                    self.failure(app, account, source.generation, error).await?;
                    break;
                }
            }
        }
        lock.unlock().await?;
        Ok(())
    }
    async fn snapshot(
        &self,
        app: &App,
        account: AccountId,
        cookie: &EventCookie,
    ) -> Result<Snapshot, EventError> {
        let cutoff = time::OffsetDateTime::now_utc().unix_timestamp() - 86400;
        let mut previous_time = i64::MAX;
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        for page in 0..10 {
            if page > 0 {
                tokio::time::sleep(Duration::from_millis(5100)).await;
            }
            slot(app, account).await?;
            let rows = self.client.page(cookie, page * 100).await?;
            let end = rows.len() < 100;
            for hint in rows {
                // Offset drift cannot be called a complete observation; retry from zero next poll.
                if !seen.insert(hint.id.clone()) {
                    return Err(EventError::Protocol);
                }
                let stamp = hint
                    .updated
                    .parse::<i64>()
                    .map_err(|_| EventError::Protocol)?;
                if stamp > previous_time {
                    return Err(EventError::Protocol);
                }
                previous_time = stamp;
                if stamp < cutoff {
                    return Ok(Snapshot {
                        items: result,
                        complete: true,
                    });
                }
                result.push(hint);
            }
            app.governor.on_success(account, Domain::Sync);
            if end {
                return Ok(Snapshot {
                    items: result,
                    complete: true,
                });
            }
        }
        Ok(Snapshot {
            items: result,
            complete: false,
        })
    }
    async fn failure(
        &self,
        app: &App,
        account: AccountId,
        generation: i64,
        error: EventError,
    ) -> crate::Result<()> {
        if error == EventError::Deferred {
            return Ok(());
        }
        let issue = match error {
            EventError::Auth | EventError::Cookie => EventIssue::Auth,
            EventError::RateLimited => EventIssue::RateLimited,
            EventError::Truncated => EventIssue::Coverage,
            _ => EventIssue::Unavailable,
        };
        if error == EventError::RateLimited {
            app.upstream
                .record_rate_limit(account, Domain::Sync)
                .await
                .map_err(|_| {
                    ServerError::Inconsistent("event cooldown could not be persisted".into())
                })?;
        }
        events::poll_failed(&app.pool, account, generation, issue).await?;
        Ok(())
    }
    async fn reap(app: &App, account: AccountId) -> crate::Result<()> {
        for link in events::finished_links(&app.pool, account).await? {
            let stats: RunStats = serde_json::from_value(link.stats.clone())
                .map_err(|_| ServerError::Inconsistent("invalid event run statistics".into()))?;
            let outside = stats.event_outside_directories.contains(&link.directory_id);
            let issue = if link.status != SyncRunStatus::Completed.as_str() {
                Some(EventIssue::Failed)
            } else if stats.truncated_dirs > 0 {
                Some(EventIssue::Bound)
            } else if outside && !link.known {
                None
            } else if link.requires_review
                || outside
                || stats.fs_errors + stats.download_failures > 0
            {
                Some(EventIssue::Review)
            } else {
                None
            };
            events::finish_link(&app.pool, &link, issue).await?;
        }
        Ok(())
    }
    async fn process_batch(
        &self,
        app: &Arc<App>,
        account: AccountId,
        cookie: &EventCookie,
        task: TaskId,
        jobs: &[events::Job],
        positions: &mut HashMap<
            String,
            Result<vane_drivers::open115::events::CurrentObject, EventError>,
        >,
    ) -> Result<(), EventError> {
        let Ok(sync_slot) = Arc::clone(&self.sync_slots).try_acquire_owned() else {
            return Ok(());
        };
        let mut requests = Vec::new();
        let mut links = Vec::new();
        for job in jobs {
            let hint: EventHint =
                serde_json::from_value(job.hint.clone()).map_err(|_| EventError::Protocol)?;
            let position = if let Some(position) = positions.get(&hint.file_id) {
                position.clone()
            } else {
                slot(app, account).await?;
                let position = self.client.current(cookie, &hint.file_id).await;
                if position.is_ok() {
                    app.governor.on_success(account, Domain::Sync);
                }
                positions.insert(hint.file_id.clone(), position.clone());
                position
            };
            let (request, review) = match position {
                Ok(object) => (
                    EventRequest {
                        directory_id: if object.is_dir {
                            object.file_id
                        } else {
                            object.parent_id
                        },
                        recursive: object.is_dir,
                    },
                    false,
                ),
                Err(EventError::Protocol) => (
                    EventRequest {
                        directory_id: hint.parent_id.clone(),
                        recursive: false,
                    },
                    true,
                ),
                Err(error) => return Err(error),
            };
            let known = vane_db::repos::media_files::get_by_file_id(&app.pool, task, &hint.file_id)
                .await
                .map_err(|_| EventError::Transport)?
                .is_some()
                || vane_db::repos::cloud_dirs::by_dir_id(&app.pool, task, &hint.file_id)
                    .await
                    .map_err(|_| EventError::Transport)?
                    .is_some();
            vane_db::repos::library_observations::prioritize(
                &app.pool,
                task.as_uuid(),
                &request.directory_id,
            )
            .await
            .map_err(|_| EventError::Transport)?;
            links.push(events::BatchLink {
                job_id: job.id,
                generation: job.generation,
                directory_id: request.directory_id.clone(),
                requires_review: review,
                known,
            });
            requests.push(request);
        }
        let reserved = match app
            .engine
            .try_reserve_event_batch(task, EventBatch { requests })
            .await
        {
            Ok(run) => run,
            Err(
                vane_sync::SyncError::Capacity(_)
                | vane_sync::SyncError::TaskBusy(_)
                | vane_sync::SyncError::TaskDisabled(_),
            ) => {
                for job in jobs {
                    events::settle(&app.pool, job, None, true, None)
                        .await
                        .map_err(|_| EventError::Transport)?;
                }
                return Ok(());
            }
            Err(_) => {
                for job in jobs {
                    events::settle(&app.pool, job, None, false, Some(EventIssue::Failed))
                        .await
                        .map_err(|_| EventError::Transport)?;
                }
                return Ok(());
            }
        };
        let run_id = reserved.run_id().ok_or(EventError::Protocol)?;
        if events::attach_batch(&app.pool, run_id.as_uuid(), &links)
            .await
            .is_err()
        {
            // Admission already persisted the run. Release it as terminal while
            // still holding the task lock so a transient link failure cannot
            // strand RUNNING work until the next process restart.
            let _ = vane_db::repos::sync_runs::finish(
                &app.pool,
                run_id,
                SyncRunStatus::AbortedError,
                Some("event batch membership could not be saved"),
                &serde_json::json!({}),
                None,
            )
            .await;
            return Err(EventError::Transport);
        }
        // A paused run retains its membership. The scheduler can resume it after restart,
        // and the next pass acknowledges precisely these generations from durable results.
        let app = Arc::clone(app);
        let runs = Arc::clone(&app.runs);
        if let Err(reserved) = runs.spawn_with(reserved, move |reserved| async move {
            let _sync_slot = sync_slot;
            if let Err(error) = reserved.run().await {
                tracing::warn!(account = %account, error = %error, "event-triggered sync run failed");
            }
            if let Err(error) = Self::reap(&app, account).await {
                tracing::warn!(account = %account, error = %error, "event batch completion could not be recorded");
            }
        }) {
            reserved.abandon().await.map_err(|_| EventError::Transport)?;
            return Err(EventError::Transport);
        }
        Ok(())
    }
}
async fn slot(app: &App, account: AccountId) -> Result<(), EventError> {
    match tokio::time::timeout(
        Duration::from_secs(30),
        app.governor
            .acquire(account, Channel::List, QuotaClass::Incremental),
    )
    .await
    {
        Ok(Ok(())) => Ok(()),
        _ => Err(EventError::Deferred),
    }
}

struct Snapshot {
    items: Vec<EventHint>,
    complete: bool,
}
