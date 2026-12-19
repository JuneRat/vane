//! Exercise the same guarded operations as materialization, inside a fresh
//! private directory. Never scan the output or adopt an existing temp file.
use super::guarded::{private_dir, same_file};
use super::*;

const SAMPLE: &str = "sample";

/// The operation that failed, without paths, sample data or OS error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStep {
    Open,
    Prepare,
    Create,
    NoReplace,
    Exchange,
    Rollback,
    Cleanup,
    Identity,
    Worker,
}

/// A busy or changed task has not passed the probe. Preserve the original
/// failure even when the filesystem also refuses to clean up afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputProbe {
    Passed,
    Busy,
    Changed,
    Failed {
        step: ProbeStep,
        cleanup_failed: bool,
    },
}

impl OutputProbe {
    pub(crate) fn failed(step: ProbeStep) -> Self {
        Self::Failed {
            step,
            cleanup_failed: false,
        }
    }
}

pub(crate) fn probe_root(path: &str, expected: (u64, u64)) -> OutputProbe {
    let Ok(root) = RootDir::open(path) else {
        return OutputProbe::failed(ProbeStep::Open);
    };
    if root.ensure_identity(expected).is_err() {
        return OutputProbe::failed(ProbeStep::Identity);
    }
    probe_in(&root, exercise)
}

fn probe_in(
    root: &RootDir,
    run: impl FnOnce(&File, &[u8], &[u8]) -> Result<(), ProbeStep>,
) -> OutputProbe {
    let Ok((name, dir)) = private_dir(root.file()) else {
        return OutputProbe::failed(ProbeStep::Prepare);
    };
    // Only exact, per-run markers can authorize cleanup, including after an
    // ambiguous exchange. Unknown bytes and extra entries stay for inspection.
    let original = rand::random::<[u8; 32]>();
    let updated = rand::random::<[u8; 32]>();
    let result = run(&dir, &original, &updated);
    let cleaned = cleanup(&dir, &original, &updated, result.is_err()).is_ok()
        && matches!(same_file(root.file(), &name, &dir), Ok(true))
        && matches!(remove_dir_if_empty(root.file(), &name), Ok(true))
        && matches!(entry_kind(root.file(), &name), Ok(None));
    if let Err(step) = result {
        return OutputProbe::Failed {
            step,
            cleanup_failed: !cleaned,
        };
    }
    if !cleaned {
        return OutputProbe::failed(ProbeStep::Cleanup);
    }
    if root.observed_identity().is_err() {
        return OutputProbe::failed(ProbeStep::Identity);
    }
    OutputProbe::Passed
}

fn matches_bytes(dir: &File, name: &str, expected: &[u8]) -> io::Result<bool> {
    Ok(
        matches!(read_regular(dir, name, expected.len() as u64)?, ReadOutcome::Content(v) if v == expected),
    )
}

fn exercise(dir: &File, original: &[u8], updated: &[u8]) -> Result<(), ProbeStep> {
    use ProbeStep::*;

    create_checked(dir, SAMPLE, original, true).map_err(|_| Create)?;
    if !matches_bytes(dir, SAMPLE, original).map_err(|_| Create)? {
        return Err(Create);
    }

    // An arbitrary I/O failure does not prove that NOREPLACE works.
    if !matches!(create_checked(dir, SAMPLE, updated, true), Err(e) if is_already_exists(&e))
        || !matches_bytes(dir, SAMPLE, original).map_err(|_| NoReplace)?
    {
        return Err(NoReplace);
    }

    if !replace_checked(dir, SAMPLE, updated, true, |d, n| {
        matches_bytes(d, n, original)
    })
    .map_err(|_| Exchange)?
        || !matches_bytes(dir, SAMPLE, updated).map_err(|_| Exchange)?
    {
        return Err(Exchange);
    }

    // Simulate a stale writer. Check that we actually saw the displaced
    // version and got that very inode back after the rejected replacement.
    let Some(Existing::Regular(before)) = open_nofollow(dir, SAMPLE).map_err(|_| Rollback)? else {
        return Err(Rollback);
    };
    let mut saw_updated = false;
    let accepted = replace_checked(dir, SAMPLE, original, true, |d, n| {
        saw_updated = same_file(d, n, &before)? && matches_bytes(d, n, updated)?;
        Ok(false)
    })
    .map_err(|_| Rollback)?;
    if accepted
        || !saw_updated
        || !same_file(dir, SAMPLE, &before).map_err(|_| Rollback)?
        || !matches_bytes(dir, SAMPLE, updated).map_err(|_| Rollback)?
    {
        return Err(Rollback);
    }
    Ok(())
}

fn cleanup(dir: &File, original: &[u8], updated: &[u8], interrupted: bool) -> io::Result<()> {
    let owned = |d: &File, n: &str| {
        Ok(
            matches!(read_regular(d, n, original.len() as u64)?, ReadOutcome::Content(v)
            if v == updated || (interrupted && v == original)),
        )
    };
    if interrupted && entry_kind(dir, SAMPLE)?.is_none() {
        return Ok(());
    }
    if !owned(dir, SAMPLE)? || !remove_checked(dir, SAMPLE, owned)? {
        return Err(io::Error::other("probe sample changed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs as disk, os::unix::fs::symlink};

    #[test]
    fn real_guarded_writes_preserve_foreign_entries_and_do_not_follow_links() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let foreign = dir.join("foreign.nfo");
        let temp = dir.join(format!("{TEMP_PREFIX}{:032x}", 123));
        disk::write(&foreign, "keep").unwrap();
        disk::write(&temp, "not ours").unwrap();
        let link = dir.join("link");
        symlink(dir, &link).unwrap();
        let identity = RootDir::open(dir.to_str().unwrap())
            .unwrap()
            .observed_identity()
            .unwrap();
        assert_eq!(
            probe_root(dir.to_str().unwrap(), (identity.0, identity.1 ^ 1)),
            OutputProbe::failed(ProbeStep::Identity)
        );
        for _ in 0..2 {
            assert_eq!(
                probe_root(dir.to_str().unwrap(), identity),
                OutputProbe::Passed
            );
        }
        for path in [link, dir.join("missing"), foreign.clone()] {
            assert_eq!(
                probe_root(path.to_str().unwrap(), identity),
                OutputProbe::failed(ProbeStep::Open)
            );
        }
        assert_eq!(disk::read_dir(dir).unwrap().count(), 3);
        assert_eq!(disk::read(&foreign).unwrap(), b"keep");
        assert_eq!(disk::read(&temp).unwrap(), b"not ours");
    }

    #[test]
    fn failed_exchange_cleans_only_owned_sample_and_preserves_failure_stage() {
        let work = tempfile::tempdir().unwrap();
        let root = RootDir::open(work.path().to_str().unwrap()).unwrap();
        let result = probe_in(&root, |dir, original, _| {
            create_checked(dir, SAMPLE, original, true).unwrap();
            Err(ProbeStep::Exchange)
        });
        assert_eq!(result, OutputProbe::failed(ProbeStep::Exchange));
        assert_eq!(disk::read_dir(work.path()).unwrap().count(), 0);
    }

    #[test]
    fn cleanup_preserves_a_changed_sample_and_reports_both_failures() {
        let work = tempfile::tempdir().unwrap();
        let root = RootDir::open(work.path().to_str().unwrap()).unwrap();
        let result = probe_in(&root, |dir, _, _| {
            create_checked(dir, SAMPLE, b"other writer", true).unwrap();
            Err(ProbeStep::Rollback)
        });
        assert_eq!(
            result,
            OutputProbe::Failed {
                step: ProbeStep::Rollback,
                cleanup_failed: true
            }
        );
        let retained = disk::read_dir(work.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(disk::read(retained.join(SAMPLE)).unwrap(), b"other writer");
    }

    #[test]
    fn extra_entry_blocks_cleanup_without_recursive_removal() {
        let work = tempfile::tempdir().unwrap();
        let root = RootDir::open(work.path().to_str().unwrap()).unwrap();
        let result = probe_in(&root, |dir, original, updated| {
            exercise(dir, original, updated)?;
            create_checked(dir, "unrelated", b"keep", false).unwrap();
            Ok(())
        });
        assert_eq!(result, OutputProbe::failed(ProbeStep::Cleanup));
        let retained = disk::read_dir(work.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(!retained.join(SAMPLE).exists());
        assert_eq!(disk::read(retained.join("unrelated")).unwrap(), b"keep");
    }

    #[test]
    fn replaced_root_cannot_pass_or_redirect_cleanup() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().join("output");
        let old = work.path().join("old");
        disk::create_dir(&path).unwrap();
        let root = RootDir::open(path.to_str().unwrap()).unwrap();
        let result = probe_in(&root, |dir, original, updated| {
            disk::rename(&path, &old).unwrap();
            disk::create_dir(&path).unwrap();
            disk::write(path.join(SAMPLE), "keep").unwrap();
            exercise(dir, original, updated)
        });
        assert_eq!(result, OutputProbe::failed(ProbeStep::Identity));
        assert_eq!(disk::read_dir(old).unwrap().count(), 0);
        assert_eq!(disk::read(path.join(SAMPLE)).unwrap(), b"keep");
    }
}
