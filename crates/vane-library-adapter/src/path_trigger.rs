//! Checkpointed subtree scanning of an admitted immutable directory identity.
use crate::{
    AdapterError,
    error::Result,
    pipeline::{DriverOutcome, ListingResult, RunCtx, Stop},
};
use vane_core::ids::FileId;
use vane_library::traversal::{Checkpoint, QueueEntry};
use vane_library::traversal_rules::{Chain, interpret_chain};

pub(crate) async fn run(ctx: &RunCtx<'_>, checkpoint: Option<Checkpoint>) -> Result<ListingResult> {
    let target = ctx.path_target.as_deref().ok_or_else(|| {
        AdapterError::Inconsistent("subtree request requires a fixed path".into())
    })?;
    let id = ctx.path_requested_id.as_ref().ok_or_else(|| {
        AdapterError::Inconsistent("subtree request requires a fixed directory identity".into())
    })?;
    let initial = Checkpoint::seeded(
        QueueEntry {
            dir_id: id.to_string(),
            rel_path: target.into(),
            depth: 0,
        },
        usize::from(ctx.policy.config.max_concurrent_dir_fetches),
        target,
    );
    let cp = checkpoint.unwrap_or(initial);
    if cp.validate().is_err()
        || cp.target.as_deref() != Some(target)
        || cp.target_dir_id.as_deref() != Some(id.as_str())
    {
        return Ok(ListingResult::aborted(
            "fixed subtree checkpoint identity changed",
        ));
    }
    match verify(ctx, id, target, &cp).await {
        Ok(true) => ctx.bfs(Some(cp)).await,
        Ok(false) => Ok(ListingResult::aborted(
            "fixed subtree directory identity or location changed",
        )),
        Err(stop) => stop.into_listing(),
    }
}

async fn verify(
    ctx: &RunCtx<'_>,
    id: &FileId,
    rel: &str,
    cp: &Checkpoint,
) -> std::result::Result<bool, Stop> {
    let root = ctx.task.remote_root_id().as_str();
    if rel.is_empty() {
        return Ok(id.as_str() == root);
    }
    let chain = match &ctx.verified_root {
        Some(root) => DriverOutcome::Ok(root.chain.clone()),
        None => ctx.ancestors(id).await,
    };
    match chain {
        DriverOutcome::Ok(nodes) => match interpret_chain(&nodes, id.as_str(), root) {
            Chain::Inside { rel_path, records } if rel_path == rel => {
                let records: Vec<vane_db::rows::CloudDirRecord> =
                    records.into_iter().map(Into::into).collect();
                vane_db::repos::cloud_dirs::upsert_many(
                    ctx.db(),
                    ctx.task.id(),
                    ctx.run_seq,
                    &records,
                )
                .await?;
                Ok(true)
            }
            _ => Ok(false),
        },
        DriverOutcome::Failed => Ok(false),
        DriverOutcome::Aborted(reason) => Err(Stop::Aborted(reason)),
        DriverOutcome::Paused => {
            ctx.pause_with(&serde_json::to_value(cp)?).await?;
            Err(Stop::Paused)
        }
    }
}
