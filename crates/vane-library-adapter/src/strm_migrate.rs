//! Safe, resumable migration of managed `.strm` files after an `internal_base`
//! (NAS IP or resolver port) change.
//!
//! Only rewrites regular files under verified `dirfd` (`O_NOFOLLOW`) handles
//! whose on-disk bytes match the strong managed-STRM fingerprint (canonical
//! URL or a historical alias base with the exact same `/p/{driver}/{user_id}/{play_key}.{ext}`
//! tail). Foreign files, user edits, and symlinks are always preserved untouched.

use std::sync::Arc;

use serde::Serialize;
use vane_core::{
    ids::TaskId,
    strm::{self, InternalBase, StrmUrl},
};
use vane_db::{
    LockDomain,
    repos::{
        media_files::{self, CatalogFilter},
        sync_tasks,
    },
};
use vane_library::{
    entity::{MediaFile, SyncTask},
    enums::{FileCategory, FileStatus},
};

use crate::{
    AdapterError, LibraryRuntime, Result,
    fsops::{self, ReadOutcome, RootDir},
};

const PAGE_SIZE: i64 = 200;
const MAX_STRM_BYTES: u64 = 2048;
const MAX_CONFLICT_SAMPLES: usize = 20;

/// Request for previewing or executing a managed `.strm` address migration.
#[derive(Debug, Clone, Copy)]
pub struct StrmMigrationRequest {
    /// Limit to one task, or `None` to cover every active (non-retired) task.
    pub task_id: Option<TaskId>,
    /// When `true`, inspect on-disk files and report counts without writing.
    pub dry_run: bool,
}

/// Live progress snapshot reported during a managed `.strm` migration.
#[derive(Debug, Clone, Default, Serialize)]
pub struct StrmMigrationProgress {
    pub total_tasks: u64,
    pub completed_tasks: u64,
    pub current_task_name: Option<String>,
    pub total_videos: u64,
    pub scanned: u64,
    pub already_current: u64,
    pub eligible: u64,
    pub rewritten: u64,
    pub missing: u64,
    pub conflicts: u64,
    pub errors: u64,
}

/// Summary across every inspected task.
#[derive(Debug, Clone, Serialize)]
pub struct StrmMigrationReport {
    pub dry_run: bool,
    pub target_base: String,
    pub tasks: Vec<TaskStrmMigration>,
    pub total_scanned: u64,
    pub already_current: u64,
    pub eligible: u64,
    pub rewritten: u64,
    pub missing: u64,
    pub conflicts: u64,
    pub errors: u64,
}

/// Per-task migration summary.
#[derive(Debug, Clone, Serialize)]
pub struct TaskStrmMigration {
    pub task_id: String,
    pub task_name: String,
    pub local_root: String,
    /// `"ok"` | `"busy"` | `"root_unavailable"`.
    pub status: &'static str,
    pub scanned: u64,
    pub already_current: u64,
    pub eligible: u64,
    pub rewritten: u64,
    pub missing: u64,
    pub conflicts: u64,
    pub errors: u64,
    pub conflict_samples: Vec<String>,
}

enum FileAction {
    AlreadyCurrent,
    Eligible,
    Rewritten,
    Missing,
    Conflict,
}

struct FileCandidate {
    local_rel_path: String,
    expected: StrmUrl,
}

impl LibraryRuntime {
    /// Preview or atomically rewrite managed `.strm` files whose URL uses an
    /// outdated `internal_base` alias to the current canonical `internal_base`.
    pub async fn migrate_strm_base(
        &self,
        request: StrmMigrationRequest,
    ) -> Result<StrmMigrationReport> {
        self.migrate_strm_base_with_progress(request, |_| {}).await
    }

    /// Same as [`Self::migrate_strm_base`], emitting live batch progress snapshots.
    pub async fn migrate_strm_base_with_progress<F>(
        &self,
        request: StrmMigrationRequest,
        mut on_progress: F,
    ) -> Result<StrmMigrationReport>
    where
        F: FnMut(StrmMigrationProgress) + Send,
    {
        if !request.dry_run {
            vane_db::repos::recovery::require(&self.pool).await?;
        }
        let policy = self.policy.load_full();
        let target_base = policy.internal_base.clone();
        let mut known_bases = vec![target_base.clone()];
        for alias in &policy.internal_base_aliases {
            if !known_bases.contains(alias) {
                known_bases.push(alias.clone());
            }
        }
        let known_bases = Arc::new(known_bases);

        let tasks: Vec<SyncTask> = match request.task_id {
            Some(id) => match sync_tasks::get(&self.pool, id).await? {
                Some(task) if task.retired_at().is_none() => vec![task],
                Some(_) => return Err(AdapterError::TaskRetired(id)),
                None => return Err(AdapterError::TaskNotFound(id)),
            },
            None => sync_tasks::list(&self.pool).await?,
        };

        let task_ids: Vec<uuid::Uuid> = tasks.iter().map(|t| t.id().as_uuid()).collect();
        let total_videos: i64 = if task_ids.is_empty() {
            0
        } else {
            sqlx::query_scalar(
                "SELECT count(*) FROM media_files \
                 WHERE task_id = ANY($1::uuid[]) AND file_category = 'VIDEO' \
                   AND status IN ('ACTIVE', 'CONFLICT_MOVE')",
            )
            .bind(&task_ids)
            .fetch_one(&self.pool)
            .await
            .map_err(vane_db::DbError::from)?
        };

        let mut report = StrmMigrationReport {
            dry_run: request.dry_run,
            target_base: target_base.as_str().to_owned(),
            tasks: Vec::with_capacity(tasks.len()),
            total_scanned: 0,
            already_current: 0,
            eligible: 0,
            rewritten: 0,
            missing: 0,
            conflicts: 0,
            errors: 0,
        };

        let mut progress = StrmMigrationProgress {
            total_tasks: tasks.len() as u64,
            total_videos: u64::try_from(total_videos).unwrap_or(0),
            ..StrmMigrationProgress::default()
        };
        on_progress(progress.clone());

        for task in tasks {
            progress.current_task_name = Some(task.name().to_owned());
            on_progress(progress.clone());
            let base_progress = progress.clone();
            let task_report = self
                .migrate_task_strms(
                    &task,
                    &target_base,
                    &known_bases,
                    request.dry_run,
                    |partial| {
                        on_progress(StrmMigrationProgress {
                            total_tasks: base_progress.total_tasks,
                            completed_tasks: base_progress.completed_tasks,
                            current_task_name: base_progress.current_task_name.clone(),
                            total_videos: base_progress.total_videos,
                            scanned: base_progress.scanned + partial.scanned,
                            already_current: base_progress.already_current
                                + partial.already_current,
                            eligible: base_progress.eligible + partial.eligible,
                            rewritten: base_progress.rewritten + partial.rewritten,
                            missing: base_progress.missing + partial.missing,
                            conflicts: base_progress.conflicts + partial.conflicts,
                            errors: base_progress.errors + partial.errors,
                        });
                    },
                )
                .await?;
            report.total_scanned += task_report.scanned;
            report.already_current += task_report.already_current;
            report.eligible += task_report.eligible;
            report.rewritten += task_report.rewritten;
            report.missing += task_report.missing;
            report.conflicts += task_report.conflicts;
            report.errors += task_report.errors;
            progress.completed_tasks += 1;
            progress.scanned = report.total_scanned;
            progress.already_current = report.already_current;
            progress.eligible = report.eligible;
            progress.rewritten = report.rewritten;
            progress.missing = report.missing;
            progress.conflicts = report.conflicts;
            progress.errors = report.errors;
            report.tasks.push(task_report);
            on_progress(progress.clone());
        }
        progress.current_task_name = None;
        on_progress(progress);
        Ok(report)
    }

    async fn migrate_task_strms<F>(
        &self,
        task: &SyncTask,
        target_base: &InternalBase,
        known_bases: &Arc<Vec<InternalBase>>,
        dry_run: bool,
        mut on_batch: F,
    ) -> Result<TaskStrmMigration>
    where
        F: FnMut(&TaskStrmMigration) + Send,
    {
        let mut summary = TaskStrmMigration {
            task_id: task.id().to_string(),
            task_name: task.name().to_owned(),
            local_root: task.local_root().as_str().to_owned(),
            status: "ok",
            scanned: 0,
            already_current: 0,
            eligible: 0,
            rewritten: 0,
            missing: 0,
            conflicts: 0,
            errors: 0,
            conflict_samples: Vec::new(),
        };

        let Some(guard) = self
            .locks
            .try_acquire(LockDomain::SyncTask, task.id().as_uuid())
            .await?
        else {
            summary.status = "busy";
            return Ok(summary);
        };

        let expected_identity =
            sync_tasks::root_identity(&self.pool, task.id(), task.local_root().as_str()).await?;
        let local_root_path = task.local_root().as_str().to_owned();
        let root_open = self
            .blocking_fs
            .run(move || {
                let root = RootDir::open(&local_root_path)?;
                if let Some(expected) = expected_identity {
                    root.ensure_identity(expected)?;
                }
                Ok(Arc::new(root))
            })
            .await;

        let root = match root_open {
            Ok(root) => root,
            Err(_) => {
                let _ = guard.unlock().await;
                summary.status = "root_unavailable";
                return Ok(summary);
            }
        };

        let fsync = task.fsync_files();
        let outcome = fsops::with_task_lock(guard, async {
            let user_id =
                vane_db::repos::account_auth::required_identity(&self.pool, task.account_id())
                    .await?;
            let mut after = None;
            loop {
                let page = media_files::catalog_page(
                    &self.pool,
                    &CatalogFilter {
                        task: Some(task.id()),
                        status: None,
                        statuses: vec![FileStatus::Active, FileStatus::ConflictMove],
                        category: Some(FileCategory::Video),
                        query: "",
                        after,
                    },
                    PAGE_SIZE,
                )
                .await?;
                if page.is_empty() {
                    break;
                }
                after = page.last().map(|row| row.id().as_uuid());

                let mut batch = Vec::with_capacity(page.len());
                for row in &page {
                    if row.account_id() == task.account_id()
                        && let Some(candidate) = candidate_for_row(row, target_base, &user_id)
                    {
                        batch.push(candidate);
                    }
                }
                if batch.is_empty() {
                    continue;
                }

                let root_for_fs = Arc::clone(&root);
                let bases_for_fs = Arc::clone(known_bases);
                let batch_results = self
                    .blocking_fs
                    .run(move || {
                        let base_refs: Vec<&InternalBase> = bases_for_fs.iter().collect();
                        let mut out = Vec::with_capacity(batch.len());
                        for item in batch {
                            let res = process_one(
                                root_for_fs.file(),
                                &item.local_rel_path,
                                &item.expected,
                                &base_refs,
                                dry_run,
                                fsync,
                            );
                            out.push((item.local_rel_path, res));
                        }
                        Ok(out)
                    })
                    .await?;

                for (rel_path, res) in batch_results {
                    summary.scanned += 1;
                    match res {
                        Ok(FileAction::AlreadyCurrent) => summary.already_current += 1,
                        Ok(FileAction::Eligible) => summary.eligible += 1,
                        Ok(FileAction::Rewritten) => {
                            summary.eligible += 1;
                            summary.rewritten += 1;
                        }
                        Ok(FileAction::Missing) => summary.missing += 1,
                        Ok(FileAction::Conflict) => {
                            summary.conflicts += 1;
                            if summary.conflict_samples.len() < MAX_CONFLICT_SAMPLES {
                                summary.conflict_samples.push(rel_path);
                            }
                        }
                        Err(_) => summary.errors += 1,
                    }
                }
                on_batch(&summary);
            }
            Ok(())
        })
        .await;

        outcome?;
        Ok(summary)
    }
}

fn candidate_for_row(
    row: &MediaFile,
    target_base: &InternalBase,
    user_id: &vane_core::ids::UserIdentity,
) -> Option<FileCandidate> {
    let local_rel_path = row.local_rel_path()?;
    let play_key = row.play_key()?;
    let remote_name = row
        .remote_rel_path()
        .rsplit('/')
        .next()
        .unwrap_or(row.remote_rel_path());
    let ext = strm::ext_from_remote_name(remote_name)?;
    let expected = strm::build(target_base, row.driver_kind(), user_id, play_key, &ext);
    Some(FileCandidate {
        local_rel_path: local_rel_path.to_owned(),
        expected,
    })
}

fn process_one(
    root: &std::fs::File,
    local_rel_path: &str,
    expected: &StrmUrl,
    known_bases: &[&InternalBase],
    dry_run: bool,
    fsync: bool,
) -> std::io::Result<FileAction> {
    let mut segments: Vec<&str> = local_rel_path
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let Some(file_name) = segments.pop() else {
        return Ok(FileAction::Conflict);
    };
    let dir = match fsops::open_dir_below(root, &segments, false) {
        Ok(dir) => dir,
        Err(error) if fsops::is_not_found(&error) => return Ok(FileAction::Missing),
        Err(error) if fsops::is_symlink_loop(&error) || fsops::is_not_dir(&error) => {
            return Ok(FileAction::Conflict);
        }
        Err(error) => return Err(error),
    };
    match fsops::read_regular(&dir, file_name, MAX_STRM_BYTES)? {
        ReadOutcome::Absent => Ok(FileAction::Missing),
        ReadOutcome::NotRegular(_) | ReadOutcome::TooLarge(_) => Ok(FileAction::Conflict),
        ReadOutcome::Content(bytes) => {
            if strm::is_exact_strm_content(&bytes, expected) {
                return Ok(FileAction::AlreadyCurrent);
            }
            if !strm::is_adoptable_strm_content(&bytes, expected, known_bases) {
                return Ok(FileAction::Conflict);
            }
            if dry_run {
                return Ok(FileAction::Eligible);
            }
            let replaced =
                fsops::replace_checked(&dir, file_name, expected.as_bytes(), fsync, |d, n| {
                    Ok(matches!(
                        fsops::read_regular(d, n, MAX_STRM_BYTES)?,
                        ReadOutcome::Content(v)
                            if strm::is_adoptable_strm_content(&v, expected, known_bases)
                    ))
                })?;
            Ok(if replaced {
                FileAction::Rewritten
            } else {
                FileAction::Conflict
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use vane_core::{
        enums::DriverKind,
        ids::{Ext, PlayKey},
    };

    #[test]
    fn preview_and_execute_rewrite_only_managed_strms_and_preserve_foreign_or_symlink_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let movies = tmp.path().join("Movies");
        fs::create_dir_all(&movies).unwrap();

        let old_base = InternalBase::new("http://192.168.1.10:19798").unwrap();
        let new_base = InternalBase::new("http://192.168.1.20:20001").unwrap();
        let bases = [&new_base, &old_base];

        let mk = |key: &str, base: &InternalBase| {
            strm::build(
                base,
                DriverKind::Open115,
                &vane_core::ids::UserIdentity::parse("42").unwrap(),
                &PlayKey::new(key).unwrap(),
                &Ext::new("mkv").unwrap(),
            )
        };

        let old_url = mk("keyold1111", &old_base);
        let new_url = mk("keyold1111", &new_base);
        let cur_url = mk("keycur2222", &new_base);
        let foreign_url = mk("keyfor3333", &new_base);
        let symlink_url = mk("keysym4444", &new_base);
        let missing_url = mk("keymis5555", &new_base);

        fs::write(movies.join("old.strm"), old_url.as_bytes()).unwrap();
        fs::write(movies.join("current.strm"), cur_url.as_bytes()).unwrap();
        fs::write(
            movies.join("foreign.strm"),
            b"http://other-server/video.mkv",
        )
        .unwrap();
        let target = tmp.path().join("outside.txt");
        fs::write(&target, old_url.as_bytes()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, movies.join("link.strm")).unwrap();

        let root = RootDir::open(tmp.path().to_str().unwrap()).unwrap();

        // Dry run reports exact classifications without changing any file on disk.
        assert!(matches!(
            process_one(
                root.file(),
                "Movies/old.strm",
                &new_url,
                &bases,
                true,
                false
            )
            .unwrap(),
            FileAction::Eligible
        ));
        assert_eq!(
            fs::read(movies.join("old.strm")).unwrap(),
            old_url.as_bytes()
        );
        assert!(matches!(
            process_one(
                root.file(),
                "Movies/current.strm",
                &cur_url,
                &bases,
                true,
                false
            )
            .unwrap(),
            FileAction::AlreadyCurrent
        ));
        assert!(matches!(
            process_one(
                root.file(),
                "Movies/foreign.strm",
                &foreign_url,
                &bases,
                true,
                false
            )
            .unwrap(),
            FileAction::Conflict
        ));
        assert!(matches!(
            process_one(
                root.file(),
                "Movies/missing.strm",
                &missing_url,
                &bases,
                true,
                false
            )
            .unwrap(),
            FileAction::Missing
        ));
        #[cfg(unix)]
        assert!(matches!(
            process_one(
                root.file(),
                "Movies/link.strm",
                &symlink_url,
                &bases,
                true,
                false
            )
            .unwrap(),
            FileAction::Conflict
        ));

        let changed = movies.join("changed.strm");
        for unexpected in [
            old_url.as_str().replace("/42/", "/43/"),
            old_url.as_str().replace("/42/", "/"),
            format!("{}\n", old_url.as_str()),
        ] {
            fs::write(&changed, old_url.as_bytes()).unwrap();
            assert!(matches!(
                process_one(
                    root.file(),
                    "Movies/changed.strm",
                    &new_url,
                    &bases,
                    true,
                    false
                )
                .unwrap(),
                FileAction::Eligible
            ));
            fs::write(&changed, &unexpected).unwrap();
            assert!(matches!(
                process_one(
                    root.file(),
                    "Movies/changed.strm",
                    &new_url,
                    &bases,
                    false,
                    false
                )
                .unwrap(),
                FileAction::Conflict
            ));
            assert_eq!(fs::read(&changed).unwrap(), unexpected.as_bytes());
        }

        // Execute rewrites only the managed outdated STRM and leaves foreign/symlink/missing untouched.
        assert!(matches!(
            process_one(
                root.file(),
                "Movies/old.strm",
                &new_url,
                &bases,
                false,
                false
            )
            .unwrap(),
            FileAction::Rewritten
        ));
        assert_eq!(
            fs::read(movies.join("old.strm")).unwrap(),
            new_url.as_bytes()
        );
        assert!(matches!(
            process_one(
                root.file(),
                "Movies/foreign.strm",
                &foreign_url,
                &bases,
                false,
                false
            )
            .unwrap(),
            FileAction::Conflict
        ));
        assert_eq!(
            fs::read(movies.join("foreign.strm")).unwrap(),
            b"http://other-server/video.mkv"
        );
        #[cfg(unix)]
        {
            assert!(matches!(
                process_one(
                    root.file(),
                    "Movies/link.strm",
                    &symlink_url,
                    &bases,
                    false,
                    false
                )
                .unwrap(),
                FileAction::Conflict
            ));
            assert_eq!(fs::read(&target).unwrap(), old_url.as_bytes());
        }
        assert!(!movies.join("missing.strm").exists());

        // Re-running after migration is idempotent.
        let modified = || {
            fs::metadata(movies.join("old.strm"))
                .unwrap()
                .modified()
                .unwrap()
        };
        let before = modified();
        assert!(matches!(
            process_one(
                root.file(),
                "Movies/old.strm",
                &new_url,
                &bases,
                false,
                false
            )
            .unwrap(),
            FileAction::AlreadyCurrent
        ));
        assert_eq!(before, modified());
    }
}
