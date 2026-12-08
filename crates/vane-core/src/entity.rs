//! Domain entities: private fields, checked constructors and `rehydrate(Params)`
//! (architecture.md §1.3, database.md §2).
//!
//! Invariants are enforced in exactly one place — `validate` — which both the
//! "new" constructors (live data) and `rehydrate` (database rows, which carry no
//! `CHECK` constraints) go through. Nothing in this module touches SQL or HTTP.

use std::fmt;

use time::OffsetDateTime;

use crate::{
    enums::{DriverKind, FileCategory, FileStatus},
    ids::{AccountId, FileId, MediaFileId, PlayKey, Sha1Hex, TaskId},
    path::{self, LocalRoot, PathPolicy, RemotePath},
    strm,
};

/// A domain invariant was violated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvariantError(pub String);

fn fail(msg: impl Into<String>) -> InvariantError {
    InvariantError(msg.into())
}

fn check_name(field: &str, name: &str, max: usize) -> Result<(), InvariantError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max {
        return Err(fail(format!(
            "{field} must be 1..={max} characters, got {name:?}"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(fail(format!("{field} must not contain control characters")));
    }
    Ok(())
}

// ---------------------------------------------------------------- MediaServer

/// `http(s)://host[:port][/prefix]` root of an upstream Emby/Jellyfin.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UpstreamUrl(Box<str>);

impl UpstreamUrl {
    /// Validate with the shared base-URL grammar.
    pub fn new(raw: &str) -> Result<Self, InvariantError> {
        strm::validate_http_base(raw).map_err(|r| fail(format!("upstream_url {raw:?}: {r}")))?;
        Ok(Self(raw.into()))
    }

    /// URL text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for UpstreamUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// ---------------------------------------------------------------- SyncTask

/// Budget thresholds for one category (database.md §4.2). Evaluated with
/// integer arithmetic: freeze when `d > max_count || (d > min_count && d * 100 > n * percent)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetThresholds {
    max_count: u32,
    min_count: u32,
    percent: u32,
}

impl BudgetThresholds {
    /// Defaults from architecture.md §6.4.
    pub const VIDEO_DEFAULT: Self = Self {
        max_count: 50,
        min_count: 5,
        percent: 1,
    };
    /// Defaults from architecture.md §6.4.
    pub const META_DEFAULT: Self = Self {
        max_count: 200,
        min_count: 20,
        percent: 5,
    };

    /// `min_count <= max_count`, `percent <= 100`.
    pub fn new(max_count: u32, min_count: u32, percent: u32) -> Result<Self, InvariantError> {
        if min_count > max_count || percent > 100 {
            return Err(fail(
                "budget thresholds need min_count <= max_count and percent <= 100",
            ));
        }
        Ok(Self {
            max_count,
            min_count,
            percent,
        })
    }

    /// Absolute ceiling.
    #[must_use]
    pub const fn max_count(&self) -> u32 {
        self.max_count
    }
    /// Deletions below this never trigger the percentage rule.
    #[must_use]
    pub const fn min_count(&self) -> u32 {
        self.min_count
    }
    /// Percentage of the baseline that triggers freezing.
    #[must_use]
    pub const fn percent(&self) -> u32 {
        self.percent
    }

    /// Whether `d` deletions out of `n` baseline entries exceed the budget.
    #[must_use]
    pub const fn is_exceeded(&self, d: u64, n: u64) -> bool {
        d > self.max_count as u64
            || (d > self.min_count as u64
                && d.saturating_mul(100) > n.saturating_mul(self.percent as u64))
    }
}

/// `sync_tasks.delete_budget_config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteBudget {
    /// Video main budget.
    pub video: BudgetThresholds,
    /// Independent metadata budget.
    pub meta: BudgetThresholds,
}

impl DeleteBudget {
    /// Documented defaults.
    pub const DEFAULT: Self = Self {
        video: BudgetThresholds::VIDEO_DEFAULT,
        meta: BudgetThresholds::META_DEFAULT,
    };
}

/// A synchronisation task (`sync_tasks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncTask {
    id: TaskId,
    name: String,
    account_id: AccountId,
    remote_root_id: FileId,
    remote_root_path: RemotePath,
    local_root: LocalRoot,
    delete_budget: DeleteBudget,
    soft_delete_scans: u32,
    path_policy: PathPolicy,
    fsync_files: bool,
    sync_options: crate::sync_options::SyncOptions,
    cron_expr: Option<Box<str>>,
    incremental_cron_expr: Option<Box<str>>,
    enabled: bool,
    retired_at: Option<OffsetDateTime>,
}

/// Everything needed to rebuild a [`SyncTask`] from a database row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncTaskParams {
    /// Primary key.
    pub id: TaskId,
    /// Name.
    pub name: String,
    /// Owning account.
    pub account_id: AccountId,
    /// Netdisk root directory id.
    pub remote_root_id: FileId,
    /// Normalised remote root path.
    pub remote_root_path: RemotePath,
    /// Normalised host root directory.
    pub local_root: LocalRoot,
    /// Delete budgets.
    pub delete_budget: DeleteBudget,
    /// Grace scans before a missing file counts (`>= 1`).
    pub soft_delete_scans: u32,
    /// Component byte limit (`32..=255`).
    pub path_policy: PathPolicy,
    /// `fsync` every written file.
    pub fsync_files: bool,
    /// Task-specific filters and metadata download switches.
    pub sync_options: crate::sync_options::SyncOptions,
    /// Cron expression for full scans, if scheduled.
    pub cron_expr: Option<String>,
    /// Cron expression for incremental runs (`[Phase 2]`, P2-1.3), if
    /// scheduled; same normalisation and length rule as `cron_expr`.
    pub incremental_cron_expr: Option<String>,
    /// Whether the scheduler may run it.
    pub enabled: bool,
}

/// Validate an optional cron column: blank clears, otherwise at most 64
/// characters (the `VARCHAR(64)` column). Field-level normalisation
/// (5-field → 6-field) happens at the Admin API entry point.
fn checked_cron(field: &str, raw: Option<&str>) -> Result<Option<Box<str>>, InvariantError> {
    match raw.map(str::trim).filter(|c| !c.is_empty()) {
        None => Ok(None),
        Some(c) if c.len() > 64 => Err(fail(format!("{field} must be at most 64 characters"))),
        Some(c) => Ok(Some(c.to_owned().into_boxed_str())),
    }
}

impl SyncTask {
    /// Create a task with documented defaults for budgets, grace scans and
    /// `fsync`; `max_component_bytes` must be `32..=255`. `local_root` must be disjoint from every existing task root —
    /// callers pass them in so the invariant is checked here, once.
    pub fn create(
        name: &str,
        account_id: AccountId,
        remote_root_id: FileId,
        remote_root_path: &str,
        local_root: &str,
        existing_roots: &[LocalRoot],
        max_component_bytes: u32,
    ) -> Result<Self, InvariantError> {
        let local_root = path::normalize_local_root(local_root).map_err(|_| {
            fail(format!(
                "local_root {local_root:?} must be an absolute path without '..'"
            ))
        })?;
        Self::ensure_root_disjoint(&local_root, existing_roots)?;
        Self::rehydrate(SyncTaskParams {
            id: TaskId::generate(),
            name: name.to_owned(),
            account_id,
            remote_root_id,
            remote_root_path: RemotePath::new(remote_root_path).map_err(|_| {
                fail(format!(
                    "remote_root_path {remote_root_path:?} must be an absolute path"
                ))
            })?,
            local_root,
            delete_budget: DeleteBudget::DEFAULT,
            soft_delete_scans: 2,
            path_policy: PathPolicy::new(max_component_bytes as usize)
                .map_err(|_| fail("max_component_bytes must be 32..=255"))?,
            fsync_files: false,
            sync_options: crate::sync_options::SyncOptions::default(),
            cron_expr: None,
            incremental_cron_expr: None,
            enabled: true,
        })
    }

    /// Validate a root change against the other tasks' roots (PATCH guard).
    pub fn ensure_root_disjoint(
        new_root: &LocalRoot,
        other_roots: &[LocalRoot],
    ) -> Result<(), InvariantError> {
        path::ensure_disjoint_roots(std::iter::once(new_root).chain(other_roots))
            .map_err(|e| fail(e.to_string()))
    }

    /// Rebuild from stored values, enforcing every invariant.
    pub fn rehydrate(p: SyncTaskParams) -> Result<Self, InvariantError> {
        Self::restore_lifecycle(p, None)
    }

    /// Retirement is separate from scheduling and cannot be restored as enabled.
    pub fn restore_lifecycle(
        p: SyncTaskParams,
        retired_at: Option<OffsetDateTime>,
    ) -> Result<Self, InvariantError> {
        if retired_at.is_some() && p.enabled {
            return Err(fail("retired task cannot be enabled"));
        }
        check_name("sync task name", &p.name, 128)?;
        if p.soft_delete_scans == 0 {
            return Err(fail("soft_delete_scans must be >= 1"));
        }
        if p.path_policy.max_component_bytes() < 32 {
            // `PathPolicy` can only be built in range; guard against future refactors.
            return Err(fail("max_component_bytes must be 32..=255"));
        }
        let cron_expr = checked_cron("cron_expr", p.cron_expr.as_deref())?;
        let incremental_cron_expr =
            checked_cron("incremental_cron_expr", p.incremental_cron_expr.as_deref())?;
        Ok(Self {
            id: p.id,
            name: p.name.trim().to_owned(),
            account_id: p.account_id,
            remote_root_id: p.remote_root_id,
            remote_root_path: p.remote_root_path,
            local_root: p.local_root,
            delete_budget: p.delete_budget,
            soft_delete_scans: p.soft_delete_scans,
            path_policy: p.path_policy,
            fsync_files: p.fsync_files,
            sync_options: p.sync_options,
            cron_expr,
            incremental_cron_expr,
            enabled: p.enabled,
            retired_at,
        })
    }

    /// Permanent exit from normal work; ownership and recovery identity survive.
    #[must_use]
    pub fn retired_at(&self) -> Option<OffsetDateTime> {
        self.retired_at
    }

    /// Primary key.
    #[must_use]
    pub fn id(&self) -> TaskId {
        self.id
    }
    /// Name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Owning account.
    #[must_use]
    pub fn account_id(&self) -> AccountId {
        self.account_id
    }
    /// Netdisk root directory id.
    #[must_use]
    pub fn remote_root_id(&self) -> &FileId {
        &self.remote_root_id
    }
    /// Normalised remote root path.
    #[must_use]
    pub fn remote_root_path(&self) -> &RemotePath {
        &self.remote_root_path
    }
    /// Normalised host root directory.
    #[must_use]
    pub fn local_root(&self) -> &LocalRoot {
        &self.local_root
    }
    /// Delete budgets.
    #[must_use]
    pub fn delete_budget(&self) -> DeleteBudget {
        self.delete_budget
    }
    /// Grace scans.
    #[must_use]
    pub fn soft_delete_scans(&self) -> u32 {
        self.soft_delete_scans
    }
    /// Component byte limit.
    #[must_use]
    pub fn max_component_bytes(&self) -> usize {
        self.path_policy.max_component_bytes()
    }
    /// Path policy for sanitising this task's file names.
    #[must_use]
    pub fn path_policy(&self) -> PathPolicy {
        self.path_policy
    }
    /// `fsync` flag.
    #[must_use]
    pub fn fsync_files(&self) -> bool {
        self.fsync_files
    }
    /// Inclusion policy for this task, retained for the entire run.
    pub fn sync_options(&self) -> &crate::sync_options::SyncOptions {
        &self.sync_options
    }
    /// Cron expression for full scans, if any.
    #[must_use]
    pub fn cron_expr(&self) -> Option<&str> {
        self.cron_expr.as_deref()
    }
    /// Cron expression for incremental runs, if any.
    #[must_use]
    pub fn incremental_cron_expr(&self) -> Option<&str> {
        self.incremental_cron_expr.as_deref()
    }
    /// Whether the scheduler may run it.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

// ---------------------------------------------------------------- MediaFile

/// A managed file (`media_files`) — video `.strm` or a metadata sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFile {
    id: MediaFileId,
    task_id: TaskId,
    account_id: AccountId,
    driver_kind: DriverKind,
    file_id: FileId,
    play_key: Option<PlayKey>,
    category: FileCategory,
    remote_rel_path: String,
    local_rel_path: Option<Box<str>>,
    pending_target_path: Option<Box<str>>,
    size_bytes: u64,
    sha1: Option<Sha1Hex>,
    remote_mtime: Option<OffsetDateTime>,
    status: FileStatus,
    row_version: u64,
    missing_scans: u32,
    delete_protected: bool,
    last_seen_run_seq: u64,
    last_missing_run_seq: u64,
    last_seen_at: OffsetDateTime,
}

/// Everything needed to rebuild a [`MediaFile`] from a database row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFileParams {
    /// Primary key.
    pub id: MediaFileId,
    /// Owning task.
    pub task_id: TaskId,
    /// Owning account (denormalised for the hot path).
    pub account_id: AccountId,
    /// Driver family.
    pub driver_kind: DriverKind,
    /// Netdisk file id.
    pub file_id: FileId,
    /// Playback key (required for `VIDEO`).
    pub play_key: Option<PlayKey>,
    /// Category.
    pub category: FileCategory,
    /// Path relative to the remote root.
    pub remote_rel_path: String,
    /// Path Vane currently holds on disk relative to `local_root` (`None` only for `CONFLICT_CREATE`).
    pub local_rel_path: Option<String>,
    /// Move target while `MOVING` / `CONFLICT_MOVE`.
    pub pending_target_path: Option<String>,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Remote content hash, if known.
    pub sha1: Option<Sha1Hex>,
    /// Remote modification time.
    pub remote_mtime: Option<OffsetDateTime>,
    /// Lifecycle status.
    pub status: FileStatus,
    /// Optimistic row version (`>= 1`).
    pub row_version: u64,
    /// Consecutive clean scans without the file.
    pub missing_scans: u32,
    /// Administrator rejected a delete; keep until it reappears.
    pub delete_protected: bool,
    /// Last run seq that saw the file.
    pub last_seen_run_seq: u64,
    /// Last run seq that advanced `missing_scans`.
    pub last_missing_run_seq: u64,
    /// Wall-clock of the last sighting.
    pub last_seen_at: OffsetDateTime,
}

impl MediaFile {
    /// Open a new file with the write-ahead intent: status `WRITING`, `local_rel_path`
    /// set to the intended target, `row_version = 1`.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_write(
        task_id: TaskId,
        account_id: AccountId,
        driver_kind: DriverKind,
        file_id: FileId,
        play_key: Option<PlayKey>,
        category: FileCategory,
        remote_rel_path: &str,
        target_local_rel_path: &str,
        size_bytes: u64,
        sha1: Option<Sha1Hex>,
        remote_mtime: Option<OffsetDateTime>,
        now: OffsetDateTime,
    ) -> Result<Self, InvariantError> {
        Self::rehydrate(MediaFileParams {
            id: MediaFileId::generate(),
            task_id,
            account_id,
            driver_kind,
            file_id,
            play_key,
            category,
            remote_rel_path: remote_rel_path.to_owned(),
            local_rel_path: Some(target_local_rel_path.to_owned()),
            pending_target_path: None,
            size_bytes,
            sha1,
            remote_mtime,
            status: FileStatus::Writing,
            row_version: 1,
            missing_scans: 0,
            delete_protected: false,
            last_seen_run_seq: 0,
            last_missing_run_seq: 0,
            last_seen_at: now,
        })
    }

    /// Rebuild from stored values, enforcing every invariant (database.md §4.1).
    pub fn rehydrate(p: MediaFileParams) -> Result<Self, InvariantError> {
        if p.category == FileCategory::Video && p.play_key.is_none() {
            return Err(fail("VIDEO files require a play_key"));
        }
        path::validate_relative_path(&p.remote_rel_path).map_err(|_| {
            fail(format!(
                "remote_rel_path {:?} must be a relative path without '.'/'..' components",
                p.remote_rel_path
            ))
        })?;
        for (which, v) in [
            ("local_rel_path", &p.local_rel_path),
            ("pending_target_path", &p.pending_target_path),
        ] {
            if let Some(v) = v {
                path::validate_relative_path(v).map_err(|_| {
                    fail(format!(
                        "{which} {v:?} must be a relative path without '.'/'..' components"
                    ))
                })?;
            }
        }
        match p.status {
            FileStatus::ConflictCreate if p.local_rel_path.is_some() => {
                return Err(fail("CONFLICT_CREATE requires local_rel_path = NULL"));
            }
            // CONFLICT_CREATE never held a path; DELETED is NULL when the file
            // never materialised (expired CONFLICT_CREATE / vanished intent).
            FileStatus::ConflictCreate | FileStatus::Deleted => {}
            _ if p.local_rel_path.is_none() => {
                return Err(fail(format!(
                    "{} requires a non-NULL local_rel_path",
                    p.status
                )));
            }
            _ => {}
        }
        let needs_target = matches!(p.status, FileStatus::Moving | FileStatus::ConflictMove);
        if needs_target != p.pending_target_path.is_some() {
            return Err(fail(format!(
                "{} requires pending_target_path to be {} than NULL",
                p.status,
                if needs_target { "other" } else { "nothing" }
            )));
        }
        if p.row_version == 0 {
            return Err(fail("row_version must be >= 1"));
        }
        Ok(Self {
            id: p.id,
            task_id: p.task_id,
            account_id: p.account_id,
            driver_kind: p.driver_kind,
            file_id: p.file_id,
            play_key: p.play_key,
            category: p.category,
            remote_rel_path: p.remote_rel_path,
            local_rel_path: p.local_rel_path.map(Into::into),
            pending_target_path: p.pending_target_path.map(Into::into),
            size_bytes: p.size_bytes,
            sha1: p.sha1,
            remote_mtime: p.remote_mtime,
            status: p.status,
            row_version: p.row_version,
            missing_scans: p.missing_scans,
            delete_protected: p.delete_protected,
            last_seen_run_seq: p.last_seen_run_seq,
            last_missing_run_seq: p.last_missing_run_seq,
            last_seen_at: p.last_seen_at,
        })
    }

    /// Primary key.
    #[must_use]
    pub fn id(&self) -> MediaFileId {
        self.id
    }
    /// Owning task.
    #[must_use]
    pub fn task_id(&self) -> TaskId {
        self.task_id
    }
    /// Owning account.
    #[must_use]
    pub fn account_id(&self) -> AccountId {
        self.account_id
    }
    /// Driver family.
    #[must_use]
    pub fn driver_kind(&self) -> DriverKind {
        self.driver_kind
    }
    /// Netdisk file id.
    #[must_use]
    pub fn file_id(&self) -> &FileId {
        &self.file_id
    }
    /// Playback key.
    #[must_use]
    pub fn play_key(&self) -> Option<&PlayKey> {
        self.play_key.as_ref()
    }
    /// Category.
    #[must_use]
    pub fn category(&self) -> FileCategory {
        self.category
    }
    /// Remote relative path.
    #[must_use]
    pub fn remote_rel_path(&self) -> &str {
        &self.remote_rel_path
    }
    /// Held local relative path.
    #[must_use]
    pub fn local_rel_path(&self) -> Option<&str> {
        self.local_rel_path.as_deref()
    }
    /// Pending move target.
    #[must_use]
    pub fn pending_target_path(&self) -> Option<&str> {
        self.pending_target_path.as_deref()
    }
    /// Size in bytes.
    #[must_use]
    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }
    /// Remote SHA-1.
    #[must_use]
    pub fn sha1(&self) -> Option<&Sha1Hex> {
        self.sha1.as_ref()
    }
    /// Remote mtime.
    #[must_use]
    pub fn remote_mtime(&self) -> Option<OffsetDateTime> {
        self.remote_mtime
    }
    /// Lifecycle status.
    #[must_use]
    pub fn status(&self) -> FileStatus {
        self.status
    }
    /// Row version.
    #[must_use]
    pub fn row_version(&self) -> u64 {
        self.row_version
    }
    /// Consecutive misses.
    #[must_use]
    pub fn missing_scans(&self) -> u32 {
        self.missing_scans
    }
    /// Delete protection flag.
    #[must_use]
    pub fn delete_protected(&self) -> bool {
        self.delete_protected
    }
    /// Last run seq that saw the file.
    #[must_use]
    pub fn last_seen_run_seq(&self) -> u64 {
        self.last_seen_run_seq
    }
    /// Last run seq that advanced `missing_scans`.
    #[must_use]
    pub fn last_missing_run_seq(&self) -> u64 {
        self.last_missing_run_seq
    }
    /// Last sighting time.
    #[must_use]
    pub fn last_seen_at(&self) -> OffsetDateTime {
        self.last_seen_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_task_defaults_and_root_disjointness() {
        let roots = vec![path::normalize_local_root("/media/movies").unwrap()];
        let t = SyncTask::create(
            "task",
            AccountId::generate(),
            FileId::new("0").unwrap(),
            "/",
            "/media/series",
            &roots,
            240,
        )
        .unwrap();
        assert_eq!(t.soft_delete_scans(), 2);
        assert_eq!(t.delete_budget(), DeleteBudget::DEFAULT);
        assert!(!t.fsync_files() && t.enabled() && t.cron_expr().is_none());
        assert!(t.incremental_cron_expr().is_none());
        assert_eq!(t.path_policy().max_component_bytes(), 240);
        // nested under an existing root
        assert!(
            SyncTask::create(
                "task",
                AccountId::generate(),
                FileId::new("0").unwrap(),
                "/",
                "/media/movies/sub",
                &roots,
                240
            )
            .is_err()
        );
        // parent of an existing root
        assert!(
            SyncTask::create(
                "task",
                AccountId::generate(),
                FileId::new("0").unwrap(),
                "/",
                "/media",
                &roots,
                240
            )
            .is_err()
        );
        // sibling is fine
        assert!(
            SyncTask::create(
                "task",
                AccountId::generate(),
                FileId::new("0").unwrap(),
                "/",
                "/media2",
                &roots,
                130
            )
            .is_ok()
        );
        // bad params
        assert!(
            SyncTask::create(
                "task",
                AccountId::generate(),
                FileId::new("0").unwrap(),
                "/",
                "/ok",
                &[],
                31
            )
            .is_err()
        );
        let base_params = SyncTaskParams {
            id: TaskId::generate(),
            name: "n".into(),
            account_id: AccountId::generate(),
            remote_root_id: FileId::new("0").unwrap(),
            remote_root_path: RemotePath::new("/").unwrap(),
            local_root: path::normalize_local_root("/ok").unwrap(),
            delete_budget: DeleteBudget::DEFAULT,
            soft_delete_scans: 2,
            path_policy: PathPolicy::new(240).unwrap(),
            fsync_files: false,
            sync_options: Default::default(),
            cron_expr: None,
            incremental_cron_expr: None,
            enabled: true,
        };
        let retired_at = OffsetDateTime::UNIX_EPOCH;
        assert!(SyncTask::restore_lifecycle(base_params.clone(), Some(retired_at)).is_err());
        let disabled = SyncTaskParams {
            enabled: false,
            ..base_params.clone()
        };
        assert!(
            SyncTask::rehydrate(disabled.clone())
                .unwrap()
                .retired_at()
                .is_none()
        );
        let retired = SyncTask::restore_lifecycle(disabled, Some(retired_at)).unwrap();
        assert_eq!(retired.retired_at(), Some(retired_at));
        assert!(!retired.enabled());
        let bad_scans = SyncTaskParams {
            soft_delete_scans: 0,
            ..base_params.clone()
        };
        assert!(SyncTask::rehydrate(bad_scans).is_err());
        // Both cron columns share one rule: blank clears, trim, ≤ 64 chars.
        let with_crons = SyncTaskParams {
            cron_expr: Some("  0 */30 * * * *  ".into()),
            incremental_cron_expr: Some("   ".into()),
            ..base_params.clone()
        };
        let t = SyncTask::rehydrate(with_crons).unwrap();
        assert_eq!(t.cron_expr(), Some("0 */30 * * * *"));
        assert_eq!(t.incremental_cron_expr(), None, "blank clears");
        let sixty_five = "x".repeat(65);
        let too_long = SyncTaskParams {
            incremental_cron_expr: Some(sixty_five),
            ..base_params.clone()
        };
        let err = SyncTask::rehydrate(too_long).unwrap_err();
        assert!(err.to_string().contains("incremental_cron_expr"));
        let longest = SyncTaskParams {
            incremental_cron_expr: Some("0 0 3 1 1 * 2027".repeat(2)), // 32 chars
            ..base_params
        };
        assert_eq!(
            SyncTask::rehydrate(longest)
                .unwrap()
                .incremental_cron_expr(),
            Some("0 0 3 1 1 * 20270 0 3 1 1 * 2027")
        );
    }

    #[test]
    fn delete_budget_math_matches_database_doc() {
        let v = BudgetThresholds::VIDEO_DEFAULT;
        assert!(!v.is_exceeded(50, 1_000_000));
        assert!(v.is_exceeded(51, 1_000_000));
        assert!(!v.is_exceeded(5, 100)); // 5 of 100 = 5% but d <= min_count
        assert!(v.is_exceeded(6, 100)); // 6 of 100 = 6% > 1%
        assert!(!v.is_exceeded(5, 0)); // n = 0 edge: d not > min_count
        let m = BudgetThresholds::META_DEFAULT;
        assert!(!m.is_exceeded(20, 0));
        assert!(m.is_exceeded(21, 100)); // 21% > 5%
        assert!(!m.is_exceeded(20, 100)); // 20% but d <= min_count
        assert!(m.is_exceeded(201, 1_000_000));
        assert!(BudgetThresholds::new(10, 11, 1).is_err());
        assert!(BudgetThresholds::new(10, 1, 101).is_err());
    }

    fn file(
        status: FileStatus,
        local: Option<&str>,
        target: Option<&str>,
        cat: FileCategory,
        key: Option<&str>,
    ) -> Result<MediaFile, InvariantError> {
        MediaFile::rehydrate(MediaFileParams {
            id: MediaFileId::generate(),
            task_id: TaskId::generate(),
            account_id: AccountId::generate(),
            driver_kind: DriverKind::Open115,
            file_id: FileId::new("2323423573680609857").unwrap(),
            play_key: key.map(PlayKey::new).transpose().unwrap(),
            category: cat,
            remote_rel_path: "Movies/X (2024)/X.mkv".into(),
            local_rel_path: local.map(str::to_owned),
            pending_target_path: target.map(str::to_owned),
            size_bytes: 10,
            sha1: Some(Sha1Hex::new(&"a".repeat(40)).unwrap()),
            remote_mtime: None,
            status,
            row_version: 1,
            missing_scans: 0,
            delete_protected: false,
            last_seen_run_seq: 0,
            last_missing_run_seq: 0,
            last_seen_at: OffsetDateTime::UNIX_EPOCH,
        })
    }

    #[test]
    fn media_file_invariants_follow_the_state_table() {
        assert!(
            file(
                FileStatus::Active,
                Some("a.strm"),
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::Active,
                Some("a.strm"),
                None,
                FileCategory::Video,
                None
            )
            .is_err(),
            "VIDEO needs play_key"
        );
        assert!(
            file(
                FileStatus::Active,
                Some("a.strm"),
                None,
                FileCategory::Nfo,
                None
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::ConflictCreate,
                None,
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::ConflictCreate,
                Some("a.strm"),
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_err(),
            "CONFLICT_CREATE must have NULL path"
        );
        assert!(
            file(FileStatus::Active, None, None, FileCategory::Nfo, None).is_err(),
            "ACTIVE needs a path"
        );
        assert!(
            file(FileStatus::Deleted, None, None, FileCategory::Nfo, None).is_ok(),
            "DELETED may be NULL when the file never materialised"
        );
        assert!(
            file(
                FileStatus::Moving,
                Some("old.strm"),
                Some("new.strm"),
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::Moving,
                Some("old.strm"),
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_err(),
            "MOVING needs a target"
        );
        assert!(
            file(
                FileStatus::ConflictMove,
                Some("old.strm"),
                Some("new.strm"),
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::Active,
                Some("a.strm"),
                Some("t"),
                FileCategory::Video,
                Some("k")
            )
            .is_err(),
            "ACTIVE must not carry a target"
        );
        assert!(
            file(
                FileStatus::Deleted,
                Some("history.strm"),
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_ok()
        );
        assert!(
            file(
                FileStatus::Writing,
                None,
                None,
                FileCategory::Video,
                Some("k")
            )
            .is_err(),
            "WRITING carries the target path"
        );
        assert!(
            file(
                FileStatus::Active,
                Some("../escape"),
                None,
                FileCategory::Nfo,
                None
            )
            .is_err()
        );
        assert!(
            file(
                FileStatus::Active,
                Some("/abs"),
                None,
                FileCategory::Nfo,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn begin_write_opens_with_intent() {
        let f = MediaFile::begin_write(
            TaskId::generate(),
            AccountId::generate(),
            DriverKind::Open115,
            FileId::new("1").unwrap(),
            Some(PlayKey::new("k").unwrap()),
            FileCategory::Video,
            "Movies/X.mkv",
            "Movies/X.strm",
            10,
            None,
            None,
            OffsetDateTime::UNIX_EPOCH,
        )
        .unwrap();
        assert_eq!(f.status(), FileStatus::Writing);
        assert_eq!(f.local_rel_path(), Some("Movies/X.strm"));
        assert_eq!(f.row_version(), 1);
        assert_eq!(f.task_id().as_uuid().get_version_num(), 7);
    }
}
