//! dirfd-relative filesystem primitives (architecture.md §6.5).
//!
//! Every operation is issued relative to a verified directory handle opened
//! with `O_DIRECTORY | O_NOFOLLOW`, so a symlinked or swapped directory below
//! `local_root` cannot redirect Vane outside the task root. All syscalls are
//! the safe `rustix` wrappers — this crate forbids `unsafe`.
//!
//! Non-clobbering is a property of the operation itself: creates and moves use
//! `renameat_with(RENAME_NOREPLACE)` (Linux) / `renamex_np(RENAME_EXCL)`
//! (macOS). When the kernel or filesystem does not support it the error is
//! surfaced as [`is_unsupported`] and callers must **not** fall back to a
//! replacing rename.

use std::{
    fs::File,
    future::Future,
    io::{self, Read, Write},
    os::fd::OwnedFd,
    sync::{Arc, Mutex},
};

use rand::RngCore;
use rustix::{
    fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags},
    io::Errno,
};
use vane_core::path::TEMP_PREFIX;

tokio::task_local! {
    static TASK_FS_LOCK: Arc<Mutex<vane_db::PgAdvisoryLockGuard>>;
}

/// Keep a task's database lock alive until its last blocking syscall ends,
/// including when the async run is cancelled. Ordinary completion still
/// confirms unlock before returning the connection to its pool.
pub(crate) async fn with_task_lock<T, F>(
    guard: vane_db::PgAdvisoryLockGuard,
    operation: F,
) -> crate::Result<T>
where
    F: Future<Output = crate::Result<T>>,
{
    let (outcome, unlocked) = run_with_lease(guard, operation).await;
    if let Err(error) = unlocked {
        tracing::error!(error = %error, "advisory unlock failed; session detached");
    }
    outcome
}

/// Output publication must report an unconfirmed unlock to the dispatcher.
pub(crate) async fn with_output_lock<T>(
    guard: vane_db::PgAdvisoryLockGuard,
    operation: impl Future<Output = crate::Result<T>>,
) -> crate::Result<T> {
    let (outcome, unlocked) = run_with_lease(guard, operation).await;
    unlocked?;
    outcome
}

async fn run_with_lease<T>(
    guard: vane_db::PgAdvisoryLockGuard,
    operation: impl Future<Output = T>,
) -> (T, crate::Result<()>) {
    let lease = Arc::new(Mutex::new(guard));
    let outcome = TASK_FS_LOCK.scope(Arc::clone(&lease), operation).await;
    let unlocked = match Arc::try_unwrap(lease) {
        Ok(guard) => {
            let guard = guard
                .into_inner()
                .unwrap_or_else(|error| error.into_inner());
            match guard.unlock().await {
                Ok(true) => Ok(()),
                Ok(false) => Err(crate::AdapterError::Inconsistent(
                    "task lock ownership lost".into(),
                )),
                Err(error) => Err(error.into()),
            }
        }
        Err(_) => Err(crate::AdapterError::Inconsistent(
            "task disk operation still active".into(),
        )),
    };
    (outcome, unlocked)
}

/// Bounded executor for filesystem syscalls that may block on a NAS disk.
/// The permit lives in the blocking closure so cancellation of the async
/// caller cannot release capacity while the syscall is still running.
#[derive(Clone)]
pub struct BlockingFs {
    permits: Arc<tokio::sync::Semaphore>,
    #[cfg(feature = "test-hooks")]
    pub(crate) root_open_hook: Option<RootOpenHook>,
}

#[cfg(feature = "test-hooks")]
type RootOpenHook = Arc<dyn Fn(&str) + Send + Sync>;

impl BlockingFs {
    /// Suspend a fixture on the blocking worker after opening a specific root.
    #[cfg(feature = "test-hooks")]
    pub fn on_root_open(mut self, hook: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.root_open_hook = Some(Arc::new(hook));
        self
    }

    /// Create a worker gate with a fixed maximum number of simultaneous jobs.
    #[must_use]
    pub fn new(max_jobs: usize) -> Self {
        Self {
            permits: Arc::new(tokio::sync::Semaphore::new(max_jobs.max(1))),
            #[cfg(feature = "test-hooks")]
            root_open_hook: None,
        }
    }

    /// Reserve capacity before an async caller rechecks its authority. The
    /// reservation is consumed by dispatch and retained in the blocking worker.
    pub async fn reserve(&self) -> io::Result<BlockingFsPermit> {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(|_| io::Error::other("filesystem worker is shutting down"))?;
        Ok(BlockingFsPermit { permit })
    }

    /// Run one complete filesystem operation away from Tokio executor threads.
    pub async fn run<T, F>(&self, operation: F) -> io::Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> io::Result<T> + Send + 'static,
    {
        self.reserve().await?.run(operation).await
    }
}

/// An unused reservation releases capacity on cancellation; a dispatched one
/// stays with its worker until the actual filesystem operation has stopped.
pub struct BlockingFsPermit {
    permit: tokio::sync::OwnedSemaphorePermit,
}
impl BlockingFsPermit {
    pub async fn run<T, F>(self, operation: F) -> io::Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> io::Result<T> + Send + 'static,
    {
        let task_lock = TASK_FS_LOCK.try_with(Arc::clone).ok();
        tokio::task::spawn_blocking(move || {
            let _permit = self.permit;
            let _task_lock = task_lock;
            operation()
        })
        .await
        .map_err(io::Error::other)?
    }
}

impl Default for BlockingFs {
    fn default() -> Self {
        Self::new(4)
    }
}

const DIR_755: Mode = Mode::from_bits_retain(0o755);
const FILE_644: Mode = Mode::from_bits_retain(0o644);

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// The opened `local_root`. Paths inside the task are always resolved from
/// this handle, never from the configured string again.
#[derive(Debug)]
pub struct RootDir {
    file: File,
    path: String,
}

impl RootDir {
    /// Open the configured root as a directory (the root path itself is
    /// operator configuration; everything *below* it is opened `NOFOLLOW`).
    pub fn open(path: &str) -> io::Result<Self> {
        let fd: OwnedFd = fs::open(path, DIR_FLAGS, Mode::empty())?;
        Ok(Self {
            file: File::from(fd),
            path: path.to_owned(),
        })
    }

    /// Observe the opened directory only while its configured name still
    /// resolves to that object through a no-follow directory open.
    pub fn observed_identity(&self) -> io::Result<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let opened = self.file.metadata()?;
        let current = Self::open(&self.path)?;
        let named = current.file.metadata()?;
        let identity = (opened.dev(), opened.ino());
        if identity != (named.dev(), named.ino()) {
            return Err(io::Error::other("local root changed during observation"));
        }
        Ok(identity)
    }

    /// Require the opened directory and its configured name to match a
    /// previously admitted physical identity.
    pub fn ensure_identity(&self, expected: (u64, u64)) -> io::Result<()> {
        let observed = self.observed_identity()?;
        if observed == expected {
            Ok(())
        } else {
            Err(io::Error::other("local root identity does not match"))
        }
    }

    /// Recheck the pinned handle after a potentially long remote listing.
    pub(crate) async fn recheck(&self, worker: &BlockingFs) -> io::Result<()> {
        let pinned = Self {
            file: self.file.try_clone()?,
            path: self.path.clone(),
        };
        worker
            .run(move || pinned.observed_identity().map(|_| ()))
            .await
    }

    /// The directory handle.
    #[must_use]
    pub fn file(&self) -> &File {
        &self.file
    }

    /// Configured path (diagnostics only).
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// What already exists at a path we wanted to use.
#[derive(Debug)]
pub enum Existing {
    /// A regular file, opened read-only without following symlinks.
    Regular(File),
    /// Something that must never be touched: a symlink, directory, device…
    NotRegular(EntryKind),
}

/// Coarse kind of a directory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// Regular file.
    Regular,
    /// Directory.
    Directory,
    /// Symbolic link (never followed below the root).
    Symlink,
    /// Anything else (sockets, devices, fifos).
    Other,
}

impl EntryKind {
    fn from_file_type(ft: FileType) -> Self {
        if ft.is_file() {
            Self::Regular
        } else if ft.is_dir() {
            Self::Directory
        } else if ft.is_symlink() {
            Self::Symlink
        } else {
            Self::Other
        }
    }
}

/// Open the directory `name` directly below `parent`, optionally creating it.
/// A symlink in place of the directory fails with `ELOOP` (never followed).
pub fn open_dir_at(parent: &File, name: &str, create: bool) -> io::Result<File> {
    match fs::openat(parent, name, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(File::from(fd)),
        Err(Errno::NOENT) if create => match fs::mkdirat(parent, name, DIR_755) {
            Ok(()) | Err(Errno::EXIST) => Ok(File::from(fs::openat(
                parent,
                name,
                DIR_FLAGS,
                Mode::empty(),
            )?)),
            Err(e) => Err(e.into()),
        },
        Err(e) => Err(e.into()),
    }
}

/// Walk `components` from `start`, each step opened with `O_NOFOLLOW`.
/// Components are already sanitised by `PathPolicy` (no `/`, `.`, `..`).
pub fn open_dir_below(start: &File, components: &[&str], create: bool) -> io::Result<File> {
    let mut cur = start.try_clone()?;
    for c in components {
        cur = open_dir_at(&cur, c, create)?;
    }
    Ok(cur)
}

/// Inspect `name` below `dir` without following symlinks: `None` when absent.
pub fn entry_kind(dir: &File, name: &str) -> io::Result<Option<EntryKind>> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => Ok(Some(EntryKind::from_file_type(FileType::from_raw_mode(
            st.st_mode,
        )))),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Open `name` below `dir` as a regular file without following symlinks.
/// Symlinks and other non-regular entries come back as [`Existing::NotRegular`]
/// so callers refuse them instead of reading through them.
pub fn open_nofollow(dir: &File, name: &str) -> io::Result<Option<Existing>> {
    match fs::openat(dir, name, FILE_FLAGS, Mode::empty()) {
        Ok(fd) => {
            let file = File::from(fd);
            let st = fs::fstat(&file)?;
            let kind = EntryKind::from_file_type(FileType::from_raw_mode(st.st_mode));
            Ok(Some(if kind == EntryKind::Regular {
                Existing::Regular(file)
            } else {
                Existing::NotRegular(kind)
            }))
        }
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::LOOP) => Ok(Some(Existing::NotRegular(EntryKind::Symlink))),
        Err(e) => Err(e.into()),
    }
}

/// Result of [`read_regular`].
#[derive(Debug, PartialEq, Eq)]
pub enum ReadOutcome {
    /// No entry at that name.
    Absent,
    /// Present but not a regular file (symlink / directory / device).
    NotRegular(EntryKind),
    /// Regular file larger than the allowed size.
    TooLarge(u64),
    /// Regular file contents.
    Content(Vec<u8>),
}

/// Read the whole regular file at `name` (at most `max` bytes; larger files are
/// reported as `TooLarge` rather than buffered).
pub fn read_regular(dir: &File, name: &str, max: u64) -> io::Result<ReadOutcome> {
    match open_nofollow(dir, name)? {
        None => Ok(ReadOutcome::Absent),
        Some(Existing::NotRegular(k)) => Ok(ReadOutcome::NotRegular(k)),
        Some(Existing::Regular(file)) => {
            let size = u64::try_from(fs::fstat(&file)?.st_size).unwrap_or(u64::MAX);
            if size > max {
                return Ok(ReadOutcome::TooLarge(size));
            }
            let mut buf = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
            file.take(max.saturating_add(1)).read_to_end(&mut buf)?;
            if buf.len() as u64 > max {
                return Ok(ReadOutcome::TooLarge(buf.len() as u64));
            }
            Ok(ReadOutcome::Content(buf))
        }
    }
}

/// Create a fresh `.vane.tmp.*` file in `dir` with `O_EXCL` (never clobbers an
/// existing temp) and return its handle and name.
pub fn create_temp(dir: &File) -> io::Result<(File, String)> {
    let flags = OFlags::RDWR
        .union(OFlags::CREATE)
        .union(OFlags::EXCL)
        .union(FILE_FLAGS);
    let mut last: io::Error = io::Error::other("temporary file name space exhausted");
    for _ in 0..16 {
        let name = format!("{TEMP_PREFIX}{:032x}", rand::rng().next_u64());
        match fs::openat(dir, &name, flags, FILE_644) {
            Ok(fd) => return Ok((File::from(fd), name)),
            Err(Errno::EXIST) => last = io::Error::from(Errno::EXIST),
            Err(e) => return Err(e.into()),
        }
    }
    Err(last)
}

/// Write `bytes` and optionally `fsync`. The caller closes/renames afterwards.
pub fn write_all(file: &File, bytes: &[u8], fsync: bool) -> io::Result<()> {
    let mut w = io::BufWriter::new(file);
    w.write_all(bytes)?;
    w.flush()?;
    drop(w);
    if fsync {
        file.sync_all()?;
    }
    Ok(())
}

/// Rename `from` → `to` inside `dir`, **failing with `EEXIST` instead of
/// replacing** an existing target.
pub fn rename_noreplace(dir: &File, from: &str, to: &str) -> io::Result<()> {
    rename_noreplace_between(dir, from, dir, to)
}

/// Non-clobbering rename between two directory handles (a move across
/// directories). `EEXIST` when `to` is taken; see [`is_unsupported`].
pub fn rename_noreplace_between(
    from_dir: &File,
    from: &str,
    to_dir: &File,
    to: &str,
) -> io::Result<()> {
    fs::renameat_with(from_dir, from, to_dir, to, RenameFlags::NOREPLACE).map_err(Into::into)
}

mod guarded;
pub(crate) use guarded::{create_checked, remove_checked, replace_checked};
mod probe;
pub(crate) use probe::probe_root;
pub use probe::{OutputProbe, ProbeStep};

/// Unlink a file below `dir`; a missing entry is success (idempotent).
pub fn unlink_file(dir: &File, name: &str) -> io::Result<()> {
    match fs::unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Remove an empty directory below `dir`. `false` when it is not empty (or is
/// not a directory) — never recursive.
pub fn remove_dir_if_empty(dir: &File, name: &str) -> io::Result<bool> {
    match fs::unlinkat(dir, name, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => Ok(true),
        Err(Errno::NOTEMPTY) | Err(Errno::BUSY) | Err(Errno::NOTDIR) | Err(Errno::EXIST) => {
            Ok(false)
        }
        Err(e) => Err(e.into()),
    }
}

/// Entries directly inside `dir` with their kinds (non-recursive).
pub fn list_entries(dir: &File) -> io::Result<Vec<(String, EntryKind)>> {
    let mut out = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        let mut kind = EntryKind::from_file_type(entry.file_type());
        if kind == EntryKind::Other {
            // Filesystems without `d_type` report "unknown": resolve it.
            kind = entry_kind(dir, &String::from_utf8_lossy(name))?.unwrap_or(EntryKind::Other);
        }
        out.push((String::from_utf8_lossy(name).into_owned(), kind));
    }
    Ok(out)
}

/// `ENOENT`.
#[must_use]
pub fn is_not_found(e: &io::Error) -> bool {
    e.raw_os_error() == Some(Errno::NOENT.raw_os_error())
}
/// `EEXIST`.
#[must_use]
pub fn is_already_exists(e: &io::Error) -> bool {
    e.raw_os_error() == Some(Errno::EXIST.raw_os_error())
}
/// `ELOOP`: a symlink sat where a directory/file was expected.
#[must_use]
pub fn is_symlink_loop(e: &io::Error) -> bool {
    e.raw_os_error() == Some(Errno::LOOP.raw_os_error())
}
/// `ENOTDIR`.
#[must_use]
pub fn is_not_dir(e: &io::Error) -> bool {
    e.raw_os_error() == Some(Errno::NOTDIR.raw_os_error())
}
/// `ENOTEMPTY` / `EBUSY` / `EEXIST` from `rmdir`.
#[must_use]
pub fn is_not_empty(e: &io::Error) -> bool {
    is(e, Errno::NOTEMPTY) || is(e, Errno::BUSY) || is(e, Errno::EXIST)
}
/// The platform/filesystem does not support `RENAME_NOREPLACE`
/// (`ENOSYS` / `EINVAL` / `EOPNOTSUPP`). Callers must fail the move, never
/// degrade to a replacing rename.
#[must_use]
pub fn is_unsupported(e: &io::Error) -> bool {
    is(e, Errno::NOSYS) || is(e, Errno::INVAL) || is(e, Errno::OPNOTSUPP)
}

fn is(e: &io::Error, want: Errno) -> bool {
    e.raw_os_error() == Some(want.raw_os_error())
}

#[cfg(test)]
mod blocking_tests {
    use super::BlockingFs;
    use std::{
        io,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    #[tokio::test]
    async fn reserved_capacity_is_released_only_when_unused_or_worker_finishes() {
        let worker = BlockingFs::new(1);
        let reserved = worker.reserve().await.unwrap();
        assert_eq!(worker.permits.available_permits(), 0);
        drop(reserved);
        assert_eq!(worker.permits.available_permits(), 1);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let reserved = worker.reserve().await.unwrap();
        let task = tokio::spawn(async move {
            reserved
                .run(move || {
                    let _ = started_tx.send(());
                    release_rx.recv().map_err(io::Error::other)?;
                    Ok(())
                })
                .await
        });
        started_rx.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(worker.permits.available_permits(), 0);
        release_tx.send(()).unwrap();
        let reserved = tokio::time::timeout(Duration::from_secs(2), worker.reserve())
            .await
            .unwrap()
            .unwrap();
        drop(reserved);
        assert_eq!(worker.permits.available_permits(), 1);
    }

    #[tokio::test]
    async fn filesystem_jobs_are_offloaded_and_limited() {
        let worker = BlockingFs::new(2);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut jobs = Vec::new();
        for _ in 0..8 {
            let worker = worker.clone();
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            jobs.push(tokio::spawn(async move {
                worker
                    .run(move || {
                        let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(current, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(10));
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok::<_, io::Error>(())
                    })
                    .await
            }));
        }
        for job in jobs {
            job.await.unwrap().unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), 2);

        let (release_tx, release_rx) = mpsc::channel();
        let started = Arc::new(AtomicUsize::new(0));
        let worker_job = {
            let worker = worker.clone();
            let started = Arc::clone(&started);
            tokio::spawn(async move {
                worker
                    .run(move || {
                        started.store(1, Ordering::SeqCst);
                        release_rx.recv().map_err(io::Error::other)?;
                        Ok::<_, io::Error>(())
                    })
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            while started.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::time::timeout(
            Duration::from_millis(50),
            tokio::time::sleep(Duration::from_millis(5)),
        )
        .await
        .unwrap();
        release_tx.send(()).unwrap();
        worker_job.await.unwrap().unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn output_publication_reports_unconfirmed_unlock() {
        let Ok(url) = std::env::var("VANE_TEST_DATABASE_URL") else {
            return;
        };
        let pool = vane_db::pool::connect(&url).await.unwrap();
        let locks = vane_db::PgLockManager::new(&pool);
        let task = uuid::Uuid::now_v7();
        let mut guard = locks
            .try_acquire(vane_db::LockDomain::SyncTask, task)
            .await
            .unwrap()
            .unwrap();
        let released: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(guard.key())
            .fetch_one(guard.connection())
            .await
            .unwrap();
        assert!(released);
        assert!(matches!(
            super::with_output_lock(guard, async { Ok(()) }).await,
            Err(crate::AdapterError::Inconsistent(_))
        ));
        pool.close().await;
    }

    #[tokio::test]
    #[ignore]
    async fn cancelled_filesystem_job_retains_capacity_and_task_lock_until_finished() {
        let Ok(url) = std::env::var("VANE_TEST_DATABASE_URL") else {
            return;
        };
        let pool = vane_db::pool::connect(&url).await.unwrap();
        let locks = vane_db::PgLockManager::new(&pool);
        let task = uuid::Uuid::now_v7();
        let guard = locks
            .try_acquire(vane_db::LockDomain::SyncTask, task)
            .await
            .unwrap()
            .unwrap();
        let worker = BlockingFs::new(1);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let job = {
            let worker = worker.clone();
            tokio::spawn(super::with_task_lock(guard, async move {
                worker
                    .run(move || {
                        let _ = started_tx.send(());
                        release_rx.recv().map_err(io::Error::other)?;
                        Ok(())
                    })
                    .await?;
                Ok(())
            }))
        };
        tokio::time::timeout(Duration::from_secs(2), started_rx)
            .await
            .unwrap()
            .unwrap();
        job.abort();
        assert!(job.await.unwrap_err().is_cancelled());
        assert_eq!(worker.permits.available_permits(), 0);
        assert!(
            locks
                .try_acquire(vane_db::LockDomain::SyncTask, task)
                .await
                .unwrap()
                .is_none(),
            "a replacement run must wait for the cancelled run's disk operation"
        );
        release_tx.send(()).unwrap();
        let guard = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(guard) = locks
                    .try_acquire(vane_db::LockDomain::SyncTask, task)
                    .await
                    .unwrap()
                {
                    break guard;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(worker.permits.available_permits(), 1);
        guard.unlock().await.unwrap();
        pool.close().await;
    }
}

#[cfg(test)]
mod root_identity_tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, symlink};

    #[test]
    fn root_identity_binds_the_opened_directory_and_current_name() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("media");
        std::fs::create_dir(&root).unwrap();
        let opened = RootDir::open(root.to_str().unwrap()).unwrap();
        let original = opened.file().metadata().unwrap();
        assert_eq!(
            opened.observed_identity().unwrap(),
            (original.dev(), original.ino())
        );
        assert!(
            opened
                .ensure_identity((original.dev(), original.ino()))
                .is_ok()
        );
        assert!(
            opened
                .ensure_identity((original.dev(), original.ino() + 1))
                .is_err()
        );
        std::fs::rename(&root, work.path().join("retained")).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert!(opened.observed_identity().is_err());
        let fresh = RootDir::open(root.to_str().unwrap()).unwrap();
        assert_ne!(
            fresh.observed_identity().unwrap(),
            (original.dev(), original.ino())
        );
        std::fs::rename(&root, work.path().join("replacement")).unwrap();
        symlink(work.path().join("retained"), &root).unwrap();
        assert!(opened.observed_identity().is_err());
        assert!(fresh.observed_identity().is_err());
        assert!(RootDir::open(root.to_str().unwrap()).is_err());
    }
}
