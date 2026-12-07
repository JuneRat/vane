//! Durable, fixed-identity archive-to-sync delivery. No cloud mutation here.
//! Request -> root registry -> task locks; external reads never hold a SQL transaction.
use crate::{
    AccountDirectory, App, OrchestrationError, PgAccountDirectory, organizer::CompleteScan,
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, watch};
use uuid::Uuid;
use vane_core::{
    enums::{AccountStatus, DriverKind, OrganizerSyncStatus as Status, QuotaClass, SyncRunStatus},
    ids::{AccountId, FileId, SyncRunId, TaskId},
    path::validate_relative_path,
};
use vane_db::{
    DbError, LockDomain,
    repos::{organizer_sync as repo, sync_tasks},
};
use vane_drivers::{ErrorKind, PathNode};
use vane_sync::{Channel, PathRequestAdmission, SyncError};

type Worker = (watch::Sender<bool>, tokio::task::JoinHandle<()>);

#[derive(Default)]
pub(crate) struct Service {
    wake: Arc<Notify>,
    closed: Arc<AtomicBool>,
    worker: Mutex<Option<Worker>>,
}

impl Service {
    pub(crate) fn start(&self, app: &Arc<App>) {
        let weak = Arc::downgrade(app);
        let wake = Arc::clone(&self.wake);
        let closed = Arc::clone(&self.closed);
        let (stop, mut stopped) = watch::channel(false);
        let handle = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    _ = stopped.changed() => break,
                    _ = wake.notified() => {},
                    _ = tick.tick() => {},
                }
                if closed.load(Ordering::SeqCst) {
                    break;
                }
                let Some(app) = weak.upgrade() else {
                    break;
                };
                let requests = match repo::due(&app.pool, 32).await {
                    Ok(ids) => ids,
                    Err(_) => {
                        tracing::warn!(
                            "organizer sync work selection failed; durable requests retained"
                        );
                        continue;
                    }
                };
                for id in requests {
                    if closed.load(Ordering::SeqCst) {
                        break;
                    }
                    if dispatch(&app, id).await.is_err() {
                        // Untrusted row/driver errors must not expose credentials in logs.
                        tracing::warn!(request_id=%id,"organizer sync delivery deferred; inspect durable request");
                    }
                }
            }
        });
        *self.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some((stop, handle));
    }

    pub(crate) fn notify(&self) {
        self.wake.notify_one();
    }

    pub(crate) fn stop(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some((stop, _)) = self
            .worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = stop.send(true);
        }
    }

    pub(crate) async fn join_until(&self, deadline: tokio::time::Instant) -> bool {
        self.stop();
        let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((_, handle)) = worker {
            crate::app::join_until(handle, deadline).await
        } else {
            false
        }
    }
}

struct Recheck {
    review: bool,
    issue: &'static str,
}
impl Recheck {
    fn review(issue: &'static str) -> Self {
        Self {
            review: true,
            issue,
        }
    }
    fn wait(issue: &'static str) -> Self {
        Self {
            review: false,
            issue,
        }
    }
}
fn upstream(error: OrchestrationError) -> Recheck {
    let limited = match error {
        OrchestrationError::AdmissionDenied | OrchestrationError::InCooldown { .. } => true,
        OrchestrationError::Driver(e) => e.kind() == ErrorKind::RateLimited,
        _ => false,
    };
    Recheck::wait(if limited {
        "rate_limited"
    } else {
        "upstream_unavailable"
    })
}

fn chain_matches(nodes: &[PathNode], request: &repo::StoredSyncRequest) -> bool {
    let rule = &request.completion.snapshot().rule;
    let directory = request.handoff.directory();
    let Some(task) = &request.handoff.snapshot().task else {
        return false;
    };
    if nodes.len() < 2
        || nodes.len() > 128
        || nodes.first().is_none_or(|n| n.cid != "0")
        || nodes
            .last()
            .is_none_or(|n| n.cid != directory.directory_id || n.name != directory.name)
        || nodes
            .get(nodes.len() - 2)
            .is_none_or(|n| n.cid != rule.target_dir_id)
    {
        return false;
    }
    let mut path = String::new();
    let mut seen = HashSet::new();
    let mut target = false;
    let mut root = false;
    for (index, node) in nodes.iter().enumerate() {
        if FileId::new(&node.cid).is_err()
            || (node.cid != "0" && node.cid.starts_with('0'))
            || !seen.insert(&node.cid)
        {
            return false;
        }
        if index > 0 {
            if node.name.contains(['/', '\\'])
                || node.name.chars().any(char::is_control)
                || validate_relative_path(&node.name).is_err()
            {
                return false;
            }
            path.push('/');
            path.push_str(&node.name);
        }
        let current = if path.is_empty() { "/" } else { path.as_str() };
        target |= node.cid == rule.target_dir_id && current == rule.target_dir_path;
        root |= node.cid == task.root_id && current == task.root_path;
    }
    target && root && path == directory.absolute_path
}

async fn verify_archive(
    app: &App,
    request: &repo::StoredSyncRequest,
    contents: bool,
) -> Result<(), Recheck> {
    let account = Uuid::parse_str(&request.completion.snapshot().rule.account_id)
        .map_err(|_| Recheck::review("task_binding_changed"))?;
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(AccountId::from_uuid(account))
        .await
        .map_err(|_| Recheck::wait("upstream_unavailable"))?;
    if info.driver_kind != DriverKind::Open115 {
        return Err(Recheck::review("task_binding_changed"));
    }
    if info.status != AccountStatus::Active {
        return Err(Recheck::wait("upstream_unavailable"));
    }
    let directory = FileId::new(&request.handoff.directory().directory_id)
        .map_err(|_| Recheck::review("archive_root_changed"))?;
    let driver = app
        .drivers
        .get(info.driver_kind)
        .ok_or(Recheck::wait("upstream_unavailable"))?;
    let chain = app
        .upstream
        .call(
            &info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_secs(30),
            Duration::from_secs(30),
            |creds| {
                let driver = Arc::clone(&driver);
                let directory = directory.clone();
                async move { driver.dir_ancestors(&creds, &directory).await }
            },
        )
        .await
        .map_err(upstream)?;
    if !chain_matches(&chain, request) {
        return Err(Recheck::review("archive_root_changed"));
    }
    if contents {
        let mut scan =
            CompleteScan::new(app, &info).map_err(|_| Recheck::wait("upstream_unavailable"))?;
        let rows = scan.list(&directory).await.map_err(|error| match error {
            crate::organizer::ScanError::Upstream(error) => upstream(error),
            _ => Recheck::review("archive_facts_changed"),
        })?;
        let mut actual = BTreeMap::new();
        for entry in rows {
            let (id, fact) = crate::organizer_execution::fact(entry)
                .map_err(|_| Recheck::review("archive_facts_changed"))?;
            actual.insert(id, fact);
        }
        let expected = request
            .execution
            .journal
            .expected(false)
            .map_err(|_| Recheck::review("archive_facts_changed"))?
            .into_iter()
            .filter(|(_, f)| f.parent_id == directory.as_str())
            .collect::<BTreeMap<_, _>>();
        if actual != expected {
            return Err(Recheck::review("archive_facts_changed"));
        }
    }
    Ok(())
}

async fn defer(
    app: &App,
    request: &repo::StoredSyncRequest,
    issue: Recheck,
) -> Result<(), DbError> {
    repo::defer_status(
        &app.pool,
        &request.handoff,
        request.status,
        issue.review,
        issue.issue,
    )
    .await
}

async fn dispatch(app: &Arc<App>, id: Uuid) -> Result<(), DbError> {
    if app.organizer_sync.closed.load(Ordering::SeqCst) {
        return Ok(());
    }
    let Some(request_lock) = app.locks.try_acquire(LockDomain::OrganizerSync, id).await? else {
        return Ok(());
    };
    let outcome = async {
        let Some(request) = repo::get(&app.pool, id).await? else {
            return Ok(());
        };
        if !matches!(request.status, Status::Pending | Status::Accepted) {
            return Ok(());
        }
        let Some(root_lock) = app
            .locks
            .try_acquire(LockDomain::SyncRoots, Uuid::nil())
            .await?
        else {
            defer(app, &request, Recheck::wait("task_busy")).await?;
            return Ok(());
        };
        let outcome = dispatch_under_roots(app, id, request).await;
        root_lock.unlock().await?;
        outcome
    }
    .await;
    request_lock.unlock().await?;
    outcome
}

async fn dispatch_under_roots(
    app: &Arc<App>,
    id: Uuid,
    mut request: repo::StoredSyncRequest,
) -> Result<(), DbError> {
    let original = repo::bound_run(&app.pool, &request.handoff).await?;
    if original.is_some() && request.status == Status::Pending {
        // Durable admission proves ownership even when association had not committed.
        repo::accept(&app.pool, &request.handoff).await?;
        request.status = Status::Accepted;
        request.sync_run_id = Some(id);
    }
    if original.as_ref().is_some_and(|r| {
        r.status()
            .is_ok_and(|s| !matches!(s, SyncRunStatus::Running | SyncRunStatus::PausedCooldown))
    }) {
        return Ok(());
    }
    let binding = request
        .handoff
        .snapshot()
        .task
        .as_ref()
        .ok_or_else(|| DbError::invariant("dispatch task missing"))?;
    let task_id = TaskId::from_uuid(
        Uuid::parse_str(&binding.task_id)
            .map_err(|_| DbError::invariant("dispatch task invalid"))?,
    );
    let task = sync_tasks::get(&app.pool, task_id).await?;
    let changed = task.as_ref().is_none_or(|t| {
        t.account_id().to_string() != request.completion.snapshot().rule.account_id
            || t.remote_root_id().as_str() != binding.root_id
            || t.remote_root_path().as_str() != binding.root_path
    });
    if changed {
        defer(app, &request, Recheck::review("task_binding_changed")).await?;
        return Ok(());
    }
    if task.as_ref().is_some_and(|t| !t.enabled()) {
        defer(app, &request, Recheck::wait("task_disabled")).await?;
        return Ok(());
    }
    if original.is_none()
        && let Err(issue) = verify_archive(app, &request, true).await
    {
        defer(app, &request, issue).await?;
        return Ok(());
    }
    if app.organizer_sync.closed.load(Ordering::SeqCst) {
        defer(app, &request, Recheck::wait("server_stopping")).await?;
        return Ok(());
    }
    let directory = FileId::new(&request.handoff.directory().directory_id)
        .map_err(|_| DbError::invariant("dispatch directory invalid"))?;
    let admission = match app
        .engine
        .try_reserve_path_request(
            task_id,
            SyncRunId::from_uuid(id),
            &binding.relative_path,
            &directory,
        )
        .await
    {
        Ok(admission) => admission,
        Err(error) => {
            let issue = match error {
                SyncError::TaskBusy(_) => Recheck::wait("task_busy"),
                SyncError::TaskDisabled(_) => Recheck::wait("task_disabled"),
                SyncError::CoolingDown(_) => Recheck::wait("rate_limited"),
                SyncError::Inconsistent(_) => Recheck::review("sync_admission_failed"),
                _ => Recheck::wait("sync_admission_failed"),
            };
            defer(app, &request, issue).await?;
            return Ok(());
        }
    };
    repo::accept(&app.pool, &request.handoff).await?;
    request.status = Status::Accepted;
    request.sync_run_id = Some(id);
    match admission {
        PathRequestAdmission::Settled(_) => {}
        PathRequestAdmission::Reserved(reservation) => {
            if original.is_some() {
                // On recovery normal new files may exist; retain the accepted request,
                // but verify its original absolute ancestry before resuming the same run.
                if let Err(issue) = verify_archive(app, &request, false).await {
                    defer(app, &request, issue).await?;
                    drop(reservation);
                    return Ok(());
                }
            }
            if let Err(reservation) = app.runs.spawn_with(reservation, |reservation| async move {
                if reservation.run().await.is_err() {
                    tracing::warn!("organizer sync run stopped; durable run state retained");
                }
            }) {
                // No abandon: retain RUNNING/PAUSED for the exact request on restart.
                defer(app, &request, Recheck::wait("server_stopping")).await?;
                drop(reservation);
            }
            return Ok(());
        }
    }
    Ok(())
}

/// Deterministic dispatch without relying on the periodic timer in offline PG tests.
#[cfg(feature = "test-hooks")]
pub async fn dispatch_for_test(app: &Arc<App>, id: Uuid) -> Result<(), DbError> {
    dispatch(app, id).await
}

#[cfg(feature = "test-hooks")]
pub async fn suspend_periodic_for_test(app: &App) {
    let worker = app
        .organizer_sync
        .worker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some((stop, handle)) = worker {
        let _ = stop.send(true);
        crate::app::join_until(handle, tokio::time::Instant::now() + Duration::from_secs(1)).await;
    }
}

#[cfg(feature = "test-hooks")]
pub fn resume_periodic_for_test(app: &Arc<App>) {
    app.organizer_sync.start(app);
}
