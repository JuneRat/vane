//! Request fulfillment rules. Execution adapters retain exclusive ownership
//! during a dispatch and recheck eligibility after reserving materialization.
use crate::{Binding, Error, Issue, Request, State, Store};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    Complete,
    Incomplete,
    Failed,
    Cancelled,
}
impl Completion {
    fn result(self) -> (State, Option<Issue>) {
        match self {
            Self::Complete => (State::Succeeded, None),
            Self::Incomplete => (State::NeedsReview, Some(Issue::Incomplete)),
            Self::Failed => (State::Failed, Some(Issue::ExecutionFailed)),
            Self::Cancelled => (State::Cancelled, None),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eligibility {
    Ready,
    Wait(Issue),
    Review(Issue),
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationError {
    Wait(Issue),
    Review(Issue),
}

/// The adapter owns run allocation, local effects and their recovery evidence.
/// No connection, transaction, lock or HTTP type crosses this port.
#[async_trait::async_trait]
pub trait Materializer: Send + Sync {
    async fn binding(&self, task: Uuid) -> Result<(Binding, bool), Error>;
    async fn completed(&self, request: &Request) -> Result<Option<Completion>, Error>;
    async fn busy(&self, task: Uuid) -> Result<bool, Error>;
    async fn verify(&self, request: &Request) -> Result<(), VerificationError>;
    /// Persist cancellation; return true only after no executor owns the run.
    async fn cancel(&self, request: &Request) -> Result<bool, Error>;
    /// Reserve this exact request, recheck `eligibility` under the reservation,
    /// then mark running and launch. Busy/shutdown retain the durable request.
    async fn start(&self, request: &Request) -> Result<(), Error>;
}

pub async fn eligibility(
    store: &dyn Store,
    executor: &dyn Materializer,
    request: &Request,
) -> Result<Eligibility, Error> {
    if request.cancelled() || !store.authorized(request).await? {
        return Ok(Eligibility::Cancel);
    }
    let (binding, enabled) = executor.binding(request.target().binding.task_id).await?;
    if binding != request.target().binding {
        return Ok(Eligibility::Review(Issue::BindingChanged));
    }
    if !enabled && !request.manual().is_some_and(|options| options.force) {
        return Ok(Eligibility::Wait(Issue::Disabled));
    }
    Ok(Eligibility::Ready)
}

pub async fn settle(
    store: &dyn Store,
    executor: &dyn Materializer,
    request: &Request,
) -> Result<bool, Error> {
    let Some(completion) = executor.completed(request).await? else {
        return Ok(false);
    };
    let (state, issue) = completion.result();
    store.update(request.id(), state, issue).await?;
    Ok(true)
}

pub async fn apply_eligibility(
    store: &dyn Store,
    executor: &dyn Materializer,
    request: &Request,
    decision: Eligibility,
) -> Result<bool, Error> {
    let (state, issue) = match decision {
        Eligibility::Ready => return Ok(true),
        Eligibility::Wait(issue) => (State::Waiting, Some(issue)),
        Eligibility::Review(issue) => (State::NeedsReview, Some(issue)),
        Eligibility::Cancel => {
            if !executor.cancel(request).await? {
                return Ok(false);
            }
            (State::Cancelled, None)
        }
    };
    store.update(request.id(), state, issue).await?;
    Ok(false)
}

/// Called with exclusive dispatch ownership; waiting never consumes another run.
pub async fn dispatch(
    store: &dyn Store,
    executor: &dyn Materializer,
    id: Uuid,
) -> Result<(), Error> {
    let Some(request) = store.get(id).await? else {
        return Ok(());
    };
    if request.state().terminal() {
        return Ok(());
    }
    if request.cancelled() {
        apply_eligibility(store, executor, &request, Eligibility::Cancel).await?;
        return Ok(());
    }
    if settle(store, executor, &request).await? {
        return Ok(());
    }
    let decision = eligibility(store, executor, &request).await?;
    if !apply_eligibility(store, executor, &request, decision).await?
        || request.state() == State::NeedsReview
    {
        return Ok(());
    }
    if executor.busy(request.target().binding.task_id).await? {
        if request.state() == State::Running {
            // Keep the retry cursor moving so active runs cannot monopolize
            // the bounded due page ahead of requests waiting on other tasks.
            return store.update(id, State::Running, None).await;
        }
        return store.update(id, request.state(), Some(Issue::Busy)).await;
    }
    match executor.verify(&request).await {
        Ok(()) => executor.start(&request).await,
        Err(VerificationError::Wait(issue)) => store.update(id, State::Waiting, Some(issue)).await,
        Err(VerificationError::Review(issue)) => {
            store.update(id, State::NeedsReview, Some(issue)).await
        }
    }
}
