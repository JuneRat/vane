//! Read-only refresh progress. A read never settles or replays a dispatch.
use super::RegistryError;
use serde::Serialize;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshState {
    Idle,
    Pending,
    Sending,
    Accepted,
    Retry,
    Rejected,
    Unknown,
}
impl RefreshState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Pending => "pending",
            Self::Sending => "sending",
            Self::Accepted => "accepted",
            Self::Retry => "retry",
            Self::Rejected => "rejected",
            Self::Unknown => "unknown",
        }
    }
    pub fn stored_result(value: &str) -> Result<Self, RegistryError> {
        match value {
            "pending" => Ok(Self::Pending),
            "accepted" => Ok(Self::Accepted),
            "retry" => Ok(Self::Retry),
            "rejected" => Ok(Self::Rejected),
            "unknown" => Ok(Self::Unknown),
            _ => Err(RegistryError),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshBlocker {
    RecoveryHeld,
    TaskRetired,
    TaskDisabled,
    ServerDisabled,
    InvalidConfiguration,
}

pub struct RefreshSnapshotParams {
    pub generation: Uuid,
    pub settled_generation: Option<Uuid>,
    pub sending_generation: Option<Uuid>,
    pub sending_at: Option<OffsetDateTime>,
    pub first_pending_at: OffsetDateTime,
    pub due_at: OffsetDateTime,
    pub retry_at: Option<OffsetDateTime>,
    pub last_result: RefreshState,
}
pub struct RefreshSnapshot(RefreshSnapshotParams);
impl RefreshSnapshot {
    pub fn restore(params: RefreshSnapshotParams) -> Result<Self, RegistryError> {
        if params.generation.is_nil()
            || params.settled_generation.is_some_and(|id| id.is_nil())
            || params.sending_generation.is_some_and(|id| id.is_nil())
            || params.sending_generation.is_some() != params.sending_at.is_some()
            || matches!(
                params.last_result,
                RefreshState::Idle | RefreshState::Sending
            )
        {
            return Err(RegistryError);
        }
        Ok(Self(params))
    }

    pub fn progress(&self, now: OffsetDateTime) -> RefreshProgress {
        let p = &self.0;
        let pending = Some(p.generation) != p.settled_generation;
        let state = if let Some(sending_at) = p.sending_at {
            if now - sending_at >= Duration::minutes(2) {
                RefreshState::Unknown
            } else {
                RefreshState::Sending
            }
        } else if pending {
            if p.last_result == RefreshState::Retry && p.retry_at.is_some() {
                RefreshState::Retry
            } else {
                RefreshState::Pending
            }
        } else {
            p.last_result
        };
        RefreshProgress {
            state,
            last_result: (p.last_result != RefreshState::Pending).then_some(p.last_result),
            waiting_since: pending.then_some(p.first_pending_at),
            sending_at: p.sending_at,
            next_attempt_at: (pending && p.sending_at.is_none())
                .then_some(p.due_at.max(p.retry_at.unwrap_or(p.due_at))),
            newer_pending: p.sending_generation.is_some_and(|id| id != p.generation),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct RefreshProgress {
    pub state: RefreshState,
    pub last_result: Option<RefreshState>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub waiting_since: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub sending_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_attempt_at: Option<OffsetDateTime>,
    pub newer_pending: bool,
}
impl RefreshProgress {
    pub fn idle() -> Self {
        Self {
            state: RefreshState::Idle,
            last_result: None,
            waiting_since: None,
            sending_at: None,
            next_attempt_at: None,
            newer_pending: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn params() -> RefreshSnapshotParams {
        RefreshSnapshotParams {
            generation: Uuid::from_u128(1),
            settled_generation: None,
            sending_generation: None,
            sending_at: None,
            first_pending_at: OffsetDateTime::UNIX_EPOCH,
            due_at: OffsetDateTime::UNIX_EPOCH + Duration::seconds(45),
            retry_at: None,
            last_result: RefreshState::Pending,
        }
    }
    #[test]
    fn current_generation_does_not_inherit_previous_terminal_result() {
        for previous in [
            RefreshState::Accepted,
            RefreshState::Rejected,
            RefreshState::Unknown,
        ] {
            let mut p = params();
            p.settled_generation = Some(Uuid::from_u128(2));
            p.last_result = previous;
            let view = RefreshSnapshot::restore(p)
                .unwrap()
                .progress(OffsetDateTime::UNIX_EPOCH);
            assert_eq!(view.state, RefreshState::Pending);
            assert_eq!(view.last_result, Some(previous));
            assert!(view.next_attempt_at.is_some());
        }
    }
    #[test]
    fn in_flight_and_abandoned_dispatch_do_not_offer_retry_time() {
        let mut p = params();
        p.sending_generation = Some(Uuid::from_u128(2));
        p.sending_at = Some(OffsetDateTime::UNIX_EPOCH);
        let snapshot = RefreshSnapshot::restore(p).unwrap();
        let live = snapshot.progress(OffsetDateTime::UNIX_EPOCH + Duration::seconds(119));
        assert_eq!(live.state, RefreshState::Sending);
        assert!(live.newer_pending);
        assert!(live.next_attempt_at.is_none());
        let abandoned = snapshot.progress(OffsetDateTime::UNIX_EPOCH + Duration::minutes(2));
        assert_eq!(abandoned.state, RefreshState::Unknown);
        assert!(abandoned.next_attempt_at.is_none());
    }
    #[test]
    fn retry_uses_later_deadline_and_terminal_result_has_no_waiting_time() {
        let mut p = params();
        p.last_result = RefreshState::Retry;
        p.retry_at = Some(OffsetDateTime::UNIX_EPOCH + Duration::minutes(5));
        let view = RefreshSnapshot::restore(p)
            .unwrap()
            .progress(OffsetDateTime::UNIX_EPOCH);
        assert_eq!(view.state, RefreshState::Retry);
        assert_eq!(
            view.next_attempt_at,
            Some(OffsetDateTime::UNIX_EPOCH + Duration::minutes(5))
        );
        let mut p = params();
        p.settled_generation = Some(p.generation);
        p.last_result = RefreshState::Unknown;
        let view = RefreshSnapshot::restore(p)
            .unwrap()
            .progress(OffsetDateTime::UNIX_EPOCH);
        assert_eq!(view.state, RefreshState::Unknown);
        assert!(view.waiting_since.is_none());
        assert!(view.next_attempt_at.is_none());
    }
    #[test]
    fn malformed_storage_cannot_construct_progress() {
        let mut p = params();
        p.sending_generation = Some(p.generation);
        assert!(RefreshSnapshot::restore(p).is_err());
        let mut p = params();
        p.settled_generation = Some(Uuid::nil());
        assert!(RefreshSnapshot::restore(p).is_err());
        assert!(RefreshState::stored_result("sending").is_err());
        assert!(RefreshState::stored_result("raw upstream secret").is_err());
    }
}
