//! Current-state, bounded event reconciliation. No event authorizes deletion.
use crate::{
    SyncError,
    bfs::QueueEntry,
    error::Result,
    incremental::{Chain, interpret_chain},
    pipeline::{DriverOutcome, ListingResult, PageResult, RunCtx, classify_page},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use vane_core::{ids::FileId, path::validate_relative_path};
use vane_db::{repos::sync_runs, rows::CloudDirRecord};

/// Durable input consists only of an immutable remote directory ID and traversal policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRequest {
    pub directory_id: String,
    pub recursive: bool,
}
impl EventRequest {
    pub fn validate(&self) -> Result<()> {
        FileId::new(&self.directory_id)?;
        Ok(())
    }
}

/// A bounded batch in one task. Repeated directories are deliberate: they represent
/// distinct hints and allow the run to report how many reconciliations were merged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventBatch {
    pub requests: Vec<EventRequest>,
}
impl EventBatch {
    pub fn single(request: EventRequest) -> Self {
        Self {
            requests: vec![request],
        }
    }
    pub fn validate(&self) -> Result<()> {
        if self.requests.is_empty() || self.requests.len() > 64 {
            return Err(SyncError::Inconsistent(
                "event batch must contain 1–64 hints".into(),
            ));
        }
        for request in &self.requests {
            request.validate()?;
        }
        Ok(())
    }
    pub(crate) fn decode(value: serde_json::Value) -> serde_json::Result<Self> {
        if value.get("requests").is_some() {
            serde_json::from_value(value)
        } else {
            // Pre-batching checkpoints retain their exact directory selection.
            serde_json::from_value(value).map(Self::single)
        }
    }
}

struct Resolved {
    entry: QueueEntry,
    recursive: bool,
    ancestors: HashSet<String>,
}

/// Only a live ancestor ID can establish coverage. A shallow root never covers children.
fn seeds(resolved: Vec<Resolved>) -> Vec<Resolved> {
    let covered: HashSet<_> = resolved
        .iter()
        .filter(|child| {
            resolved.iter().any(|parent| {
                parent.recursive
                    && parent.entry.dir_id != child.entry.dir_id
                    && child.ancestors.contains(&parent.entry.dir_id)
            })
        })
        .map(|r| r.entry.dir_id.clone())
        .collect();
    resolved
        .into_iter()
        .filter(|r| !covered.contains(&r.entry.dir_id))
        .collect()
}

pub(crate) async fn list(ctx: &RunCtx<'_>, batch: &EventBatch) -> Result<ListingResult> {
    batch.validate()?;
    let cp = serde_json::to_value(batch)?;
    // Pages, names and coverage can change: resolve everything again on resume.
    sync_runs::restart_listing(ctx.db(), ctx.run_id, &cp).await?;
    ctx.stat(|s| {
        s.event_hints = batch.requests.len() as u64;
        s.event_merged = 0;
        s.event_outside_directories.clear();
        s.truncated_dirs = 0;
    });
    let root = ctx.task.remote_root_id().as_str();
    let mut unique = BTreeMap::<String, bool>::new();
    for request in &batch.requests {
        *unique.entry(request.directory_id.clone()).or_default() |= request.recursive;
    }
    let mut resolved = Vec::new();
    let mut outside = HashSet::new();
    for (id, requested_recursive) in unique {
        let (rel, records, ancestors) = if id == root {
            (
                String::new(),
                vec![CloudDirRecord {
                    dir_id: root.into(),
                    parent_dir_id: None,
                    remote_rel_path: String::new(),
                    remote_mtime: None,
                }],
                HashSet::new(),
            )
        } else {
            let chain = match ctx.ancestors(&FileId::new(&id)?).await {
                DriverOutcome::Ok(nodes) => nodes,
                DriverOutcome::Paused => {
                    ctx.pause_with(&cp).await?;
                    return Ok(ListingResult::paused());
                }
                DriverOutcome::Aborted(reason) => return Ok(ListingResult::aborted(reason)),
                DriverOutcome::Failed => return Ok(ListingResult::failed()),
            };
            match interpret_chain(&chain, &id, root) {
                Chain::Inside { rel_path, records } => {
                    validate_relative_path(&rel_path)?;
                    let ancestors = records.iter().map(|r| r.dir_id.clone()).collect();
                    (rel_path, records, ancestors)
                }
                Chain::Outside => {
                    outside.insert(id.clone());
                    ctx.stat(|s| {
                        s.cross_root_skipped += 1;
                        s.event_outside_directories.push(id);
                    });
                    continue;
                }
                Chain::ParentOnly { .. } => {
                    return Ok(ListingResult::aborted(
                        "event directory has an incomplete ancestor chain",
                    ));
                }
            }
        };
        vane_db::repos::cloud_dirs::upsert_many(ctx.db(), ctx.task.id(), ctx.run_seq, &records)
            .await?;
        if requested_recursive && id == root {
            ctx.stat(|s| s.truncated_dirs += 1);
        }
        let recursive = requested_recursive && id != root;
        resolved.push(Resolved {
            entry: QueueEntry {
                dir_id: id,
                rel_path: rel,
                depth: 0,
            },
            recursive,
            ancestors,
        });
    }
    let seeds = seeds(resolved);
    let saved = batch
        .requests
        .iter()
        .filter(|r| !outside.contains(&r.directory_id))
        .count()
        .saturating_sub(seeds.len());
    let mut queue: VecDeque<_> = seeds.into_iter().map(|r| (r.entry, r.recursive)).collect();
    let mut seen = HashSet::new();
    let mut pages = 0;
    let max_dirs = ctx.policy.config.path_trigger_max_dirs.min(256);
    while let Some((entry, recursive)) = queue.pop_front() {
        if !ctx.task.sync_options().includes_directory(&entry.rel_path) {
            continue;
        }
        if !seen.insert(entry.dir_id.clone()) {
            continue;
        }
        if seen.len() > max_dirs as usize {
            ctx.stat(|s| s.truncated_dirs += 1);
            break;
        }
        let mut offset = 0;
        loop {
            if pages >= 20 {
                ctx.stat(|s| s.truncated_dirs += 1);
                return Ok(ListingResult::default());
            }
            let page = match ctx.list_page(&FileId::new(&entry.dir_id)?, offset).await {
                PageResult::Page(page) => page,
                PageResult::Paused => {
                    ctx.pause_with(&cp).await?;
                    return Ok(ListingResult::paused());
                }
                PageResult::Aborted(reason) => return Ok(ListingResult::aborted(reason)),
                PageResult::Failed => return Ok(ListingResult::failed()),
            };
            if page
                .entries
                .iter()
                .any(|e| e.parent_id.as_str() != entry.dir_id)
                || page.next_offset.is_some_and(|n| n <= offset)
            {
                return Err(SyncError::Inconsistent(
                    "invalid event directory page".into(),
                ));
            }
            let classified = classify_page(
                &ctx.policy.config.classifier,
                ctx.task.sync_options(),
                &entry,
                &page,
                ctx.policy.config.max_depth,
            );
            let (records, children): (Vec<_>, Vec<_>) = classified.dirs.into_iter().unzip();
            ctx.commit_page(&classified.items, &records, &cp).await?;
            ctx.stat(|s| {
                s.samples_skipped += u64::from(classified.samples);
                s.truncated_dirs += u64::from(classified.too_deep);
            });
            if recursive {
                queue.extend(children.into_iter().map(|c| (c, true)));
            }
            pages += 1;
            match page.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
    }
    if ctx.stats_snapshot().truncated_dirs == 0 {
        ctx.stat(|s| s.event_merged = saved as u64);
    }
    Ok(ListingResult::default())
}
