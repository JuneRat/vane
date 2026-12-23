//! Durable batch rules. Adapters supply outcomes, never mutate progress fields.
use super::{PrewarmPolicy, ScheduleError};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::entity::InvariantError;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    #[default]
    Idle,
    Running,
    Waiting,
    Completed,
    Partial,
    Error,
}
impl Status {
    pub const ALL: [Self; 6] = [
        Self::Idle,
        Self::Running,
        Self::Waiting,
        Self::Completed,
        Self::Partial,
        Self::Error,
    ];
    pub fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Partial | Self::Error)
    }
}

/// Fixed, safe failure reasons; upstream bodies and URLs never enter state.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum Failure {
    #[error("prewarm database operation failed")]
    Database,
    #[error("prewarm media server request failed")]
    Transport,
    #[error("prewarm media server returned HTTP {0}")]
    Http(u16),
    #[error("invalid prewarm media server response")]
    Protocol,
    #[error("media tracks remain incomplete after probing")]
    Incomplete,
    #[error("invalid prewarm cron_expr")]
    Schedule,
}

pub enum Attempt {
    NoBindings,
    End { next_server: Option<Uuid> },
    Skipped,
    Warmed { more: bool },
    Wait,
    Failed(Failure),
}

#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum ProgressError {
    #[error("invalid prewarm progress transition")]
    InvalidTransition,
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
}

/// Totals for finished batches only. The current batch retains its normal limit.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Backfill {
    checked: u64,
    warmed: u64,
    skipped: u64,
    failed: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(try_from = "StoredState")]
pub struct Progress {
    #[serde(skip_serializing_if = "Option::is_none")]
    backfill: Option<Backfill>,
    status: Status,
    server_id: Option<Uuid>,
    offset: u32,
    checked: u32,
    warmed: u32,
    skipped: u32,
    failed: u32,
    retries: u32,
    message: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    finished_at: Option<OffsetDateTime>,
}

// Only the exact empty database default omits status. Current queued cursors
// include IDLE explicitly; every active checkpoint has current timestamps.
#[derive(Deserialize)]
#[serde(untagged)]
enum StoredState {
    Current(StoredProgress),
    Empty(EmptyProgress),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyProgress {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredProgress {
    backfill: Option<Backfill>,
    status: Status,
    server_id: Option<Uuid>,
    #[serde(default)]
    offset: u32,
    #[serde(default)]
    checked: u32,
    #[serde(default)]
    warmed: u32,
    #[serde(default)]
    skipped: u32,
    #[serde(default)]
    failed: u32,
    #[serde(default)]
    retries: u32,
    message: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    started_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    finished_at: Option<OffsetDateTime>,
}

impl TryFrom<StoredState> for Progress {
    type Error = InvariantError;
    fn try_from(s: StoredState) -> Result<Self, Self::Error> {
        match s {
            StoredState::Current(s) => Self::try_from(s),
            StoredState::Empty(_) => Ok(Self::default()),
        }
    }
}

impl TryFrom<StoredProgress> for Progress {
    type Error = InvariantError;
    fn try_from(s: StoredProgress) -> Result<Self, Self::Error> {
        if (s.status == Status::Idle
            && (s.checked != 0
                || s.warmed != 0
                || s.skipped != 0
                || s.failed != 0
                || s.retries != 0
                || s.message.is_some()
                || s.started_at.is_some()
                || s.finished_at.is_some()))
            || (s.status != Status::Idle && s.started_at.is_none())
            || (s.status.terminal() && s.finished_at.is_none())
            || s.backfill.as_ref().is_some_and(|b| {
                b.checked > 9_007_199_254_740_991
                    || b.warmed
                        .checked_add(b.skipped)
                        .and_then(|n| n.checked_add(b.failed))
                        != Some(b.checked)
                    || (s.status == Status::Idle && b.checked != 0)
                    || s.status == Status::Partial
            })
            || s.checked > 1000
            || s.warmed > s.checked
            || s.skipped > s.checked
            || u64::from(s.warmed) + u64::from(s.skipped) > u64::from(s.checked)
            || s.failed
                > s.checked
                    .saturating_add(u32::from(s.status == Status::Error))
            || s.retries > 2
            || s.server_id.is_some_and(|id| id.is_nil())
            || s.message
                .as_ref()
                .is_some_and(|m| m.len() > 512 || m.chars().any(char::is_control))
            || s.started_at
                .zip(s.finished_at)
                .is_some_and(|(start, end)| end < start)
            || (!s.status.terminal() && s.finished_at.is_some())
        {
            return Err(InvariantError("invalid persisted prewarm progress".into()));
        }
        Ok(Self {
            backfill: s.backfill,
            status: s.status,
            server_id: s.server_id,
            offset: s.offset,
            checked: s.checked,
            warmed: s.warmed,
            skipped: s.skipped,
            failed: s.failed,
            retries: s.retries,
            message: s.message,
            started_at: s.started_at,
            finished_at: s.finished_at,
        })
    }
}

impl Progress {
    pub(super) fn backfill() -> Self {
        Self {
            backfill: Some(Backfill::default()),
            ..Self::default()
        }
    }

    pub fn status(&self) -> Status {
        self.status
    }
    pub fn server_id(&self) -> Option<Uuid> {
        self.server_id
    }
    pub fn offset(&self) -> u32 {
        self.offset
    }
    pub fn checked(&self) -> u32 {
        self.checked
    }
    pub fn warmed(&self) -> u32 {
        self.warmed
    }
    pub fn skipped(&self) -> u32 {
        self.skipped
    }
    pub fn failed(&self) -> u32 {
        self.failed
    }
    pub fn retries(&self) -> u32 {
        self.retries
    }
    pub fn finished_at(&self) -> Option<OffsetDateTime> {
        self.finished_at
    }

    pub fn begin(
        &mut self,
        policy: &PrewarmPolicy,
        now: OffsetDateTime,
    ) -> Result<(), ProgressError> {
        if matches!(self.status, Status::Running | Status::Waiting)
            && (self.checked >= policy.max_items()
                || self.started_at.is_some_and(|start| now < start))
        {
            return Err(ProgressError::InvalidTransition);
        }
        if !matches!(self.status, Status::Running | Status::Waiting) {
            *self = Self {
                backfill: if self.status == Status::Idle {
                    self.backfill.take()
                } else {
                    None
                },
                server_id: self.server_id,
                offset: self.offset,
                ..Self::default()
            };
        }
        self.status = Status::Running;
        self.started_at.get_or_insert(now);
        Ok(())
    }
    pub fn select_server(&mut self, server: Uuid) -> Result<(), ProgressError> {
        if server.is_nil() {
            return Err(ProgressError::InvalidTransition);
        }
        if self.server_id != Some(server) {
            self.offset = 0;
            self.server_id = Some(server);
        }
        Ok(())
    }
    pub fn wait_for_resources(&mut self) -> Result<(), ProgressError> {
        if !matches!(self.status, Status::Running | Status::Waiting) || self.started_at.is_none() {
            return Err(ProgressError::InvalidTransition);
        }
        self.status = Status::Waiting;
        self.message = Some("等待播放空闲、后台配额或冷却结束".into());
        Ok(())
    }
    pub fn probing(&mut self) -> Result<(), ProgressError> {
        if !matches!(self.status, Status::Running | Status::Waiting) || self.started_at.is_none() {
            return Err(ProgressError::InvalidTransition);
        }
        self.status = Status::Running;
        self.message = Some("正在探测音视频轨".into());
        Ok(())
    }
    pub fn manual_not_before(
        &self,
        policy: &PrewarmPolicy,
        now: OffsetDateTime,
    ) -> Result<OffsetDateTime, ProgressError> {
        let delay = if self.status == Status::Error {
            policy.interval_secs().max(300)
        } else {
            policy.interval_secs()
        };
        match self.finished_at {
            Some(finished) => finished
                .checked_add(time::Duration::seconds(i64::from(delay)))
                .map(|deadline| deadline.max(now))
                .ok_or(ProgressError::InvalidTransition),
            None => Ok(now),
        }
    }

    pub fn manual_busy(&self) -> bool {
        matches!(self.status, Status::Running | Status::Waiting)
            || (self.started_at.is_some() && self.finished_at.is_none())
    }

    /// A new manual batch continues the cursor, with fresh counters and no old error.
    pub fn manual_cursor(&self) -> Self {
        Self {
            server_id: self.server_id,
            offset: self.offset,
            ..Self::default()
        }
    }

    /// Commit state and deadline together. A schedule error leaves the original
    /// checkpoint intact; terminal batches retain the cursor for the next run.
    pub fn advance(
        &mut self,
        policy: &PrewarmPolicy,
        attempt: Attempt,
        now: OffsetDateTime,
    ) -> Result<OffsetDateTime, ProgressError> {
        if !matches!(self.status, Status::Running | Status::Waiting)
            || self.checked >= policy.max_items()
            || self.started_at.is_some_and(|start| now < start)
            || matches!(&attempt, Attempt::End { next_server: Some(id) } if id.is_nil())
        {
            return Err(ProgressError::InvalidTransition);
        }
        let mut s = self.clone();
        let mut delay = policy.interval_secs();
        match attempt {
            Attempt::NoBindings => {
                s.status = Status::Completed;
                s.server_id = None;
                s.offset = 0;
                s.message = Some("本轮扫描完成".into());
                delay = 5;
            }
            Attempt::End { next_server } => {
                s.offset = 0;
                s.retries = 0;
                s.server_id = next_server;
                s.status = if next_server.is_none() {
                    Status::Completed
                } else {
                    Status::Running
                };
                s.message = Some("本实例扫描完成".into());
                delay = 5;
            }
            Attempt::Skipped => {
                s.checked = s.checked.saturating_add(1);
                s.skipped = s.skipped.saturating_add(1);
                s.offset = s.offset.saturating_add(1);
                s.retries = 0;
                s.status = Status::Running;
                s.message = Some("信息完整或不属于可预热的托管视频，已跳过".into());
                delay = 5;
            }
            Attempt::Warmed { more } => {
                s.checked = s.checked.saturating_add(1);
                s.warmed = s.warmed.saturating_add(1);
                s.retries = 0;
                s.status = Status::Running;
                if !more {
                    s.offset = s.offset.saturating_add(1);
                }
                s.message = Some("音视频轨已补齐".into());
            }
            Attempt::Wait => {
                s.status = Status::Waiting;
                s.message = Some("播放中、配置已变化或后台配额等待".into());
            }
            Attempt::Failed(failure) => {
                s.retries = s.retries.saturating_add(1);
                s.status = Status::Waiting;
                s.message = Some(failure.to_string());
                delay = 300;
                if s.retries >= 3 || matches!(failure, Failure::Http(401 | 403)) {
                    s.failed = s.failed.saturating_add(1);
                    s.retries = 0;
                    if matches!(failure, Failure::Incomplete) {
                        s.checked = s.checked.saturating_add(1);
                        s.offset = s.offset.saturating_add(1);
                        s.status = Status::Running;
                        s.message = Some("三次探测仍不完整，跳过本项；下次遍历重试".into());
                        delay = policy.interval_secs();
                    } else {
                        s.status = Status::Error;
                    }
                }
            }
        }
        if s.checked >= policy.max_items() && s.status == Status::Running {
            if let Some(b) = &mut s.backfill {
                b.checked += u64::from(std::mem::take(&mut s.checked));
                b.warmed += u64::from(std::mem::take(&mut s.warmed));
                b.skipped += u64::from(std::mem::take(&mut s.skipped));
                b.failed += u64::from(std::mem::take(&mut s.failed));
                s.message = Some("本批已完成，将继续检查存量".into());
            } else {
                s.status = Status::Partial;
                s.message = Some("达到本轮检查上限，下次从当前位置继续".into());
            }
        }
        let paced = now
            .checked_add(time::Duration::seconds(i64::from(delay)))
            .ok_or(ProgressError::InvalidTransition)?;
        let next = if s.status.terminal() {
            s.finished_at = Some(now);
            if policy.enabled() {
                policy.next_schedule(now)?.max(paced)
            } else {
                paced
            }
        } else {
            paced
        };
        *self = s;
        Ok(next)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;
    fn now() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1796688000).unwrap()
    }
    fn policy(limit: u32) -> PrewarmPolicy {
        PrewarmPolicy::new(true, "* * * * * *".into(), 10, limit).unwrap()
    }
    #[test]
    fn backfill_continues_across_checkpoints_and_ends_before_next_schedule() {
        let mut s = Progress::backfill();
        let p = policy(1);
        s.begin(&p, now()).unwrap();
        s.select_server(Uuid::from_u128(1)).unwrap();
        let next = s.advance(&p, Attempt::Skipped, now()).unwrap();
        assert!(next > now());
        assert_eq!(s.status(), Status::Running);
        let mut stored = serde_json::to_value(&s).unwrap();
        assert_eq!(stored["backfill"]["skipped"], 1);
        s = serde_json::from_value(stored.clone()).unwrap();
        stored["backfill"]["checked"] = json!(0);
        assert!(serde_json::from_value::<Progress>(stored).is_err());
        s.begin(&p, next).unwrap();
        assert_eq!(s.offset(), 1);
        s.advance(&p, Attempt::End { next_server: None }, next)
            .unwrap();
        assert_eq!(s.status(), Status::Completed);
        s.begin(&p, next).unwrap();
        assert!(s.backfill.is_none());
    }
    fn running() -> Progress {
        let mut s = Progress::default();
        s.begin(&policy(100), now()).unwrap();
        s.select_server(Uuid::from_u128(1)).unwrap();
        s
    }
    #[test]
    fn empty_and_current_checkpoints_roundtrip_and_old_cursors_are_rejected() {
        let mut state: Progress = serde_json::from_value(json!({})).unwrap();
        state.begin(&policy(100), now()).unwrap();
        state.select_server(Uuid::from_u128(1)).unwrap();
        state.probing().unwrap();
        let saved = serde_json::to_value(state).unwrap();
        let restored: Progress = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), saved);
        for raw in [
            json!({"offset":0}),
            json!({"server_id":null}),
            json!({"server_id":null,"offset":4}),
            json!({"status":"RUNNING","offset":2}),
        ] {
            assert!(serde_json::from_value::<Progress>(raw).is_err());
        }
    }
    #[test]
    fn queued_manual_cursor_roundtrips_and_starts_a_fresh_batch() {
        let mut state = running();
        state
            .advance(&policy(1), Attempt::Warmed { more: false }, now())
            .unwrap();
        assert_eq!(state.status(), Status::Partial);
        let cursor = state.manual_cursor();
        assert_eq!(cursor.status(), Status::Idle);
        let mut restored: Progress =
            serde_json::from_value(serde_json::to_value(&cursor).unwrap()).unwrap();
        assert_eq!(restored, cursor);
        restored.begin(&policy(1), now()).unwrap();
        assert_eq!(
            (restored.offset(), restored.server_id(), restored.checked()),
            (1, Some(Uuid::from_u128(1)), 0)
        );
    }

    #[test]
    fn waiting_and_probing_require_a_started_batch() {
        let mut state = Progress::default();
        assert!(state.wait_for_resources().is_err());
        assert!(state.probing().is_err());
        state.begin(&policy(1), now()).unwrap();
        state.wait_for_resources().unwrap();
        state.probing().unwrap();
        assert_eq!(
            serde_json::from_value::<Progress>(serde_json::to_value(&state).unwrap()).unwrap(),
            state
        );
    }
    #[test]
    fn invalid_recovered_counts_status_time_and_unknown_fields_are_rejected() {
        let valid = serde_json::to_value(running()).unwrap();
        assert_eq!(
            serde_json::from_value::<Progress>(valid.clone()).unwrap(),
            running()
        );
        for patch in [
            json!({"status":"UNTRUSTED-TOKEN"}),
            json!({"checked":-1}),
            json!({"checked":1,"warmed":1,"skipped":1}),
            json!({"checked":1,"warmed":2}),
            json!({"skipped":1}),
            json!({"checked":1001}),
            json!({"failed":1}),
            json!({"retries":3}),
            json!({"server_id":Uuid::nil()}),
            json!({"unknown":"UNTRUSTED-TOKEN"}),
            json!({"started_at":null}),
            json!({"finished_at":valid["started_at"]}),
            json!({"status":"COMPLETED","started_at":"2026-12-08T01:00:00Z","finished_at":"2026-12-08T00:00:00Z"}),
        ] {
            let mut raw = valid.clone();
            for (key, value) in patch.as_object().unwrap() {
                raw[key] = value.clone();
            }
            assert!(serde_json::from_value::<Progress>(raw).is_err(), "{patch}");
        }
    }

    #[test]
    fn recovered_batch_must_have_room_before_resuming() {
        let mut saved = serde_json::to_value(running()).unwrap();
        saved["checked"] = json!(2);
        saved["skipped"] = json!(2);
        for status in [Status::Running, Status::Waiting] {
            saved["status"] = json!(status);
            let mut progress: Progress = serde_json::from_value(saved.clone()).unwrap();
            let before = progress.clone();
            for limit in [1, 2] {
                assert!(matches!(
                    progress.begin(&policy(limit), now()),
                    Err(ProgressError::InvalidTransition)
                ));
                assert_eq!(progress, before);
            }
            progress.begin(&policy(3), now()).unwrap();
            assert_eq!(
                (progress.status(), progress.checked(), progress.skipped()),
                (Status::Running, 2, 2)
            );
        }
    }
    #[test]
    fn multiple_sources_share_cursor_and_partial_batches_resume_without_old_counts() {
        let mut s = running();
        assert_eq!(
            s.advance(&policy(2), Attempt::Warmed { more: true }, now())
                .unwrap(),
            now() + time::Duration::seconds(10)
        );
        assert_eq!((s.checked(), s.warmed(), s.offset()), (1, 1, 0));
        let next = s
            .advance(
                &policy(2),
                Attempt::Warmed { more: false },
                now() + time::Duration::seconds(10),
            )
            .unwrap();
        assert_eq!(
            (s.checked(), s.warmed(), s.offset(), s.status()),
            (2, 2, 1, Status::Partial)
        );
        assert!(next >= now() + time::Duration::seconds(20));
        assert!(s.advance(&policy(2), Attempt::Skipped, now()).is_err());
        s.begin(&policy(2), next).unwrap();
        assert_eq!(
            (s.checked(), s.warmed(), s.offset(), s.server_id()),
            (0, 0, 1, Some(Uuid::from_u128(1)))
        );
        s.advance(
            &policy(2),
            Attempt::End {
                next_server: Some(Uuid::from_u128(2)),
            },
            next,
        )
        .unwrap();
        assert_eq!(
            (s.offset(), s.server_id(), s.status()),
            (0, Some(Uuid::from_u128(2)), Status::Running)
        );
    }
    #[test]
    fn incomplete_retries_skip_one_item_but_auth_and_transport_end_the_batch() {
        let mut s = running();
        for i in 0..3 {
            let next = s
                .advance(&policy(100), Attempt::Failed(Failure::Incomplete), now())
                .unwrap();
            if i < 2 {
                assert_eq!(next, now() + time::Duration::seconds(300));
                assert_eq!(s.offset(), 0);
            }
        }
        assert_eq!(
            (s.status(), s.failed(), s.checked(), s.retries(), s.offset()),
            (Status::Running, 1, 1, 0, 1)
        );
        for failure in [Failure::Http(401), Failure::Http(403), Failure::Transport] {
            let mut s = running();
            let attempts = if matches!(failure, Failure::Transport) {
                3
            } else {
                1
            };
            for _ in 0..attempts {
                s.advance(&policy(100), Attempt::Failed(failure), now())
                    .unwrap();
            }
            assert_eq!(
                (s.status(), s.failed(), s.checked(), s.retries(), s.offset()),
                (Status::Error, 1, 0, 0, 0)
            );
            assert_eq!(
                s.manual_not_before(&policy(100), now()).unwrap(),
                now() + time::Duration::seconds(300)
            );
        }
    }
    #[test]
    fn waiting_and_checkpoints_do_not_advance_or_clear_retry_evidence() {
        let mut s = running();
        s.advance(&policy(100), Attempt::Failed(Failure::Transport), now())
            .unwrap();
        s.wait_for_resources().unwrap();
        s.probing().unwrap();
        s.advance(&policy(100), Attempt::Wait, now()).unwrap();
        assert_eq!(
            (s.status(), s.checked(), s.offset(), s.retries()),
            (Status::Waiting, 0, 0, 1)
        );
        let next = s.advance(&policy(100), Attempt::Skipped, now()).unwrap();
        assert_eq!(
            (s.checked(), s.skipped(), s.offset(), s.retries()),
            (1, 1, 1, 0)
        );
        assert_eq!(next, now() + time::Duration::seconds(5));
    }
    #[test]
    fn exhausted_schedule_cannot_partially_commit_and_disabled_manual_needs_no_cron() {
        let p = PrewarmPolicy::new(true, "0 0 0 1 1 * 2020".into(), 10, 1).unwrap();
        let mut s = running();
        let before = serde_json::to_value(&s).unwrap();
        assert!(
            s.advance(&p, Attempt::Warmed { more: false }, now())
                .is_err()
        );
        assert_eq!(serde_json::to_value(&s).unwrap(), before);
        let p = PrewarmPolicy::new(false, p.cron_expr().into(), 10, 1).unwrap();
        s.advance(&p, Attempt::Warmed { more: false }, now())
            .unwrap();
        assert_eq!(s.status(), Status::Partial);
        assert_eq!(
            s.manual_not_before(&p, now()).unwrap(),
            now() + time::Duration::seconds(10)
        );
    }
    #[test]
    fn recovered_future_starts_and_unrepresentable_deadlines_fail_without_mutation() {
        let mut future: Progress =
            serde_json::from_value(json!({"status":"RUNNING","started_at":"2026-12-09T00:00:00Z"}))
                .unwrap();
        let before = serde_json::to_value(&future).unwrap();
        assert!(future.begin(&policy(100), now()).is_err());
        assert!(
            future
                .advance(&policy(100), Attempt::Skipped, now())
                .is_err()
        );
        assert_eq!(serde_json::to_value(future).unwrap(), before);
        let terminal: Progress = serde_json::from_value(
            json!({"status":"COMPLETED","started_at":"2026-12-08T00:00:00Z","finished_at":"9999-12-31T23:59:59Z"}),
        )
        .unwrap();
        assert!(terminal.manual_not_before(&policy(100), now()).is_err());
        let mut active = running();
        let before = serde_json::to_value(&active).unwrap();
        assert!(
            active
                .advance(&policy(100), Attempt::Wait, terminal.finished_at().unwrap())
                .is_err()
        );
        assert_eq!(serde_json::to_value(active).unwrap(), before);
    }
}
