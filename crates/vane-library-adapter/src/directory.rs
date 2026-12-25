//! Single-directory observations with durable page facts and cooperative slices.
use crate::{
    AdapterError,
    error::Result,
    pipeline::{DriverOutcome, ListingResult, PageResult, RunCtx, classify_page},
};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};
use vane_core::{ids::FileId, path::validate_relative_path};
use vane_db::repos::{library_observations as repo, sync_runs};
use vane_library::entity::MediaFile;
use vane_library::traversal::QueueEntry;
use vane_library::{Request, observation};

struct IdentityReader<'a, 'b>(&'a RunCtx<'b>);
#[async_trait::async_trait]
impl vane_cloud::DirectoryReader for IdentityReader<'_, '_> {
    async fn ancestors(
        &self,
        id: &str,
    ) -> std::result::Result<Vec<vane_cloud::Node>, vane_cloud::Error> {
        if id == "0" {
            return Ok(vec![vane_cloud::Node {
                id: "0".into(),
                name: String::new(),
            }]);
        }
        match self
            .0
            .ancestors(&FileId::new(id).map_err(|_| vane_cloud::Error::Incomplete)?)
            .await
        {
            DriverOutcome::Ok(nodes) => Ok(nodes
                .into_iter()
                .map(|n| vane_cloud::Node {
                    id: n.cid,
                    name: n.name,
                })
                .collect()),
            DriverOutcome::Paused | DriverOutcome::Failed | DriverOutcome::Aborted(_) => {
                Err(vane_cloud::Error::Unavailable)
            }
        }
    }
    async fn list(
        &self,
        _: &str,
        _: u64,
    ) -> std::result::Result<vane_cloud::Page, vane_cloud::Error> {
        Err(vane_cloud::Error::Incomplete)
    }
}
pub(crate) async fn verify_identity(
    ctx: &RunCtx<'_>,
    binding: &vane_library::Binding,
    directory: &str,
    path: &str,
) -> Result<()> {
    vane_cloud::verify(
        &IdentityReader(ctx),
        &binding.root_id,
        &binding.root_path,
        directory,
        path,
    )
    .await
    .map_err(|_| {
        AdapterError::Inconsistent("cleanup directory identity could not be verified".into())
    })?;
    ctx.check_cancelled().await
}
pub(crate) async fn verify(ctx: &RunCtx<'_>, request: &Request) -> Result<()> {
    ctx.check_cancelled().await?;
    let target = request.target();
    verify_identity(
        ctx,
        &target.binding,
        &target.directory_id,
        &target.relative_path,
    )
    .await?;
    ctx.check_cancelled().await?;
    // Configuration and organizer claims can change while an HTTP call is in flight.
    let (current, enabled) = vane_db::repos::library_requests::binding(
        ctx.db(),
        target.binding.task_id,
        target.binding.revision.clone(),
    )
    .await
    .map_err(|_| AdapterError::Inconsistent("directory binding unavailable".into()))?;
    if !vane_db::repos::recovery::allowed(ctx.db()).await?
        || !enabled
        || vane_db::repos::accounts::get(ctx.db(), ctx.account_id)
            .await?
            .is_none_or(|a| a.status != "ACTIVE")
        || current != target.binding
        || !Arc::ptr_eq(&ctx.policy, &ctx.engine.policy())
        || vane_db::repos::organizer_executions::blocks_task(ctx.db(), target.binding.task_id)
            .await?
    {
        return Err(AdapterError::Inconsistent(
            "directory binding or write admission changed".into(),
        ));
    }
    Ok(())
}
async fn stop(ctx: &RunCtx<'_>, request: &Request, reason: &str) -> Result<ListingResult> {
    // A finished parent remains historical evidence when its later review
    // expires or is interrupted. It cannot authorize effects on a failed run.
    if repo::get(ctx.db(), request.id())
        .await?
        .is_none_or(|o| o.state != "complete")
    {
        repo::gap(ctx.db(), request.id(), reason).await?;
    }
    Ok(ListingResult::aborted(reason))
}
pub(crate) async fn list(ctx: &RunCtx<'_>) -> Result<ListingResult> {
    let request = ctx
        .directory_request
        .as_ref()
        .ok_or_else(|| AdapterError::Inconsistent("directory request missing".into()))?;
    let saved = repo::begin(ctx.db(), request.id()).await?;
    if saved.state == "gap" {
        return Ok(ListingResult::aborted(
            "directory observation has a coverage gap",
        ));
    }
    if (time::OffsetDateTime::now_utc() - saved.started_at).whole_seconds()
        > observation::MAX_AGE_SECONDS
    {
        return stop(ctx, request, "directory observation expired").await;
    }
    if ctx.verified_root.is_none() && verify(ctx, request).await.is_err() {
        return stop(ctx, request, "directory identity changed or unavailable").await;
    }
    let mut progress = saved.progress()?;
    let deadline = Instant::now() + Duration::from_secs(observation::SLICE_SECONDS);
    let first_page = progress.pages();
    let entry = QueueEntry {
        dir_id: request.target().directory_id.clone(),
        rel_path: request.target().relative_path.clone(),
        depth: 0,
    };
    while !progress.complete() {
        ctx.check_cancelled().await?;
        if progress.pages() - first_page >= observation::SLICE_PAGES || Instant::now() >= deadline {
            sync_runs::set_status(
                ctx.db(),
                ctx.run_id,
                vane_library::enums::SyncRunStatus::PausedCooldown,
                Some("directory observation time/page slice"),
            )
            .await?;
            return Ok(ListingResult::paused());
        }
        let driver = Arc::clone(&ctx.driver);
        let id = FileId::new(&entry.dir_id)?;
        let offset = progress.offset();
        let page: PageResult = if let Some(root) = &ctx.verified_root
            && !root.pages.is_empty()
        {
            root.pages
                .get(&offset)
                .cloned()
                .map_or(PageResult::Failed, PageResult::Page)
        } else {
            ctx.call_driver("directory observation", move |creds| {
                let driver = Arc::clone(&driver);
                let id = id.clone();
                async move {
                    driver
                        .list_dir(&creds, &id, offset, observation::PAGE_SIZE)
                        .await
                }
            })
            .await
            .into()
        };
        let page = match page {
            PageResult::Page(page) => page,
            PageResult::Paused => {
                ctx.cool_down().await;
                return Ok(ListingResult::paused());
            }
            PageResult::Aborted(_) | PageResult::Failed => {
                return stop(ctx, request, "directory listing unavailable").await;
            }
        };
        let Ok(next) = progress.page(page.total_count, page.entries.len(), page.next_offset) else {
            return stop(
                ctx,
                request,
                "directory pagination incomplete or inconsistent",
            )
            .await;
        };
        let mut seen = HashSet::new();
        let mut objects = Vec::with_capacity(page.entries.len());
        for object in &page.entries {
            let id = object.file_id.as_str();
            if id.starts_with('0')
                || id == entry.dir_id
                || object.parent_id.as_str() != entry.dir_id
                || !seen.insert(id)
                || object.name.len() > 1024
                || validate_relative_path(&object.name).is_err()
                || object.name.contains(['/', '\\'])
                || object.name.chars().any(char::is_control)
            {
                return stop(
                    ctx,
                    request,
                    "directory contains invalid or duplicate identities",
                )
                .await;
            }
            objects.push((id.to_owned(),serde_json::json!({"parent_id":object.parent_id.as_str(),"name":object.name,"directory":object.is_dir,"size_bytes":object.size_bytes,"sha1":object.sha1.as_ref().map(|v|v.as_str()),"mtime":object.mtime})));
        }
        // Discover child directories, but do not recurse during this observation.
        let classified = classify_page(
            &ctx.policy.config.classifier,
            ctx.task.sync_options(),
            &entry,
            &page,
            ctx.policy.config.max_depth,
        );
        let dirs: Vec<_> = classified
            .dirs
            .into_iter()
            .map(|(record, _)| record)
            .collect();
        if !repo::commit_page(
            ctx.db(),
            request,
            progress.offset(),
            next,
            &objects,
            &classified.items,
            &dirs,
            ctx.run_seq,
        )
        .await?
        {
            return stop(ctx, request, "directory identities repeated across pages").await;
        }
        ctx.stat(|s| {
            s.remote_files += classified.items.len() as u64;
            s.dirs += dirs.len() as u64;
            s.directory_requests += 1;
        });
        progress = next;
    }
    if verify(ctx, request).await.is_err() {
        return stop(ctx, request, "directory changed after listing").await;
    }
    repo::complete(ctx.db(), request.id()).await?;
    if request.actions() != vane_library::Actions::Reconcile {
        return Ok(ListingResult::default());
    }
    vane_db::repos::library_subtrees::register(
        ctx.db(),
        request,
        ctx.run_seq,
        ctx.task.sync_options(),
    )
    .await?;
    let store = vane_db::repos::library_subtrees::Store {
        pool: ctx.db().clone(),
        request: request.id(),
        seq: ctx.run_seq,
    };
    vane_library::subtree::Store::finish(&store)
        .await
        .map_err(|_| AdapterError::Inconsistent("subtree review unavailable".into()))?;
    if vane_library::subtree::Store::next(&store)
        .await
        .map_err(|_| AdapterError::Inconsistent("subtree review unavailable".into()))?
        .is_none()
    {
        return Ok(ListingResult::default());
    }
    let reader = SubtreeReader {
        ctx,
        request,
        deadline: Instant::now() + Duration::from_secs(observation::SLICE_SECONDS),
    };
    let result = vane_library::subtree::inspect(&store, &reader).await;
    ctx.check_cancelled().await?;
    match result {
        Ok(vane_library::subtree::Slice::Complete) => Ok(ListingResult::default()),
        Ok(vane_library::subtree::Slice::Paused) | Err(vane_library::Error::Capacity) => {
            sync_runs::set_status(
                ctx.db(),
                ctx.run_id,
                vane_library::enums::SyncRunStatus::PausedCooldown,
                Some("known subtree review slice"),
            )
            .await?;
            Ok(ListingResult::paused())
        }
        Err(_) => Ok(ListingResult::aborted("known subtree review interrupted")),
    }
}

/// Only an authoritative current-ID negative may authorize cleanup. Content
/// hashes are irrelevant: an object may change contents while keeping its ID.
pub(crate) async fn missing(ctx: &RunCtx<'_>, file: &MediaFile) -> Result<bool> {
    use vane_drivers::ObjectPresence;
    let driver = Arc::clone(&ctx.driver);
    let id = file.file_id().clone();
    let query = id.clone();
    let result = ctx
        .call_driver("automatic cleanup object recheck", move |creds| {
            let driver = Arc::clone(&driver);
            let query = query.clone();
            async move { driver.object_presence(&creds, &query).await }
        })
        .await;
    // Admission may change while the object lookup is in flight.
    crate::deletes::verify(ctx).await?;
    match result {
        DriverOutcome::Ok(ObjectPresence::Present(found)) if found == id => {
            repo::record_presence(ctx.db(), file.id(), file.row_version(), ctx.run_seq).await?;
            Ok(false)
        }
        DriverOutcome::Ok(ObjectPresence::Missing) => Ok(true),
        DriverOutcome::Ok(ObjectPresence::Unknown | ObjectPresence::Present(_)) => Ok(false),
        _ => Err(AdapterError::RecheckAborted(
            "automatic cleanup object identity unavailable".into(),
        )),
    }
}

struct SubtreeReader<'a, 'b> {
    ctx: &'a RunCtx<'b>,
    request: &'a Request,
    deadline: Instant,
}
#[async_trait::async_trait]
impl vane_library::subtree::Reader for SubtreeReader<'_, '_> {
    async fn check(&self) -> std::result::Result<(), vane_library::Error> {
        if Instant::now() >= self.deadline {
            return Err(vane_library::Error::Capacity);
        }
        self.ctx
            .check_cancelled()
            .await
            .map_err(|_| vane_library::Error::Changed)?;
        verify(self.ctx, self.request)
            .await
            .map_err(|_| vane_library::Error::Changed)
    }
    async fn presence(
        &self,
        id: &str,
    ) -> std::result::Result<vane_cloud::driver::ObjectPresence, vane_library::Error> {
        presence(self.ctx, id)
            .await
            .map_err(|_| vane_library::Error::Unavailable)
    }
}
pub(crate) async fn presence(
    ctx: &RunCtx<'_>,
    id: &str,
) -> Result<vane_cloud::driver::ObjectPresence> {
    let driver = Arc::clone(&ctx.driver);
    let id = FileId::new(id)?;
    match ctx
        .call_driver("known subtree current identity", move |creds| {
            let driver = Arc::clone(&driver);
            let id = id.clone();
            async move { driver.object_presence(&creds, &id).await }
        })
        .await
    {
        DriverOutcome::Ok(result) => Ok(result),
        _ => Err(AdapterError::RecheckAborted(
            "known subtree identity unavailable".into(),
        )),
    }
}
