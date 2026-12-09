//! Bounded, credential-free observations. No event contains a raw error or URL.
use std::sync::Mutex;

use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub use vane_library::progress::{Activity, ActivityKind, Issue, IssueCode, RunProgress, Stage};

#[derive(Default)]
struct State {
    progress: RunProgress,
    sequence: u64,
    activities: Vec<(u64, Activity)>,
}

#[derive(Default)]
pub(crate) struct Tracker(Mutex<State>);

fn text(value: Option<&str>) -> Option<String> {
    value.map(|s| s.chars().filter(|c| !c.is_control()).take(1024).collect())
}
fn now() -> Option<String> {
    OffsetDateTime::now_utc().format(&Rfc3339).ok()
}
impl Tracker {
    pub(crate) fn restore(mut progress: RunProgress) -> Self {
        progress.activities.clear();
        progress.stage = Stage::Listing;
        progress.issues.truncate(100);
        Self(Mutex::new(State {
            progress,
            ..State::default()
        }))
    }
    pub(crate) fn stage(&self, stage: Stage) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .progress
            .stage = stage;
    }
    pub(crate) fn total(&self, total: usize) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.progress.total_files = Some(total as u64);
        state.progress.processed_files = 0;
    }
    pub(crate) fn processed(&self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .progress
            .processed_files += 1;
    }
    pub(crate) fn activity(
        &self,
        kind: ActivityKind,
        path: Option<&str>,
        file_id: Option<&str>,
    ) -> ActivityGuard<'_> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.sequence += 1;
        let id = state.sequence;
        state.activities.push((
            id,
            Activity {
                kind,
                path: text(path),
                file_id: text(file_id),
            },
        ));
        ActivityGuard { tracker: self, id }
    }
    pub(crate) fn issue(&self, code: IssueCode, path: Option<&str>, file_id: Option<&str>) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let p = &mut state.progress;
        if p.issues.len() == 100 {
            p.issues.remove(0);
            p.dropped_issues += 1;
        }
        p.issues.push(Issue {
            code,
            path: text(path),
            file_id: text(file_id),
            at: now().unwrap_or_default(),
        });
    }
    pub(crate) fn snapshot(&self) -> RunProgress {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = state.progress.clone();
        p.updated_at = now();
        p.activities = state
            .activities
            .iter()
            .take(16)
            .map(|(_, a)| a.clone())
            .collect();
        p
    }
}

pub(crate) struct ActivityGuard<'a> {
    tracker: &'a Tracker,
    id: u64,
}
impl Drop for ActivityGuard<'_> {
    fn drop(&mut self) {
        self.tracker
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .activities
            .retain(|(id, _)| *id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_activities_and_bounded_issues_survive_roundtrip() {
        let tracker = Tracker::default();
        let a = tracker.activity(ActivityKind::Quota, None, Some("9007199254740993"));
        let b = tracker.activity(ActivityKind::Listing, Some("films"), None);
        drop(a);
        assert_eq!(tracker.snapshot().activities[0].kind, ActivityKind::Listing);
        drop(b);
        assert!(tracker.snapshot().activities.is_empty());
        for i in 0..105 {
            tracker.issue(IssueCode::ListingFailed, Some(&format!("{i}\n")), None);
        }
        let snapshot = tracker.snapshot();
        assert_eq!(snapshot.issues.len(), 100);
        assert_eq!(snapshot.issues[0].path.as_deref(), Some("5"));
        assert_eq!(snapshot.dropped_issues, 5);
        let restored = Tracker::restore(
            serde_json::from_value(serde_json::to_value(snapshot).unwrap()).unwrap(),
        );
        assert_eq!(restored.snapshot().issues.len(), 100);
    }
}
