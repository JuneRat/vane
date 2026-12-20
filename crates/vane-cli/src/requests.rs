//! Management operations on durable library requests, including unallocated runs.

use serde::Deserialize;
use uuid::Uuid;
use vane_library::State;

use super::*;

pub(super) fn command(mut args: Arguments<'_>) -> Result<AdminCommand, CliError> {
    let action = args.take()?;
    if !matches!(action, "list" | "show" | "cancel" | "wait" | "retry") {
        return Err(invalid("unknown admin requests command"));
    }
    let request_id = if action == "list" {
        None
    } else {
        Some(id(args.take()?)?)
    };
    let mut task = None;
    let mut retry_key = None;
    let mut after = None;
    let mut poll = None;
    let mut wait = None;
    while !args.0.is_empty() {
        match args.take()? {
            "--idempotency-key" if action == "retry" => {
                let key = args.take()?;
                vane_library::validate_key(key).map_err(|_| invalid("invalid idempotency key"))?;
                unique(&mut retry_key, key.to_owned())?;
            }
            "--task" => unique(&mut task, id(args.take()?)?)?,
            "--after" if action == "list" => unique(&mut after, id(args.take()?)?)?,
            "--poll-secs" if action == "wait" => unique(&mut poll, number(args.take()?, 1, 60)?)?,
            "--wait-secs" if action == "wait" => {
                unique(&mut wait, number(args.take()?, 1, 86400)?)?
            }
            _ => return Err(invalid("unknown admin requests option")),
        }
    }
    let task = task.ok_or_else(|| invalid("requests requires --task"))?;
    let base = format!("api/v1/sync-tasks/{task}/library-requests");
    let Some(request_id) = request_id else {
        let mut request = Request::get(base);
        request.query.push(("newest_first", "true".into()));
        if let Some(after) = after {
            request.query.push(("after", after.to_string()));
        }
        return Ok(AdminCommand::Request(request));
    };
    let path = format!("{base}/{request_id}");
    Ok(match action {
        "retry" => AdminCommand::Request(Request::new(
            Method::POST,
            format!("{path}/retry"),
            Some(
                serde_json::json!({"key":retry_key.ok_or_else(||invalid("retry requires --idempotency-key"))?}),
            ),
        )),
        "wait" => AdminCommand::Wait {
            request: Box::new(Request::get(path)),
            target: WaitTarget::Library {
                task,
                id: request_id,
            },
            poll: Duration::from_secs(poll.unwrap_or(2)),
            wait: Duration::from_secs(wait.unwrap_or(300)),
        },
        "cancel" => {
            AdminCommand::Request(Request::new(Method::POST, format!("{path}/cancel"), None))
        }
        _ => AdminCommand::Request(Request::get(path)),
    })
}

#[derive(Deserialize)]
struct RequestView {
    request_id: Uuid,
    task_id: Uuid,
    run_id: Uuid,
    state: State,
}

#[derive(Deserialize)]
struct RunIdentity {
    id: Uuid,
    task_id: Uuid,
}

pub(super) fn observe(value: &Value, task: Uuid, id: Uuid) -> Result<WaitOutcome, AdminError> {
    let request =
        RequestView::deserialize(&value["request"]).map_err(|_| AdminError::LibraryRequest)?;
    if request.task_id != task || request.request_id != id || request.run_id != id {
        return Err(AdminError::LibraryRequest);
    }
    // A null run is expected before allocation (and for cancellation before it).
    // Validate an existing run's ownership, but only the request decides success.
    let run = value.get("run").ok_or(AdminError::LibraryRequest)?;
    if !run.is_null() {
        let run = RunIdentity::deserialize(run).map_err(|_| AdminError::LibraryRequest)?;
        if run.id != id || run.task_id != task {
            return Err(AdminError::LibraryRequest);
        }
    }
    Ok(match request.state {
        State::Waiting | State::Running => WaitOutcome::Pending,
        State::Succeeded => WaitOutcome::Succeeded,
        State::Failed => WaitOutcome::Failed(WaitFailure::RequestFailed),
        State::Cancelled => WaitOutcome::Failed(WaitFailure::RequestCancelled),
        State::NeedsReview => WaitOutcome::Failed(WaitFailure::RequestNeedsReview),
    })
}
