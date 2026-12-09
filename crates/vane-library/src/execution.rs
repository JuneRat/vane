//! Fixed-request execution and recovery rules. Adapters supply observations;
//! library decides whether they belong to this request and can finish it.
use crate::{Error, ManualMode, Request, Scope, dispatch::Completion, run_stats::RunStats};
use serde_json::Value;
use uuid::Uuid;
use vane_core::enums::{SyncRunMode, SyncRunStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    Directory,
    Subtree,
    Full,
    Incremental,
    Events,
}
impl Strategy {
    pub fn for_request(request: &Request) -> Self {
        if request.events().is_some() {
            Self::Events
        } else {
            match request.scan_mode() {
                Some(ManualMode::Full) => Self::Full,
                Some(ManualMode::Incremental) => Self::Incremental,
                None if request.scope() == Scope::Directory => Self::Directory,
                None => Self::Subtree,
            }
        }
    }
    pub fn mode(self) -> SyncRunMode {
        match self {
            Self::Directory | Self::Subtree => SyncRunMode::PathTrigger,
            Self::Full => SyncRunMode::Full,
            Self::Incremental => SyncRunMode::Incremental,
            Self::Events => SyncRunMode::Event,
        }
    }
}
pub fn run_mode(request: &Request) -> SyncRunMode {
    Strategy::for_request(request).mode()
}

/// Storage observations, not a validated entity or permission to resume.
pub struct RunEvidence<'a> {
    pub id: Uuid,
    pub task: Uuid,
    pub mode: SyncRunMode,
    pub status: SyncRunStatus,
    pub scope: Scope,
    pub relative_path: Option<&'a str>,
    pub directory_id: Option<&'a str>,
    pub checkpoint: Option<&'a Value>,
    pub finished: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    Resume,
    Settled,
}

/// The caller must hold exclusive task ownership before acting on Resume.
/// A RUNNING row is recoverable only as this exact request, never as a new run.
pub fn validate_identity(request: &Request, run: &RunEvidence<'_>) -> Result<(), Error> {
    let target = request.target();
    if run.id != request.id()
        || run.task != target.binding.task_id
        || run.mode != run_mode(request)
        || run.scope != request.scope()
        || run.relative_path != Some(target.relative_path.as_str())
        || run.directory_id != Some(target.directory_id.as_str())
    {
        return Err(Error::Changed);
    }
    Ok(())
}

pub fn recovery(request: &Request, run: &RunEvidence<'_>) -> Result<Recovery, Error> {
    validate_identity(request, run)?;
    let target = request.target();
    let active = matches!(
        run.status,
        SyncRunStatus::Running | SyncRunStatus::PausedCooldown
    );
    if active == run.finished {
        return Err(Error::Invalid);
    }
    if !active {
        return Ok(Recovery::Settled);
    }
    let checkpoint = run.checkpoint.ok_or(Error::Invalid)?;
    let valid = match Strategy::for_request(request) {
        Strategy::Directory => {
            checkpoint
                .get("directory_observation")
                .and_then(Value::as_bool)
                == Some(true)
                && checkpoint.get("target").and_then(Value::as_str)
                    == Some(target.relative_path.as_str())
        }
        Strategy::Subtree | Strategy::Full => {
            checkpoint.get("target").and_then(Value::as_str) == Some(target.relative_path.as_str())
                && checkpoint
                    .get("target_dir_id")
                    .is_none_or(|id| id.as_str() == Some(target.directory_id.as_str()))
        }
        Strategy::Incremental => checkpoint
            .get("next_offset")
            .and_then(Value::as_u64)
            .is_some(),
        Strategy::Events => request
            .events()
            .is_some_and(|batch| checkpoint == &batch.checkpoint()),
    };
    if !valid {
        return Err(Error::Changed);
    }
    Ok(Recovery::Resume)
}

pub fn completion(
    request: &Request,
    run: &RunEvidence<'_>,
    stats: &RunStats,
) -> Result<Option<Completion>, Error> {
    if recovery(request, run)? == Recovery::Resume {
        return Ok(None);
    }
    Ok(Some(match run.status {
        SyncRunStatus::Cancelled => Completion::Cancelled,
        SyncRunStatus::DeleteFrozen => Completion::Incomplete,
        SyncRunStatus::Completed => {
            let incomplete = [
                stats.truncated_dirs,
                stats.failed_dirs,
                stats.download_failures,
                stats.fs_errors,
                stats.conflicts_create,
                stats.conflicts_move,
                stats.unsupported_renames,
                stats.skipped_no_play_key,
                stats.unknown_parent_skipped,
                if request.events().is_some() {
                    0
                } else {
                    stats.cross_root_skipped
                },
                stats.repair_skipped,
            ]
            .into_iter()
            .any(|count| count > 0);
            let event_review = request.events().is_some_and(|batch| {
                batch.members().iter().any(|m| {
                    m.requires_review()
                        || (m.known()
                            && stats
                                .event_outside_directories
                                .iter()
                                .any(|id| id == m.directory_id()))
                })
            });
            if incomplete || event_review || stats.materialization_incomplete {
                Completion::Incomplete
            } else {
                Completion::Complete
            }
        }
        _ => Completion::Failed,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actions, Binding, ManualOptions, Origin, State, Target};
    fn request(strategy: Strategy) -> Request {
        let binding = Binding {
            task_id: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            root_id: "0".into(),
            root_path: "/".into(),
            generation: 1,
            revision: "a".repeat(64),
        };
        let (origin, scope, manual, path, directory) = match strategy {
            Strategy::Directory => (Origin::Scheduled, Scope::Directory, None, "Movie", "10"),
            Strategy::Subtree => (
                Origin::Webhook(Uuid::now_v7()),
                Scope::Subtree,
                None,
                "Movie",
                "10",
            ),
            Strategy::Full => (
                Origin::Manual,
                Scope::Subtree,
                Some(ManualOptions {
                    mode: ManualMode::Full,
                    force: false,
                }),
                "",
                "0",
            ),
            Strategy::Incremental => (
                Origin::Manual,
                Scope::Subtree,
                Some(ManualOptions {
                    mode: ManualMode::Incremental,
                    force: false,
                }),
                "",
                "0",
            ),
            Strategy::Events => unreachable!(),
        };
        Request::restore_with_manual(
            Uuid::now_v7(),
            origin,
            "fixed".into(),
            Target {
                binding,
                directory_id: directory.into(),
                relative_path: path.into(),
            },
            State::Waiting,
            None,
            false,
            scope,
            Actions::Upsert,
            manual,
        )
        .unwrap()
    }
    fn evidence<'a>(request: &'a Request, checkpoint: &'a Value) -> RunEvidence<'a> {
        RunEvidence {
            id: request.id(),
            task: request.target().binding.task_id,
            mode: run_mode(request),
            status: SyncRunStatus::Running,
            scope: request.scope(),
            relative_path: Some(&request.target().relative_path),
            directory_id: Some(&request.target().directory_id),
            checkpoint: Some(checkpoint),
            finished: false,
        }
    }
    #[test]
    fn each_fixed_strategy_requires_its_original_binding_and_checkpoint() {
        for strategy in [
            Strategy::Directory,
            Strategy::Subtree,
            Strategy::Full,
            Strategy::Incremental,
        ] {
            let request = request(strategy);
            let cp = serde_json::json!({"target":request.target().relative_path,"directory_observation":true,"next_offset":0});
            let mut run = evidence(&request, &cp);
            assert_eq!(recovery(&request, &run), Ok(Recovery::Resume));
            run.id = Uuid::now_v7();
            assert_eq!(recovery(&request, &run), Err(Error::Changed));
            run.id = request.id();
            run.directory_id = Some("20");
            assert_eq!(recovery(&request, &run), Err(Error::Changed));
            run.directory_id = Some(&request.target().directory_id);
            run.scope = Scope::Selection;
            assert_eq!(recovery(&request, &run), Err(Error::Changed));
            run.scope = request.scope();
            run.checkpoint = None;
            assert_eq!(recovery(&request, &run), Err(Error::Invalid));
            run.checkpoint = Some(&cp);
            run.finished = true;
            assert_eq!(recovery(&request, &run), Err(Error::Invalid));
            run.status = SyncRunStatus::Completed;
            run.checkpoint = None;
            assert_eq!(recovery(&request, &run), Ok(Recovery::Settled));
        }
    }
    #[test]
    fn complete_runs_with_unsettled_materialization_never_succeed() {
        let request = request(Strategy::Full);
        let cp = serde_json::json!({"target":""});
        let mut run = evidence(&request, &cp);
        let mut stats = RunStats::default();
        assert_eq!(completion(&request, &run, &stats), Ok(None));
        run.status = SyncRunStatus::Completed;
        run.finished = true;
        assert_eq!(
            completion(&request, &run, &stats),
            Ok(Some(Completion::Complete))
        );
        stats.materialization_incomplete = true;
        assert_eq!(
            completion(&request, &run, &stats),
            Ok(Some(Completion::Incomplete))
        );
        stats.materialization_incomplete = false;
        stats.fs_errors = 1;
        assert_eq!(
            completion(&request, &run, &stats),
            Ok(Some(Completion::Incomplete))
        );
        stats.fs_errors = 0;
        stats.download_failures = 1;
        assert_eq!(
            completion(&request, &run, &stats),
            Ok(Some(Completion::Incomplete))
        );
        run.status = SyncRunStatus::Cancelled;
        assert_eq!(
            completion(&request, &run, &stats),
            Ok(Some(Completion::Cancelled))
        );
        run.status = SyncRunStatus::AbortedError;
        assert_eq!(
            completion(&request, &run, &stats),
            Ok(Some(Completion::Failed))
        );
    }

    #[test]
    fn event_recovery_preserves_exact_membership_and_review_evidence() {
        let template = request(Strategy::Incremental);
        let batch = crate::events::Batch::new(
            1,
            vec![
                crate::events::Member::new(
                    Uuid::now_v7(),
                    3,
                    "100".into(),
                    "10".into(),
                    false,
                    false,
                    true,
                )
                .unwrap(),
            ],
        )
        .unwrap();
        let request = Request::restore_with_events(
            Uuid::now_v7(),
            Origin::EventBatch,
            batch.key(),
            template.target().clone(),
            State::Waiting,
            None,
            false,
            Scope::Selection,
            Actions::Upsert,
            None,
            None,
            Some(batch.clone()),
        )
        .unwrap();
        let checkpoint = batch.checkpoint();
        let mut run = evidence(&request, &checkpoint);
        assert_eq!(recovery(&request, &run), Ok(Recovery::Resume));
        let wrong = serde_json::json!({"members": []});
        run.checkpoint = Some(&wrong);
        assert_eq!(recovery(&request, &run), Err(Error::Changed));
        run.status = SyncRunStatus::Completed;
        run.finished = true;
        run.checkpoint = None;
        let mut stats = RunStats {
            cross_root_skipped: 1,
            ..RunStats::default()
        };
        assert_eq!(
            completion(&request, &run, &stats),
            Ok(Some(Completion::Complete))
        );
        stats.event_outside_directories.push("10".into());
        assert_eq!(
            completion(&request, &run, &stats),
            Ok(Some(Completion::Incomplete))
        );
    }
}
