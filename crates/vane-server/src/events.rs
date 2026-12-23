//! Account-scoped event polling, bounded by page/work limits and the shared governor.
use crate::{AccountDirectory, App, PgAccountDirectory, ServerError};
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
use vane_cloud::enums::AccountStatus;
use vane_core::{
    crypto::RowAad,
    enums::{DriverKind, QuotaClass},
    ids::{AccountId, TaskId},
};
use vane_db::{
    LockDomain,
    repos::{accounts, events},
};
use vane_drivers::open115::events::{
    EventClient, EventCookie, EventError, EventHint, changed_hints,
};
use vane_library::enums::{EventIssue, SyncRunStatus};
use vane_library::events::{Batch, Member, Store};
use vane_library_adapter::{Channel, Domain, RunStats};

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
}

// The shared background lock budget is four; leave room for task locks
// while account pollers still hold their AccountEvents sessions.
const ACCOUNT_CONCURRENCY: usize = 2;
impl EventService {
    pub fn new() -> Result<Self, EventError> {
        Ok(Self::with_client(EventClient::new()?))
    }
    pub fn with_client(client: EventClient) -> Self {
        Self {
            client,
            sessions: Mutex::new(HashMap::new()),
            running: AtomicBool::new(false),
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
        let revision = row.quota_revision()?;
        app.governor
            .configure_versioned(account, revision, row.limits()?);
        let mut can_work = true;
        if source.next_poll_at <= time::OffsetDateTime::now_utc() {
            match self
                .snapshot(app, (account, source.generation), &cookie)
                .await
            {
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
        // Continue collecting durable hints while writes are in progress.
        // Repeated moves/renames update the same job generation. Resolve only
        // the latest position when the account is available again.
        if can_work && !app.organizing.contains(id) {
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
                        (account, source.generation),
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
        source: (AccountId, i64),
        cookie: &EventCookie,
    ) -> Result<Snapshot, EventError> {
        let (account, generation) = source;
        let cutoff = time::OffsetDateTime::now_utc().unix_timestamp() - 86400;
        let mut previous_time = i64::MAX;
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        for page in 0..10 {
            if page > 0 {
                tokio::time::sleep(Duration::from_millis(5100)).await;
            }
            let permit = slot(app, account, generation).await?;
            let response = self.client.page(cookie, page * 100).await;
            if response.as_ref().err() == Some(&EventError::RateLimited) {
                app.upstream.record_rate_limit(account, Domain::Sync);
            }
            let rows = response?;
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
                    permit.success();
                    return Ok(Snapshot {
                        items: result,
                        complete: true,
                    });
                }
                result.push(hint);
            }
            permit.success();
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
            app.upstream.persist_cooldowns(account).await.map_err(|_| {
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
        source: (AccountId, i64),
        cookie: &EventCookie,
        task: TaskId,
        jobs: &[events::Job],
        positions: &mut HashMap<
            String,
            Result<vane_drivers::open115::events::CurrentObject, EventError>,
        >,
    ) -> Result<(), EventError> {
        let (binding, _) = vane_db::repos::library_requests::binding(
            &app.pool,
            task.as_uuid(),
            crate::library::revision(app),
        )
        .await
        .map_err(|_| EventError::Transport)?;
        let (account, source_generation) = source;
        if binding.account_id != account.as_uuid() {
            return Ok(());
        }
        let mut members = Vec::new();
        for job in jobs {
            if app.organizing.contains(account.as_uuid()) {
                return Ok(());
            }
            let hint: EventHint =
                serde_json::from_value(job.hint.clone()).map_err(|_| EventError::Protocol)?;
            if hint.file_id != job.file_id {
                return Err(EventError::Protocol);
            }
            let position = if let Some(position) = positions.get(&hint.file_id) {
                position.clone()
            } else {
                let permit = slot(app, account, source_generation).await?;
                let position = self.client.current(cookie, &hint.file_id).await;
                if position.as_ref().err() == Some(&EventError::RateLimited) {
                    app.upstream.record_rate_limit(account, Domain::Sync);
                }
                if position.is_ok() {
                    permit.success();
                }
                positions.insert(hint.file_id.clone(), position.clone());
                position
            };
            let (directory_id, recursive, review) = match position {
                Ok(object) => (
                    if object.is_dir {
                        object.file_id
                    } else {
                        object.parent_id
                    },
                    object.is_dir,
                    false,
                ),
                Err(EventError::Protocol) => (hint.parent_id.clone(), false, true),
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
                &directory_id,
            )
            .await
            .map_err(|_| EventError::Transport)?;
            members.push(
                Member::new(
                    job.id,
                    job.generation,
                    job.file_id.clone(),
                    directory_id,
                    recursive,
                    review,
                    known,
                )
                .map_err(|_| EventError::Protocol)?,
            );
        }
        if app.organizing.contains(account.as_uuid()) {
            return Ok(());
        }
        let batch = Batch::new(source_generation, members).map_err(|_| EventError::Protocol)?;
        match vane_db::repos::library_requests::PgStore(app.pool.clone())
            .accept_events(&binding, &batch)
            .await
        {
            Ok(_) | Err(vane_library::Error::Capacity | vane_library::Error::Changed) => {}
            Err(_) => return Err(EventError::Transport),
        }
        Ok(())
    }
}
async fn slot(
    app: &App,
    account: AccountId,
    generation: i64,
) -> Result<vane_cloud::quota::Admission, EventError> {
    let permit = match tokio::time::timeout(
        Duration::from_secs(30),
        app.governor
            .acquire_owned(account, Channel::List, QuotaClass::Incremental),
    )
    .await
    {
        Ok(Ok(permit)) => permit,
        _ => return Err(EventError::Deferred),
    };
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(account)
        .await
        .map_err(|_| EventError::Transport)?;
    if info.id() != account
        || info.status() != AccountStatus::Active
        || info.driver_kind() != DriverKind::Open115
        || info
            .sync_cooldown_until()
            .is_some_and(|until| until > time::OffsetDateTime::now_utc())
    {
        return Err(EventError::Deferred);
    }
    let source = events::source(&app.pool, account)
        .await
        .map_err(|_| EventError::Transport)?;
    if source.is_none_or(|source| !source.enabled || source.generation != generation) {
        return Err(EventError::Deferred);
    }
    Ok(permit)
}

struct Snapshot {
    items: Vec<EventHint>,
    complete: bool,
}
