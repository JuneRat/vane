//! Library request contracts. HTTP, SQL and filesystem implementations are adapters.
use uuid::Uuid;
use vane_core::{ids::FileId, path::validate_relative_path};
pub use vane_jobs::State;
pub mod cleanup;
pub mod dispatch;
pub mod entity;
pub mod enums;
pub mod events;
pub mod execution;
pub mod materialize;
pub mod names;
pub mod observation;
pub mod progress;
pub mod repair;
pub mod retry;
pub mod run_stats;
pub mod schedule;
pub mod subtree;
pub mod sync_options;
pub use observation::{Actions, Scope};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("invalid request")]
    Invalid,
    #[error("idempotency key already names another request")]
    Conflict,
    #[error("request capacity exhausted")]
    Capacity,
    #[error("request store unavailable")]
    Unavailable,
    #[error("binding or authorization changed")]
    Changed,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub task_id: Uuid,
    pub account_id: Uuid,
    pub root_id: String,
    pub root_path: String,
    pub generation: i64,
    /// Hash of all materialization-affecting configuration, never credentials.
    pub revision: String,
}
impl Binding {
    pub fn validate(&self) -> Result<(), Error> {
        if self.generation < 1
            || self.task_id.is_nil()
            || self.account_id.is_nil()
            || FileId::new(&self.root_id).is_err()
            || vane_core::path::RemotePath::new(&self.root_path).is_err()
            || self.revision.len() != 64
            || !self.revision.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    pub fn relative(&self, path: &str) -> Result<String, Error> {
        if path.chars().any(char::is_control) {
            return Err(Error::Invalid);
        }
        let path = path.trim();
        if path.is_empty()
            || path.len() > 1024
            || path.contains('\\')
            || path.chars().any(char::is_control)
        {
            return Err(Error::Invalid);
        }
        let relative = if path.starts_with('/') {
            path.trim_end_matches('/')
                .strip_prefix(self.root_path.trim_end_matches('/'))
                .and_then(|p| p.strip_prefix('/'))
                .ok_or(Error::Invalid)?
        } else {
            path
        };
        validate_relative_path(relative).map_err(|_| Error::Invalid)?;
        if relative.split('/').count() > 64 {
            return Err(Error::Invalid);
        }
        Ok(relative.to_owned())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub binding: Binding,
    pub relative_path: String,
    pub directory_id: String,
}
impl Target {
    pub fn validate(&self) -> Result<(), Error> {
        self.validate_scope(Scope::Subtree)
    }
    pub fn validate_scope(&self, scope: Scope) -> Result<(), Error> {
        self.binding.validate()?;
        if scope == Scope::Directory && self.relative_path.is_empty() {
            return if self.directory_id == self.binding.root_id {
                Ok(())
            } else {
                Err(Error::Invalid)
            };
        }
        if self.binding.relative(&self.relative_path)? != self.relative_path
            || self.directory_id == "0"
            || self.directory_id.starts_with('0')
            || FileId::new(&self.directory_id).is_err()
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    Capacity,
    Busy,
    Disabled,
    CloudUnavailable,
    RateLimited,
    BindingChanged,
    AuthorizationRevoked,
    TargetChanged,
    Stopping,
    Incomplete,
    ExecutionFailed,
    OrganizerBlocked,
    ArchiveFactsChanged,
    ArchiveRootChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Webhook(Uuid),
    Organizer,
    Scheduled,
    Event,
    Manual,
    Cron,
    EventBatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ManualMode {
    Full,
    Incremental,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManualOptions {
    pub mode: ManualMode,
    pub force: bool,
}
impl ManualOptions {
    /// Manual paths are explicit and relative; only `/` selects the task root.
    pub fn relative(self, directory: Option<&str>) -> Result<String, Error> {
        match (self.mode, directory) {
            (ManualMode::Incremental, None) | (ManualMode::Full, Some("/")) => Ok(String::new()),
            (ManualMode::Full, Some(path)) => {
                validate_relative_path(path).map_err(|_| Error::Invalid)?;
                if path.len() > 1024
                    || path.contains('\\')
                    || path.split('/').count() > 64
                    || path.chars().any(char::is_control)
                {
                    return Err(Error::Invalid);
                }
                Ok(path.to_owned())
            }
            _ => Err(Error::Invalid),
        }
    }
}

/// Rehydration always goes through `new`; serde cannot bypass the invariant.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Request {
    id: Uuid,
    origin: Origin,
    key: String,
    target: Target,
    state: State,
    issue: Option<Issue>,
    cancel_requested: bool,
    scope: Scope,
    actions: Actions,
    manual: Option<ManualOptions>,
    cron: Option<schedule::Trigger>,
    events: Option<events::Batch>,
}
impl Request {
    pub fn new(
        id: Uuid,
        caller_id: Uuid,
        key: String,
        target: Target,
        state: State,
        issue: Option<Issue>,
        cancel_requested: bool,
    ) -> Result<Self, Error> {
        Self::restore(
            id,
            Origin::Webhook(caller_id),
            key,
            target,
            state,
            issue,
            cancel_requested,
        )
    }
    pub fn restore(
        id: Uuid,
        origin: Origin,
        key: String,
        target: Target,
        state: State,
        issue: Option<Issue>,
        cancel_requested: bool,
    ) -> Result<Self, Error> {
        Self::restore_scoped(
            id,
            origin,
            key,
            target,
            state,
            issue,
            cancel_requested,
            Scope::Subtree,
            Actions::Upsert,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn restore_scoped(
        id: Uuid,
        origin: Origin,
        key: String,
        target: Target,
        state: State,
        issue: Option<Issue>,
        cancel_requested: bool,
        scope: Scope,
        actions: Actions,
    ) -> Result<Self, Error> {
        Self::restore_with_manual(
            id,
            origin,
            key,
            target,
            state,
            issue,
            cancel_requested,
            scope,
            actions,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn restore_with_manual(
        id: Uuid,
        origin: Origin,
        key: String,
        target: Target,
        state: State,
        issue: Option<Issue>,
        cancel_requested: bool,
        scope: Scope,
        actions: Actions,
        manual: Option<ManualOptions>,
    ) -> Result<Self, Error> {
        Self::restore_with_metadata(
            id,
            origin,
            key,
            target,
            state,
            issue,
            cancel_requested,
            scope,
            actions,
            manual,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn restore_with_metadata(
        id: Uuid,
        origin: Origin,
        key: String,
        target: Target,
        state: State,
        issue: Option<Issue>,
        cancel_requested: bool,
        scope: Scope,
        actions: Actions,
        manual: Option<ManualOptions>,
        cron: Option<schedule::Trigger>,
    ) -> Result<Self, Error> {
        Self::restore_with_events(
            id,
            origin,
            key,
            target,
            state,
            issue,
            cancel_requested,
            scope,
            actions,
            manual,
            cron,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn restore_with_events(
        id: Uuid,
        origin: Origin,
        key: String,
        target: Target,
        state: State,
        issue: Option<Issue>,
        cancel_requested: bool,
        scope: Scope,
        actions: Actions,
        manual: Option<ManualOptions>,
        cron: Option<schedule::Trigger>,
        events: Option<events::Batch>,
    ) -> Result<Self, Error> {
        validate_key(&key)?;
        if (origin == Origin::EventBatch) != events.is_some()
            || (scope == Scope::Selection) != events.is_some()
            || (origin == Origin::Manual) != manual.is_some()
            || (origin == Origin::Cron) != cron.is_some()
        {
            return Err(Error::Invalid);
        }
        if let Some(batch) = &events {
            target.validate_scope(Scope::Directory)?;
            if !target.relative_path.is_empty() || actions != Actions::Upsert || key != batch.key()
            {
                return Err(Error::Invalid);
            }
        } else if manual.is_some() || cron.is_some() {
            // Only explicitly validated scan origins can select the task root.
            target.validate_scope(if target.relative_path.is_empty() {
                Scope::Directory
            } else {
                scope
            })?;
            if scope != Scope::Subtree
                || actions != Actions::Upsert
                || ((cron.is_some() || manual.is_some_and(|o| o.mode == ManualMode::Incremental))
                    && !target.relative_path.is_empty())
                || cron.as_ref().is_some_and(|trigger| key != trigger.key())
            {
                return Err(Error::Invalid);
            }
        } else {
            target.validate_scope(scope)?;
        }
        if matches!(origin, Origin::Webhook(_) | Origin::Organizer)
            && (actions != Actions::Upsert
                || !(scope == Scope::Subtree
                    || origin == Origin::Organizer && scope == Scope::Directory))
        {
            return Err(Error::Invalid);
        }
        if matches!(origin, Origin::Scheduled | Origin::Event) && scope != Scope::Directory {
            return Err(Error::Invalid);
        }
        if id.is_nil() || matches!(origin, Origin::Webhook(id) if id.is_nil()) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            id,
            origin,
            key,
            target,
            state,
            issue,
            cancel_requested,
            scope,
            actions,
            manual,
            cron,
            events,
        })
    }
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn caller_id(&self) -> Option<Uuid> {
        match self.origin {
            Origin::Webhook(id) => Some(id),
            Origin::Organizer
            | Origin::Scheduled
            | Origin::Event
            | Origin::Manual
            | Origin::Cron
            | Origin::EventBatch => None,
        }
    }
    pub fn origin(&self) -> Origin {
        self.origin
    }
    pub fn scope(&self) -> Scope {
        self.scope
    }
    pub fn actions(&self) -> Actions {
        self.actions
    }
    pub fn manual(&self) -> Option<ManualOptions> {
        self.manual
    }
    pub fn cron(&self) -> Option<&schedule::Trigger> {
        self.cron.as_ref()
    }
    pub fn events(&self) -> Option<&events::Batch> {
        self.events.as_ref()
    }
    /// Scan strategy is independent of who admitted the request.
    pub fn scan_mode(&self) -> Option<ManualMode> {
        self.manual
            .map(|o| o.mode)
            .or_else(|| self.cron.as_ref().map(|_| ManualMode::Incremental))
    }
    pub fn replay_manual(&self, options: ManualOptions, relative: &str) -> Result<(), Error> {
        if self.manual == Some(options) && self.target.relative_path == relative {
            Ok(())
        } else {
            Err(Error::Conflict)
        }
    }
    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn target(&self) -> &Target {
        &self.target
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn issue(&self) -> Option<Issue> {
        self.issue
    }
    pub fn cancelled(&self) -> bool {
        self.cancel_requested
    }
    pub fn replay(&self, path: &str) -> Result<(), Error> {
        if self.target.binding.relative(path)? == self.target.relative_path {
            Ok(())
        } else {
            Err(Error::Conflict)
        }
    }
}
pub fn validate_key(key: &str) -> Result<(), Error> {
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error::Invalid);
    }
    Ok(())
}

#[async_trait::async_trait]
pub trait Store: Send + Sync {
    async fn find(&self, caller: Uuid, key: &str) -> Result<Option<Request>, Error>;
    async fn get(&self, id: Uuid) -> Result<Option<Request>, Error>;
    /// Atomically recheck binding/caller and bounded capacity, then insert or replay.
    async fn accept(&self, caller: Uuid, key: &str, target: &Target) -> Result<Request, Error>;
    async fn authorized(&self, request: &Request) -> Result<bool, Error>;
    async fn update(&self, id: Uuid, state: State, issue: Option<Issue>) -> Result<(), Error>;
}

#[async_trait::async_trait]
pub trait ManualStore: Store {
    async fn find_manual(&self, task: Uuid, key: &str) -> Result<Option<Request>, Error>;
    async fn accept_manual(
        &self,
        key: &str,
        target: &Target,
        options: ManualOptions,
    ) -> Result<Request, Error>;
}

pub async fn accept_manual(
    store: &dyn ManualStore,
    reader: &dyn vane_cloud::DirectoryReader,
    key: &str,
    binding: Binding,
    relative_path: String,
    options: ManualOptions,
) -> Result<Request, AdmissionError> {
    validate_key(key)?;
    if let Some(request) = store.find_manual(binding.task_id, key).await? {
        request.replay_manual(options, &relative_path)?;
        return Ok(request);
    }
    binding.validate()?;
    let directory_id = if relative_path.is_empty() {
        vane_cloud::verify(
            reader,
            &binding.root_id,
            &binding.root_path,
            &binding.root_id,
            "",
        )
        .await?;
        binding.root_id.clone()
    } else {
        vane_cloud::locate(reader, &binding.root_id, &binding.root_path, &relative_path).await?
    };
    Ok(store
        .accept_manual(
            key,
            &Target {
                binding,
                relative_path,
                directory_id,
            },
            options,
        )
        .await?)
}

/// Network observation precedes the short acceptance transaction. Retry finds
/// the original identity without locating a replacement at the same path.
pub async fn accept(
    store: &dyn Store,
    reader: &dyn vane_cloud::DirectoryReader,
    caller: Uuid,
    key: &str,
    binding: Binding,
    path: &str,
) -> Result<Request, AdmissionError> {
    validate_key(key)?;
    if let Some(request) = store.find(caller, key).await? {
        request.replay(path)?;
        return Ok(request);
    }
    binding.validate()?;
    let relative_path = binding.relative(path)?;
    let directory_id =
        vane_cloud::locate(reader, &binding.root_id, &binding.root_path, &relative_path).await?;
    Ok(store
        .accept(
            caller,
            key,
            &Target {
                binding,
                relative_path,
                directory_id,
            },
        )
        .await?)
}
#[derive(Debug, thiserror::Error)]
pub enum AdmissionError {
    #[error(transparent)]
    Request(#[from] Error),
    #[error(transparent)]
    Cloud(#[from] vane_cloud::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    fn binding() -> Binding {
        Binding {
            task_id: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            root_id: "9".into(),
            root_path: "/Media".into(),
            generation: 1,
            revision: "a".repeat(64),
        }
    }
    #[test]
    fn request_cannot_escape_binding_or_change_target_on_replay() {
        let binding = binding();
        for path in [
            "",
            "/Media",
            "/Media2/Movie",
            "../Movie",
            "a/../Movie",
            "a\\Movie",
            "\nMovie",
        ] {
            assert!(binding.relative(path).is_err(), "{path}");
        }
        let target = Target {
            binding,
            relative_path: "Movie".into(),
            directory_id: "20".into(),
        };
        let request = Request::new(
            Uuid::now_v7(),
            Uuid::now_v7(),
            "event-1".into(),
            target,
            State::Waiting,
            None,
            false,
        )
        .unwrap();
        assert!(request.replay("/Media/Movie/").is_ok());
        assert_eq!(request.replay("Another"), Err(Error::Conflict));
        assert_eq!(validate_key("a b"), Err(Error::Invalid));
    }

    #[test]
    fn manual_root_access_requires_explicit_options() {
        let binding = binding();
        let target = Target {
            directory_id: binding.root_id.clone(),
            binding,
            relative_path: String::new(),
        };
        let options = ManualOptions {
            mode: ManualMode::Full,
            force: true,
        };
        assert!(target.validate().is_err());
        let build = |origin, manual, target| {
            Request::restore_with_manual(
                Uuid::now_v7(),
                origin,
                "scan".into(),
                target,
                State::Waiting,
                None,
                false,
                Scope::Subtree,
                Actions::Upsert,
                manual,
            )
        };
        let request = build(Origin::Manual, Some(options), target.clone()).unwrap();
        assert!(request.replay_manual(options, "").is_ok());
        assert_eq!(
            request.replay_manual(
                ManualOptions {
                    force: false,
                    ..options
                },
                ""
            ),
            Err(Error::Conflict)
        );
        assert!(
            build(
                Origin::Webhook(Uuid::now_v7()),
                Some(options),
                target.clone()
            )
            .is_err()
        );
        assert!(build(Origin::Manual, None, target.clone()).is_err());
        assert!(
            build(
                Origin::Manual,
                Some(options),
                Target {
                    directory_id: "42".into(),
                    ..target
                }
            )
            .is_err()
        );
        for invalid in [
            None,
            Some(""),
            Some("../outside"),
            Some("/absolute"),
            Some("a\\b"),
            Some("a\nb"),
        ] {
            assert!(options.relative(invalid).is_err());
        }
        assert_eq!(options.relative(Some("/")), Ok(String::new()));
        let incremental = ManualOptions {
            mode: ManualMode::Incremental,
            force: false,
        };
        assert!(incremental.relative(Some("/")).is_err());
        assert_eq!(incremental.relative(None), Ok(String::new()));
    }

    #[test]
    fn cron_requires_its_trigger_and_root_upsert_strategy() {
        let target = Target {
            directory_id: "9".into(),
            relative_path: String::new(),
            binding: binding(),
        };
        let trigger =
            schedule::Trigger::new(Uuid::now_v7(), "* * * * * *".into(), 1_800_000_000).unwrap();
        let build = |origin, target, scope, actions, manual, cron, key| {
            Request::restore_with_metadata(
                Uuid::now_v7(),
                origin,
                key,
                target,
                State::Waiting,
                None,
                false,
                scope,
                actions,
                manual,
                cron,
            )
        };
        let q = build(
            Origin::Cron,
            target.clone(),
            Scope::Subtree,
            Actions::Upsert,
            None,
            Some(trigger.clone()),
            trigger.key(),
        )
        .unwrap();
        assert_eq!(q.scan_mode(), Some(ManualMode::Incremental));
        assert!(q.manual().is_none());
        for (scope, actions) in [
            (Scope::Directory, Actions::Upsert),
            (Scope::Subtree, Actions::Reconcile),
        ] {
            assert!(
                build(
                    Origin::Cron,
                    target.clone(),
                    scope,
                    actions,
                    None,
                    Some(trigger.clone()),
                    trigger.key()
                )
                .is_err()
            );
        }
        assert!(
            build(
                Origin::Cron,
                Target {
                    directory_id: "20".into(),
                    relative_path: "Movie".into(),
                    ..target.clone()
                },
                Scope::Subtree,
                Actions::Upsert,
                None,
                Some(trigger.clone()),
                trigger.key()
            )
            .is_err()
        );
        assert!(
            build(
                Origin::Cron,
                target.clone(),
                Scope::Subtree,
                Actions::Upsert,
                Some(ManualOptions {
                    mode: ManualMode::Incremental,
                    force: true
                }),
                Some(trigger.clone()),
                trigger.key()
            )
            .is_err()
        );
        assert!(
            build(
                Origin::Cron,
                target.clone(),
                Scope::Subtree,
                Actions::Upsert,
                None,
                None,
                trigger.key()
            )
            .is_err()
        );
        assert!(
            build(
                Origin::Scheduled,
                target.clone(),
                Scope::Directory,
                Actions::Upsert,
                None,
                Some(trigger.clone()),
                trigger.key()
            )
            .is_err()
        );
        assert!(
            build(
                Origin::Cron,
                target,
                Scope::Subtree,
                Actions::Upsert,
                None,
                Some(trigger),
                "forged".into()
            )
            .is_err()
        );
    }
}

pub mod traversal;

pub mod traversal_rules;
