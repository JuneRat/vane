//! Organizer-specific effect verification for the shared library dispatcher.
use crate::{
    AccountDirectory, App, OrchestrationError, PgAccountDirectory, organizer::CompleteScan,
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;
use vane_cloud::enums::AccountStatus;
use vane_core::{
    enums::QuotaClass,
    ids::{AccountId, FileId},
    path::validate_relative_path,
};
use vane_db::repos::organizer_sync as repo;
use vane_drivers::{ErrorKind, PathNode};
use vane_library_adapter::{Channel, pipeline::VerifiedRoot};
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
    let rule = request.completion.effective_rule();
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
        || !request.completion.single_level(directory)
            && rule.config.append_folder.is_none()
            && nodes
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
) -> Result<VerifiedRoot, Recheck> {
    let account = Uuid::parse_str(&request.completion.snapshot().rule.account_id)
        .map_err(|_| Recheck::review("task_binding_changed"))?;
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(AccountId::from_uuid(account))
        .await
        .map_err(|_| Recheck::wait("upstream_unavailable"))?;
    if app
        .provider(info.driver_kind().as_str())
        .organizer
        .is_none()
    {
        return Err(Recheck::review("task_binding_changed"));
    }
    if info.status() != AccountStatus::Active {
        return Err(Recheck::wait("upstream_unavailable"));
    }
    let directory = FileId::new(&request.handoff.directory().directory_id)
        .map_err(|_| Recheck::review("archive_root_changed"))?;
    let driver = app
        .drivers
        .get(info.driver_kind())
        .ok_or(Recheck::wait("upstream_unavailable"))?;
    let reads = crate::organizer::Reads::default();
    let pages = if contents {
        let mut scan = CompleteScan::with_reads(app, &info, Some(&reads))
            .map_err(|_| Recheck::wait("upstream_unavailable"))?;
        scan.list_pages(&directory)
            .await
            .map_err(|error| match error {
                crate::organizer::ScanError::Upstream(error) => upstream(error),
                _ => Recheck::review("archive_facts_changed"),
            })?
    } else {
        BTreeMap::new()
    };
    let mut paths = reads
        .finish()
        .map_err(|_| Recheck::review("archive_root_changed"))?;
    let chain = match paths.remove(directory.as_str()) {
        Some(nodes) => nodes,
        None => app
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
            .map_err(upstream)?,
    };
    if !chain_matches(&chain, request) {
        return Err(Recheck::review("archive_root_changed"));
    }
    if contents
        && (!request.completion.effective_rule().config.rename_only
            || request.completion.single_level(request.handoff.directory()))
    {
        let changed = &request.completion.snapshot().renamed_ids;
        let single = request.completion.single_level(request.handoff.directory());
        let expected = request
            .execution
            .journal
            .expected(false)
            .map_err(|_| Recheck::review("archive_facts_changed"))?
            .into_iter()
            .filter(|(id, f)| {
                f.parent_id == directory.as_str() && (!single || changed.contains(id))
            })
            .collect::<BTreeMap<_, _>>();
        // The journal deliberately ignores directory mtimes (including
        // newly created folders). Files still require the verified mtime.
        let mut remaining = expected;
        for entry in pages.values().flat_map(|page| &page.entries) {
            let (id, mut fact) = vane_organizer::observed_execution_fact(entry.clone())
                .map_err(|_| Recheck::review("archive_facts_changed"))?;
            if single && !changed.contains(&id) {
                continue;
            }
            let Some(saved) = remaining.remove(&id) else {
                return Err(Recheck::review("archive_facts_changed"));
            };
            if fact.is_dir {
                fact.mtime = saved.mtime.clone();
            }
            if fact != saved {
                return Err(Recheck::review("archive_facts_changed"));
            }
        }
        if !remaining.is_empty() {
            return Err(Recheck::review("archive_facts_changed"));
        }
    }
    Ok(VerifiedRoot { chain, pages })
}

pub(crate) async fn verify(
    app: &App,
    request: &vane_library::Request,
) -> Result<VerifiedRoot, vane_library::dispatch::VerificationError> {
    use vane_library::{Issue, dispatch::VerificationError};
    let saved = repo::get(&app.pool, request.id())
        .await
        .map_err(|_| VerificationError::Wait(Issue::CloudUnavailable))?
        .ok_or(VerificationError::Review(Issue::TargetChanged))?;
    let contents = repo::bound_run(&app.pool, &saved.handoff)
        .await
        .map_err(|_| VerificationError::Review(Issue::TargetChanged))?
        .is_none();
    verify_archive(app, &saved, contents)
        .await
        .map_err(|error| {
            let issue = match error.issue {
                "archive_facts_changed" => Issue::ArchiveFactsChanged,
                "archive_root_changed" => Issue::ArchiveRootChanged,
                "task_binding_changed" => Issue::BindingChanged,
                "rate_limited" => Issue::RateLimited,
                _ => Issue::CloudUnavailable,
            };
            if error.review {
                VerificationError::Review(issue)
            } else {
                VerificationError::Wait(issue)
            }
        })
}

#[cfg(feature = "test-hooks")]
pub async fn dispatch_for_test(app: &Arc<App>, id: Uuid) -> Result<(), vane_library::Error> {
    crate::library::dispatch_for_test(app, id).await
}
#[cfg(feature = "test-hooks")]
pub async fn suspend_periodic_for_test(app: &App) {
    crate::library::suspend_for_test(app).await;
}
#[cfg(feature = "test-hooks")]
pub fn resume_periodic_for_test(app: &Arc<App>) {
    *app.library_worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(vane_jobs::Worker::spawn(
        Arc::new(crate::library::Source(Arc::downgrade(app))),
    ));
}
