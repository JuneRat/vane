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
    enums::QuotaClass,
    ids::{AccountId, TaskId},
};
use vane_db::{LockDomain, repos::events};
use vane_drivers::drive115::web::{EventHint, WebCookie, WebError, changed_hints};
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
#[derive(Default)]
pub struct EventService {
    pub(crate) sessions: Mutex<HashMap<Uuid, Session>>,
    running: AtomicBool,
    pub(crate) deadlines_changed: tokio::sync::Notify,
    // Losing this hint on restart only returns the account to fast polling.
    quiet_since: Mutex<HashMap<AccountId, (i64, Instant)>>,
}

// The shared background lock budget is four; leave room for task locks
// while account pollers still hold their AccountEvents sessions.
const ACCOUNT_CONCURRENCY: usize = 2;
impl EventService {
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
        let ids = events::prepare_poll(&app.pool).await?;
        let mut results = stream::iter(ids)
            .map(|id| self.tick_account(app, id))
            .buffer_unordered(ACCOUNT_CONCURRENCY);
        let mut first_error = None;
        while let Some(result) = results.next().await {
            if first_error.is_none() {
                first_error = result.err();
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }

    async fn tick_account(&self, app: &Arc<App>, id: Uuid) -> crate::Result<()> {
        let account = AccountId::from_uuid(id);
        let Some(lock) = app.locks.try_acquire(LockDomain::AccountEvents, id).await? else {
            return Ok(());
        };
        let Some(events::PollContext {
            account: row,
            source,
            mut has_work,
            inbox_pending,
        }) = events::poll_context(&app.pool, account).await?
        else {
            lock.unlock().await?;
            return Ok(());
        };
        if app.provider(&row.driver_kind).events.is_none() {
            lock.unlock().await?;
            return Ok(());
        }
        if has_work {
            Self::reap(app, account).await?;
        }
        let cookie = app
            .key
            .open(&source.cookie_enc, &RowAad::EventCookie(account))
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| WebCookie::new(&s).ok());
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
            // One boundary for every page and for comparing the previous snapshot.
            let cutoff = time::OffsetDateTime::now_utc().unix_timestamp() - 86400;
            match self
                .snapshot(app, (account, source.generation), &cookie, cutoff)
                .await
            {
                Ok(snapshot) => {
                    let previous: Vec<EventHint> = serde_json::from_value(source.snapshot)
                        .map_err(|_| events::invalid_snapshot())?;
                    let partial: Vec<EventHint> = serde_json::from_value(source.partial_snapshot)
                        .map_err(|_| events::invalid_snapshot())?;
                    let continuous = (!source.coverage_gap || source.gap_end.is_some())
                        && source.issue_code.is_none()
                        && partial.is_empty()
                        && source
                            .last_success_at
                            .is_some_and(|at| at.unix_timestamp() >= cutoff);
                    let mut known: HashMap<String, EventHint> =
                        previous.into_iter().map(|h| (h.id.clone(), h)).collect();
                    known.extend(partial.into_iter().map(|h| (h.id.clone(), h)));
                    // Only live arrivals/changes can wake an inbox. Missing snapshot
                    // entries and deletions still go through library reconciliation.
                    let parents: Vec<_> = snapshot
                        .items
                        .iter()
                        .filter(|h| {
                            h.kind != 22
                                && h.affects_files()
                                && known.get(&h.id).is_none_or(|old| old != *h)
                        })
                        .map(|h| h.parent_id.clone())
                        .collect();
                    let hints = if snapshot.complete {
                        if continuous {
                            known.retain(|_, h| !aged_out(&h.updated, cutoff));
                        }
                        changed_hints(&known.into_values().collect::<Vec<_>>(), &snapshot.items)
                    } else {
                        // A missing item in a prefix is never evidence of disappearance.
                        snapshot
                            .items
                            .iter()
                            .rev()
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
                    has_work |= !hints.is_empty();
                    let observation = self.observation(
                        account,
                        source.generation,
                        snapshot.complete,
                        continuous && !inbox_pending && !has_work,
                        Instant::now(),
                    );
                    let value = serde_json::to_value(snapshot.items)
                        .map_err(|_| events::invalid_snapshot())?;
                    let committed = events::commit_observation(
                        &app.pool,
                        account,
                        source.generation,
                        &value,
                        &hints,
                        observation,
                        &parents,
                    )
                    .await?;
                    // New 5s/15s deadlines can precede the next maintenance pass.
                    if committed && (!hints.is_empty() || !parents.is_empty()) {
                        self.deadlines_changed.notify_one();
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
        if has_work && can_work && !app.organizing.contains(id) {
            let mut batches: Vec<(Uuid, Vec<events::Job>)> = Vec::new();
            let jobs = events::due_jobs(&app.pool, account).await?;
            let mut covered = events::organizer_coverage(
                &app.pool,
                account,
                &crate::library::revision(app),
                &jobs,
            )
            .await?;
            covered.extend(
                events::settle_recycled(&app.pool, account, source.generation, &jobs).await?,
            );
            for job in jobs {
                if covered.contains(&job.id) {
                    continue;
                }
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
    fn observation(
        &self,
        account: AccountId,
        generation: i64,
        complete: bool,
        quiet: bool,
        now: Instant,
    ) -> events::Observation {
        use events::Observation;
        let mut clocks = self.quiet_since.lock().unwrap_or_else(|e| e.into_inner());
        if !complete || !quiet {
            clocks.remove(&account);
            return if complete {
                Observation::Complete
            } else {
                Observation::Partial
            };
        }
        let entry = clocks.entry(account).or_insert((generation, now));
        if entry.0 != generation {
            *entry = (generation, now);
        }
        match now.saturating_duration_since(entry.1).as_secs() {
            3600.. => Observation::Idle,
            900.. => Observation::Quiet,
            _ => Observation::Complete,
        }
    }

    async fn snapshot(
        &self,
        app: &App,
        source: (AccountId, i64),
        cookie: &WebCookie,
        cutoff: i64,
    ) -> Result<Snapshot, WebError> {
        let (account, generation) = source;
        let mut previous_time = i64::MAX;
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        for page in 0..10 {
            if page > 0 {
                tokio::time::sleep(Duration::from_millis(5100)).await;
            }
            let mut permit = slot(app, account, generation).await?;
            let response = permit.send(app.web115.page(cookie, page * 100)).await;
            if response.as_ref().err() == Some(&WebError::RateLimited) {
                app.upstream.record_rate_limit(account, Domain::Sync);
            }
            let rows = response?;
            let end = rows.len() < 100;
            for hint in rows {
                // Offset drift cannot be called a complete observation; retry from zero next poll.
                if !seen.insert(hint.id.clone()) {
                    return Err(WebError::Protocol);
                }
                let stamp = hint
                    .updated
                    .parse::<i64>()
                    .map_err(|_| WebError::Protocol)?;
                if stamp > previous_time {
                    return Err(WebError::Protocol);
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
        error: WebError,
    ) -> crate::Result<()> {
        if error == WebError::Deferred {
            return Ok(());
        }
        let issue = match error {
            WebError::Auth | WebError::Cookie => EventIssue::Auth,
            WebError::RateLimited => EventIssue::RateLimited,
            WebError::Truncated => EventIssue::Coverage,
            _ => EventIssue::Unavailable,
        };
        if error == WebError::RateLimited {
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
            let issue = if link.status != SyncRunStatus::Completed.as_str() {
                Some(EventIssue::Failed)
            } else {
                stats.event_issue(&link.directory_id, link.known, link.requires_review)
            };
            events::finish_link(&app.pool, &link, issue).await?;
        }
        Ok(())
    }
    async fn process_batch(
        &self,
        app: &Arc<App>,
        source: (AccountId, i64),
        cookie: &WebCookie,
        task: TaskId,
        jobs: &[events::Job],
        positions: &mut HashMap<
            String,
            Result<vane_drivers::drive115::web::CurrentObject, WebError>,
        >,
    ) -> Result<(), WebError> {
        let (binding, _) = vane_db::repos::library_requests::binding(
            &app.pool,
            task.as_uuid(),
            crate::library::revision(app),
        )
        .await
        .map_err(|_| WebError::Transport)?;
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
                serde_json::from_value(job.hint.clone()).map_err(|_| WebError::Protocol)?;
            if hint.file_id != job.file_id {
                return Err(WebError::Protocol);
            }
            let position = if let Some(position) = positions.get(&hint.file_id) {
                position.clone()
            } else {
                let mut permit = slot(app, account, source_generation).await?;
                let position = permit.send(app.web115.current(cookie, &hint.file_id)).await;
                if position.as_ref().err() == Some(&WebError::RateLimited) {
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
                Err(WebError::Protocol) => (hint.parent_id.clone(), false, true),
                Err(error) => return Err(error),
            };
            let known = vane_db::repos::media_files::get_by_file_id(&app.pool, task, &hint.file_id)
                .await
                .map_err(|_| WebError::Transport)?
                .is_some()
                || vane_db::repos::cloud_dirs::by_dir_id(&app.pool, task, &hint.file_id)
                    .await
                    .map_err(|_| WebError::Transport)?
                    .is_some();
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
                .map_err(|_| WebError::Protocol)?,
            );
        }
        if app.organizing.contains(account.as_uuid()) {
            return Ok(());
        }
        let batch = Batch::new(source_generation, members).map_err(|_| WebError::Protocol)?;
        match vane_db::repos::library_requests::PgStore(app.pool.clone())
            .accept_events(&binding, &batch)
            .await
        {
            Ok(_) => app.wake_library(),
            Err(vane_library::Error::Capacity | vane_library::Error::Changed) => {}
            Err(_) => return Err(WebError::Transport),
        }
        Ok(())
    }
}
async fn slot(
    app: &App,
    account: AccountId,
    generation: i64,
) -> Result<vane_cloud::quota::Admission, WebError> {
    let (permit, ()) = app
        .governor
        .acquire_checked(
            account,
            Channel::List,
            QuotaClass::Incremental,
            Some(Duration::from_secs(30)),
            || async {
                let driver = events::request_driver(&app.pool, account, generation)
                    .await
                    .map_err(|_| WebError::Transport)?;
                if driver.is_none_or(|kind| app.provider(&kind).events.is_none()) {
                    return Err(WebError::Deferred);
                }
                Ok(())
            },
            |_| WebError::Deferred,
        )
        .await?;
    Ok(permit)
}

// Unknown timestamps must still go through ordinary disappearance checks.
fn aged_out(updated: &str, cutoff: i64) -> bool {
    updated.len() == 10
        && updated.bytes().all(|b| b.is_ascii_digit())
        && updated.parse::<i64>().is_ok_and(|t| t > 0 && t < cutoff)
}

struct Snapshot {
    items: Vec<EventHint>,
    complete: bool,
}

#[cfg(test)]
mod tests {
    use super::{AccountId, Duration, EventService, Instant, Uuid, aged_out};
    use vane_db::repos::events::Observation;

    #[test]
    fn idle_polling_resets_after_activity_truncation_or_reauthorization() {
        let service = EventService::default();
        let account = AccountId::from_uuid(Uuid::now_v7());
        let start = Instant::now();
        let poll = |secs, generation, complete, quiet| {
            service.observation(
                account,
                generation,
                complete,
                quiet,
                start + Duration::from_secs(secs),
            )
        };
        assert_eq!(poll(0, 1, true, true), Observation::Complete);
        assert_eq!(poll(899, 1, true, true), Observation::Complete);
        assert_eq!(poll(900, 1, true, true), Observation::Quiet);
        assert_eq!(poll(3600, 1, true, true), Observation::Idle);
        assert_eq!(poll(3610, 1, true, false), Observation::Complete);
        assert_eq!(poll(3670, 1, true, true), Observation::Complete);
        assert_eq!(poll(7400, 1, true, true), Observation::Idle);
        assert_eq!(poll(7410, 2, true, true), Observation::Complete);
        assert_eq!(poll(8500, 2, false, true), Observation::Partial);
        assert_eq!(poll(8510, 2, true, true), Observation::Complete);
    }

    #[test]
    fn only_unambiguous_timestamps_before_the_page_boundary_age_out() {
        let cutoff = 1_800_000_000;
        assert!(aged_out("1799999999", cutoff));
        for updated in [
            "1800000000",
            "1800000001",
            "0",
            "",
            "unknown",
            "1799999999000",
            "0000000000",
        ] {
            assert!(!aged_out(updated, cutoff));
        }
    }
}
