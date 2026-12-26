//! Bounded request counters. Contains identities and counts, never URLs or tokens.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Mutex};
use vane_core::ids::{MediaServerId, TaskId};

#[derive(Clone, Copy)]
pub enum Action {
    Redirect,
    Origin,
    Transcode,
}
#[derive(Default)]
struct Counts {
    redirects: u64,
    origins: u64,
    transcodes: u64,
}
#[derive(Default)]
pub struct Usage {
    rows: Mutex<BTreeMap<(MediaServerId, Option<TaskId>), Counts>>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub server_id: String,
    pub task_id: Option<String>,
    pub redirects: String,
    pub origins: String,
    pub transcodes: String,
}
impl Row {
    pub fn valid(&self) -> bool {
        self.server_id
            .parse::<MediaServerId>()
            .is_ok_and(|id| id.to_string() == self.server_id)
            && self.task_id.as_ref().is_none_or(|id| {
                id.parse::<TaskId>()
                    .is_ok_and(|parsed| parsed.to_string() == *id)
            })
            && [&self.redirects, &self.origins, &self.transcodes]
                .into_iter()
                .all(|v| {
                    v.len() <= 20
                        && v.bytes().all(|b| b.is_ascii_digit())
                        && v.parse::<u64>().is_ok()
                })
    }
}
impl Usage {
    pub fn record(&self, server: MediaServerId, task: Option<TaskId>, action: Action) {
        let mut rows = self.rows.lock().unwrap_or_else(|e| e.into_inner());
        if rows.len() >= 1024 && !rows.contains_key(&(server, task)) {
            return;
        }
        let row = rows.entry((server, task)).or_default();
        let counter = match action {
            Action::Redirect => &mut row.redirects,
            Action::Origin => &mut row.origins,
            Action::Transcode => &mut row.transcodes,
        };
        *counter = counter.saturating_add(1);
    }
    /// Process lifetime counters across all retained routes.
    pub fn playback_totals(&self) -> (u128, u128) {
        self.rows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .fold((0, 0), |(redirects, transcodes), row| {
                (
                    redirects + u128::from(row.redirects),
                    transcodes + u128::from(row.transcodes),
                )
            })
    }
    pub fn rows(&self) -> Vec<Row> {
        self.rows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|((server, task), row)| Row {
                server_id: server.to_string(),
                task_id: task.map(|id| id.to_string()),
                redirects: row.redirects.to_string(),
                origins: row.origins.to_string(),
                transcodes: row.transcodes.to_string(),
            })
            .collect()
    }
    pub fn retain(&self, servers: &crate::ServerTable) {
        self.rows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, task), _| {
                servers
                    .servers()
                    .iter()
                    .any(|s| s.id == *id && task.is_none_or(|t| s.bound_tasks.contains(&t)))
            });
    }
    pub fn prometheus(&self) -> String {
        let mut out = String::from(
            "# HELP vane_instance_playback_requests_total Successful playback routing requests since process start.\n# TYPE vane_instance_playback_requests_total counter\n",
        );
        for row in self.rows() {
            for (action, count) in [
                ("redirect", row.redirects),
                ("origin", row.origins),
                ("transcode", row.transcodes),
            ] {
                out.push_str(&format!("vane_instance_playback_requests_total{{server_id=\"{}\",task_id=\"{}\",action=\"{action}\"}} {count}\n",row.server_id,row.task_id.as_deref().unwrap_or("unknown")));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counters_never_store_tokens_urls_or_exceed_the_fixed_capacity() {
        let usage = Usage::default();
        let server = MediaServerId::generate();
        let task = TaskId::generate();
        usage.record(server, Some(task), Action::Redirect);
        usage.record(server, Some(task), Action::Origin);
        let row = usage.rows().remove(0);
        assert_eq!(row.redirects, "1");
        assert_eq!(row.origins, "1");
        assert!(row.valid());
        usage.record(server, None, Action::Transcode);
        assert_eq!(usage.playback_totals(), (1, 1));
        let raw = serde_json::to_string(&row).unwrap();
        assert!(!raw.contains("http") && !raw.contains("token"));
        for _ in 0..1100 {
            usage.record(MediaServerId::generate(), None, Action::Transcode);
        }
        assert_eq!(usage.rows().len(), 1024);
        usage.retain(&crate::ServerTable::new(vec![]));
        assert!(usage.rows().is_empty());
    }
}
