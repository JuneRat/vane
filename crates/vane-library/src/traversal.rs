//! Bounded BFS state and the page-level checkpoint for fixed library requests.
//!
//! Pure logic: the queue of directories still to list, one in-flight page
//! cursor per worker, and the JSON snapshot written atomically with every
//! staged page. A crash before the commit replays the page; after the commit
//! the next page continues — never a half-written page.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// A directory waiting to be listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueEntry {
    /// Netdisk directory id.
    pub dir_id: String,
    /// Path relative to the remote root (`""` for the root).
    pub rel_path: String,
    /// Depth below the root (root = 0).
    pub depth: u32,
}

/// A directory whose listing is partially consumed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    /// The directory being listed.
    pub entry: QueueEntry,
    /// Offset of the next page.
    pub offset: u64,
}

/// Persisted as `sync_runs.bfs_checkpoint` in the same transaction as the
/// staged page it follows.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Checkpoint {
    pub version: u8,
    /// Directories not yet started.
    pub queue: Vec<QueueEntry>,
    /// One slot per worker: `None` = idle.
    pub cursors: Vec<Option<Cursor>>,
    /// Relative path of the immutable admitted directory scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// ID verified at the start of a subtree scan, used to validate a resume.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_dir_id: Option<String>,
}

impl Checkpoint {
    /// A current checkpoint always names one immutable admitted scope.
    pub fn validate(&self) -> Result<(), crate::Error> {
        let target = self.target.as_deref().ok_or(crate::Error::Invalid)?;
        let id = self.target_dir_id.as_deref().ok_or(crate::Error::Invalid)?;
        if self.version != 1
            || vane_core::ids::FileId::new(id).is_err()
            || (!target.is_empty() && vane_core::path::validate_relative_path(target).is_err())
        {
            return Err(crate::Error::Invalid);
        }
        for entry in self
            .queue
            .iter()
            .chain(self.cursors.iter().flatten().map(|c| &c.entry))
        {
            if vane_core::ids::FileId::new(&entry.dir_id).is_err()
                || (!entry.rel_path.is_empty()
                    && vane_core::path::validate_relative_path(&entry.rel_path).is_err())
                || (!target.is_empty()
                    && entry.rel_path != target
                    && !entry.rel_path.starts_with(&format!("{target}/")))
            {
                return Err(crate::Error::Invalid);
            }
        }
        Ok(())
    }

    /// A `PATH_TRIGGER` scan seeded with one directory: the resolved target
    /// (depth 0, `rel_path` relative to the task root).
    pub fn seeded(entry: QueueEntry, workers: usize, target: &str) -> Self {
        Self {
            version: 1,
            target_dir_id: Some(entry.dir_id.clone()),
            queue: vec![entry],
            cursors: vec![None; workers.max(1)],
            target: Some(target.to_owned()),
        }
    }
}

/// In-memory BFS state shared by the workers of one run.
#[derive(Debug, Clone)]
pub struct BfsState {
    queue: VecDeque<QueueEntry>,
    cursors: Vec<Option<Cursor>>,
    stop: bool,
    /// Carried through every snapshot so a resume keeps its admitted scope.
    target: Option<String>,
    target_dir_id: Option<String>,
}

impl BfsState {
    /// Resume from `checkpoint`, or start at `root` when there is none.
    pub fn new(checkpoint: Option<Checkpoint>, root_id: &str, workers: usize) -> Self {
        let workers = workers.max(1);
        match checkpoint {
            Some(cp) => Self {
                queue: cp.queue.into(),
                cursors: {
                    let mut c = cp.cursors;
                    c.resize_with(workers, || None);
                    c
                },
                stop: false,
                target: cp.target,
                target_dir_id: cp.target_dir_id,
            },
            None => Self {
                queue: VecDeque::from([QueueEntry {
                    dir_id: root_id.to_owned(),
                    rel_path: String::new(),
                    depth: 0,
                }]),
                cursors: vec![None; workers],
                stop: false,
                target: Some(String::new()),
                target_dir_id: Some(root_id.to_owned()),
            },
        }
    }

    /// Next page for `worker`: its own cursor first, then the shared queue.
    pub fn next(&mut self, worker: usize) -> Option<(QueueEntry, u64)> {
        if self.stop {
            return None;
        }
        if let Some(c) = &self.cursors[worker] {
            return Some((c.entry.clone(), c.offset));
        }
        self.queue.pop_front().map(|e| {
            let offset = 0;
            self.cursors[worker] = Some(Cursor {
                entry: e.clone(),
                offset,
            });
            (e, offset)
        })
    }

    /// Record the outcome of one fetched page: the cursor moves to `offset`
    /// (`None` = directory exhausted) and newly discovered directories join
    /// the back of the queue (breadth-first).
    pub fn advance(
        &mut self,
        worker: usize,
        offset: Option<u64>,
        new_dirs: impl IntoIterator<Item = QueueEntry>,
    ) {
        match offset {
            Some(o) => self.cursors[worker].as_mut().map(|c| c.offset = o),
            None => self.cursors[worker].take().map(|_| ()),
        };
        self.queue.extend(new_dirs);
    }

    /// Give up the current directory of `worker` (it failed).
    pub fn abandon(&mut self, worker: usize) {
        self.cursors[worker] = None;
    }

    /// Ask every worker to stop (cooldown / abort).
    pub fn stop(&mut self) {
        self.stop = true;
    }

    /// Snapshot for `sync_runs.bfs_checkpoint`.
    pub fn snapshot(&self) -> Checkpoint {
        Checkpoint {
            version: 1,
            queue: self.queue.iter().cloned().collect(),
            cursors: self.cursors.clone(),
            target: self.target.clone(),
            target_dir_id: self.target_dir_id.clone(),
        }
    }

    /// Whether anything is left to list.
    pub fn is_exhausted(&self) -> bool {
        self.queue.is_empty() && self.cursors.iter().all(Option::is_none)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, depth: u32) -> QueueEntry {
        QueueEntry {
            dir_id: id.to_owned(),
            rel_path: String::new(),
            depth,
        }
    }

    #[test]
    fn fresh_state_starts_at_the_root() {
        let mut s = BfsState::new(None, "0", 1);
        assert_eq!(s.next(0).map(|(e, _)| e.dir_id), Some("0".to_owned()));
        assert!(!s.is_exhausted());
        s.advance(0, Some(1000), []);
        let snap = s.snapshot();
        assert_eq!(snap.queue.len(), 0);
        assert_eq!(snap.cursors[0].as_ref().map(|c| c.offset), Some(1000));
    }

    #[test]
    fn checkpoint_round_trips_and_resumes_exactly_where_it_stopped() {
        let mut s = BfsState::new(None, "0", 1);
        let _ = s.next(0);
        s.advance(0, None, [entry("11", 1), entry("12", 1)]);
        let (e, _) = s.next(0).unwrap();
        assert_eq!(e.dir_id, "11");
        s.advance(0, Some(1000), [entry("111", 2)]);
        let json = serde_json::to_value(s.snapshot()).unwrap();
        let cp: Checkpoint = serde_json::from_value(json).unwrap();
        assert_eq!(
            cp.queue.len(),
            2,
            "12 and the newly discovered 111 wait behind the in-flight page"
        );
        assert_eq!(
            cp.cursors[0]
                .as_ref()
                .map(|c| (c.entry.dir_id.as_str(), c.offset)),
            Some(("11", 1000))
        );

        let mut resumed = BfsState::new(Some(cp), "0", 1);
        let (e, off) = resumed.next(0).unwrap();
        assert_eq!(
            (e.dir_id.as_str(), off),
            ("11", 1000),
            "the in-flight page replays"
        );
        resumed.advance(0, None, []);
        let (e, _) = resumed.next(0).unwrap();
        assert_eq!(e.dir_id, "12");
        resumed.advance(0, None, []);
        let (e, _) = resumed.next(0).unwrap();
        assert_eq!(e.dir_id, "111");
        resumed.advance(0, None, []);
        assert!(resumed.is_exhausted());
        assert!(resumed.next(0).is_none());
    }

    #[test]
    fn workers_have_independent_cursors_and_stop_is_honoured() {
        let mut s = BfsState::new(None, "0", 2);
        let (a, _) = s.next(0).unwrap();
        assert_eq!(a.dir_id, "0");
        assert!(s.next(1).is_none(), "root is taken by worker 0");
        s.advance(0, None, [entry("1", 1), entry("2", 1)]);
        assert_eq!(s.next(1).unwrap().0.dir_id, "1");
        assert_eq!(s.next(0).unwrap().0.dir_id, "2");
        s.abandon(1);
        s.stop();
        assert!(s.next(1).is_none());
        let snap = s.snapshot();
        assert_eq!(snap.cursors.len(), 2);
        assert!(snap.cursors[1].is_none());
    }
}

#[cfg(test)]
mod current_format_tests {
    use super::*;
    #[test]
    fn current_checkpoint_requires_version_and_fixed_scope() {
        let cp = Checkpoint::seeded(
            QueueEntry {
                dir_id: "12".into(),
                rel_path: "Movie".into(),
                depth: 0,
            },
            1,
            "Movie",
        );
        assert!(cp.validate().is_ok());
        let mut invalid = cp.clone();
        invalid.target_dir_id = None;
        assert!(invalid.validate().is_err());
        let mut invalid = cp.clone();
        invalid.version = 2;
        assert!(invalid.validate().is_err());
        let mut invalid = cp.clone();
        invalid.queue[0].rel_path = "Elsewhere".into();
        assert!(invalid.validate().is_err());
        let mut value = serde_json::to_value(cp).unwrap();
        value.as_object_mut().unwrap().remove("version");
        assert!(serde_json::from_value::<Checkpoint>(value).is_err());
    }
}
