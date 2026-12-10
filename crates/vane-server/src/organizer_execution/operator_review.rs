//! Session and read adapters for the organizer review application service.
use super::*;
use vane_organizer::{
    ExecutionDisposition, ExecutionReview, ObservedWorld, ReviewExecution, ReviewObserver,
    ReviewObserverError, ReviewOptions, ReviewService,
};

struct Observer<'a>(&'a App);
#[async_trait::async_trait]
impl ReviewObserver for Observer<'_> {
    async fn current(
        &self,
        execution: &ReviewExecution,
    ) -> std::result::Result<bool, ReviewObserverError> {
        if execution.environment() != Environment::Open115 {
            return Ok(false);
        }
        checked_binding(self.0, execution.plan(), false)
            .await
            .map(|_| true)
            .map_err(|_| ReviewObserverError)
    }
    async fn observe(
        &self,
        execution: &ReviewExecution,
        subject: &ExecutionJournal,
    ) -> std::result::Result<ObservedWorld, ReviewObserverError> {
        let info = checked_binding(self.0, execution.plan(), false)
            .await
            .map_err(|_| ReviewObserverError)?;
        let started = time::OffsetDateTime::now_utc();
        // An unknown mkdir has no ID to traverse. Its parent is still fully read;
        // a new directory requires a separately supplied identity before closure.
        let after = !matches!(
            subject.current(),
            Some(ExecutionCommand::CreateDirectory { .. })
        ) || subject
            .current_index()
            .is_some_and(|i| subject.snapshot().steps[i].created_id.is_some());
        let actual = world(self.0, &info, execution.plan(), Some(subject), after)
            .await
            .map_err(|_| ReviewObserverError)?;
        ObservedWorld::new(actual, started, time::OffsetDateTime::now_utc())
            .map_err(|_| ReviewObserverError)
    }
}

enum Outcome {
    Preview(Box<ExecutionReview>),
    Closed(Box<ExecutionDisposition>),
}

async fn run(
    app: &App,
    id: Uuid,
    revision: i64,
    hash: &str,
    options: ReviewOptions<'_>,
    confirmation: Option<&str>,
) -> Result<Outcome> {
    let stored = repo::get(&app.pool, id)
        .await?
        .ok_or(ExecutionError::NotFound)?;
    if stored.environment != Environment::Open115 {
        return Err(ExecutionError::EnvironmentChanged);
    }
    let rule = Uuid::parse_str(&stored.journal.snapshot().rule_id)
        .map_err(|_| ExecutionError::BindingChanged)?;
    let (rule_guard, roots_guard) = locks(app, rule).await?;
    let outcome = async {
        let claims = repo::claims(&app.pool, id).await?;
        let guards = claim_locks(app, &claims).await?;
        let store = vane_db::repos::organizer_dispositions::PgReviewStore(app.pool.clone());
        let observer = Observer(app);
        let service = ReviewService::new(&store, &observer);
        let result = match confirmation {
            Some(review) => service
                .close(id, revision, hash, review, options)
                .await
                .map(|closed| Outcome::Closed(Box::new(closed))),
            None => service
                .preview(id, revision, hash, options)
                .await
                .map(|review| Outcome::Preview(Box::new(review))),
        };
        for guard in guards {
            guard.unlock().await?;
        }
        result.map_err(ExecutionError::from)
    }
    .await;
    roots_guard.unlock().await?;
    rule_guard.unlock().await?;
    outcome
}

/// Reads current effects without continuing the execution or altering its journal.
pub async fn inspect_unknown(
    app: &App,
    id: Uuid,
    revision: i64,
    hash: &str,
    options: ReviewOptions<'_>,
) -> Result<ExecutionReview> {
    match run(app, id, revision, hash, options, None).await? {
        Outcome::Preview(review) => Ok(*review),
        Outcome::Closed(_) => Err(ExecutionError::DispositionIneligible),
    }
}

/// Reobserves the confirmed layout, then permanently closes the remaining plan.
pub async fn abandon_reviewed(
    app: &App,
    id: Uuid,
    revision: i64,
    hash: &str,
    confirmed_review: &str,
    options: ReviewOptions<'_>,
) -> Result<ExecutionDisposition> {
    match run(app, id, revision, hash, options, Some(confirmed_review)).await? {
        Outcome::Closed(disposition) => Ok(*disposition),
        Outcome::Preview(_) => Err(ExecutionError::DispositionIneligible),
    }
}
