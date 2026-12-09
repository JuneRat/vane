//! Explicit new-key retries retain the original target and action scope.
use crate::{
    AdmissionError, Binding, Error, ManualMode, ManualOptions, Origin, Request, State, Store,
    validate_key,
};
use uuid::Uuid;

pub fn supported(request: &Request) -> bool {
    !matches!(request.origin(), Origin::Organizer | Origin::EventBatch)
}

pub fn plan(original: &Request, key: &str, binding: &Binding) -> Result<Request, Error> {
    validate_key(key)?;
    if key == original.key() {
        return Err(Error::Conflict);
    }
    if !supported(original) || !matches!(original.state(), State::Failed | State::Cancelled) {
        return Err(Error::Invalid);
    }
    if &original.target().binding != binding {
        return Err(Error::Changed);
    }
    let (origin, options) = if original.origin() == Origin::Cron {
        (
            Origin::Manual,
            Some(ManualOptions {
                mode: ManualMode::Incremental,
                force: false,
            }),
        )
    } else {
        (original.origin(), original.manual())
    };
    Request::restore_with_manual(
        Uuid::now_v7(),
        origin,
        key.into(),
        original.target().clone(),
        State::Waiting,
        None,
        false,
        original.scope(),
        original.actions(),
        options,
    )
}

#[async_trait::async_trait]
pub trait RetryStore: Store {
    async fn find_retry(&self, task: Uuid, key: &str) -> Result<Option<(Uuid, Request)>, Error>;
    /// Recheck original terminal state, exact binding, authorization and capacity
    /// under the short admission transaction, then persist request and relation.
    async fn accept_retry(&self, original: &Request, next: &Request) -> Result<Request, Error>;
}

pub async fn accept(
    store: &dyn RetryStore,
    reader: &dyn vane_cloud::DirectoryReader,
    original: &Request,
    key: &str,
    binding: &Binding,
) -> Result<Request, AdmissionError> {
    validate_key(key)?;
    if let Some((parent, next)) = store.find_retry(binding.task_id, key).await? {
        return if parent == original.id() {
            Ok(next)
        } else {
            Err(Error::Conflict.into())
        };
    }
    let next = plan(original, key, binding)?;
    if !store.authorized(original).await? {
        return Err(Error::Changed.into());
    }
    let target = original.target();
    // Verify the recorded ID; never resolve a replacement by its old name.
    vane_cloud::verify(
        reader,
        &binding.root_id,
        &binding.root_path,
        &target.directory_id,
        &target.relative_path,
    )
    .await?;
    Ok(store.accept_retry(original, &next).await?)
}

/// A retry relation is durable provenance, including after either run settles.
pub fn validate_relation(original: &Request, next: &Request) -> Result<(), Error> {
    let expected = plan(original, next.key(), &next.target().binding)?;
    if original.id() == next.id()
        || expected.target() != next.target()
        || expected.origin() != next.origin()
        || expected.scope() != next.scope()
        || expected.actions() != next.actions()
        || expected.manual() != next.manual()
        || next.events().is_some()
        || next.cron().is_some()
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actions, Scope, Target};
    fn original(origin: Origin, state: State) -> Request {
        let (scope, actions, manual, cron) = match origin {
            Origin::Scheduled | Origin::Event => (Scope::Directory, Actions::Reconcile, None, None),
            Origin::Manual => (
                Scope::Subtree,
                Actions::Upsert,
                Some(ManualOptions {
                    mode: ManualMode::Full,
                    force: true,
                }),
                None,
            ),
            _ => (Scope::Subtree, Actions::Upsert, None, None),
        };
        Request::restore_with_events(
            Uuid::now_v7(),
            origin,
            "original".into(),
            Target {
                binding: Binding {
                    task_id: Uuid::now_v7(),
                    account_id: Uuid::now_v7(),
                    root_id: "0".into(),
                    root_path: "/".into(),
                    generation: 1,
                    revision: "a".repeat(64),
                },
                directory_id: "9007199254740993".into(),
                relative_path: "Movie".into(),
            },
            state,
            None,
            false,
            scope,
            actions,
            manual,
            cron,
            None,
        )
        .unwrap()
    }
    #[test]
    fn retry_preserves_exact_target_scope_authority_and_options() {
        for source in [
            Origin::Manual,
            Origin::Webhook(Uuid::now_v7()),
            Origin::Scheduled,
            Origin::Event,
        ] {
            let original = original(source, State::Cancelled);
            let next = plan(&original, "new", &original.target().binding).unwrap();
            assert_ne!(next.id(), original.id());
            assert_eq!(next.target(), original.target());
            assert_eq!(next.origin(), source);
            assert_eq!(next.scope(), original.scope());
            assert_eq!(next.actions(), original.actions());
            assert_eq!(next.manual(), original.manual());
            assert_eq!(next.state(), State::Waiting);
            assert!(!next.cancelled());
            assert_eq!(validate_relation(&original, &next), Ok(()));
        }
    }
    #[test]
    fn retry_requires_settlement_new_key_and_unchanged_binding() {
        for state in [
            State::Waiting,
            State::Running,
            State::NeedsReview,
            State::Succeeded,
        ] {
            let original = original(Origin::Manual, state);
            assert_eq!(
                plan(&original, "new", &original.target().binding).unwrap_err(),
                Error::Invalid
            );
        }
        let original = original(Origin::Manual, State::Failed);
        assert_eq!(
            plan(&original, "original", &original.target().binding).unwrap_err(),
            Error::Conflict
        );
        let mut binding = original.target().binding.clone();
        binding.generation += 1;
        assert_eq!(
            plan(&original, "new", &binding).unwrap_err(),
            Error::Changed
        );
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;
    use crate::{Actions, Scope, Target};
    #[test]
    fn cron_retry_is_one_shot_and_never_duplicates_the_schedule_identity() {
        let trigger =
            crate::schedule::Trigger::new(Uuid::now_v7(), "0 * * * * *".into(), 1_800_000_000)
                .unwrap();
        let original = Request::restore_with_events(
            Uuid::now_v7(),
            Origin::Cron,
            trigger.key(),
            Target {
                binding: Binding {
                    task_id: Uuid::now_v7(),
                    account_id: Uuid::now_v7(),
                    root_id: "0".into(),
                    root_path: "/".into(),
                    generation: 1,
                    revision: "a".repeat(64),
                },
                relative_path: String::new(),
                directory_id: "0".into(),
            },
            State::Failed,
            None,
            false,
            Scope::Subtree,
            Actions::Upsert,
            None,
            Some(trigger),
            None,
        )
        .unwrap();
        let next = plan(&original, "one-shot", &original.target().binding).unwrap();
        assert_eq!(next.origin(), Origin::Manual);
        assert_eq!(
            next.manual(),
            Some(ManualOptions {
                mode: ManualMode::Incremental,
                force: false
            })
        );
        assert!(next.cron().is_none());
        assert_eq!(validate_relation(&original, &next), Ok(()));
    }
}
