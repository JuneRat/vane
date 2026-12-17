#![allow(clippy::unwrap_used, clippy::expect_used)]
//! dirfd filesystem primitives (architecture.md §6.5) against a real
//! temporary directory. Test-only crate: helpers may `unwrap()`.

use std::{fs, os::unix::fs::symlink, path::Path, time::Duration};

use vane_library_adapter::fsops::{
    self, EntryKind, ReadOutcome, RootDir, is_already_exists, is_symlink_loop, is_unsupported,
};

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
}

fn mtime(path: &Path) -> Duration {
    fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
}

#[test]
fn noreplace_rename_refuses_to_clobber_and_replace_rename_replaces() {
    let t = temp();
    let root = RootDir::open(t.path().to_str().unwrap()).unwrap();
    let dir = root.file();
    write(&t.path().join("a"), b"A");
    write(&t.path().join("b"), b"B");
    let err = fsops::rename_noreplace(dir, "a", "b").unwrap_err();
    assert!(is_already_exists(&err), "{err}");
    assert_eq!(
        fs::read(t.path().join("a")).unwrap(),
        b"A",
        "source untouched"
    );
    assert_eq!(
        fs::read(t.path().join("b")).unwrap(),
        b"B",
        "target untouched"
    );
    fsops::rename_replace(dir, "a", "b").unwrap();
    assert!(!t.path().join("a").exists());
    assert_eq!(fs::read(t.path().join("b")).unwrap(), b"A");
    // Cross-directory move.
    fs::create_dir(t.path().join("sub")).unwrap();
    write(&t.path().join("b"), b"B2");
    let sub = fsops::open_dir_at(dir, "sub", false).unwrap();
    fsops::rename_noreplace_between(dir, "b", &sub, "c").unwrap();
    assert!(!t.path().join("b").exists() && t.path().join("sub/c").exists());
}

#[test]
fn dirfd_walk_refuses_symlinked_directories_and_files() {
    let t = temp();
    let outside = temp();
    write(&outside.path().join("secret"), b"secret");
    fs::create_dir(t.path().join("sub")).unwrap();
    symlink(outside.path(), t.path().join("sub/link")).unwrap();
    symlink(outside.path().join("secret"), t.path().join("sub/file")).unwrap();
    let root = RootDir::open(t.path().to_str().unwrap()).unwrap();

    // Opening the symlinked directory (even with create=true) fails; nothing
    // is ever created outside the root.
    let err = fsops::open_dir_below(root.file(), &["sub", "link"], true).unwrap_err();
    // Linux answers ELOOP, macOS ENOTDIR for O_DIRECTORY|O_NOFOLLOW on a symlink.
    assert!(is_symlink_loop(&err) || fsops::is_not_dir(&err), "{err}");
    let err = fsops::open_dir_below(root.file(), &["sub", "link", "new"], true).unwrap_err();
    assert!(is_symlink_loop(&err) || fsops::is_not_dir(&err), "{err}");
    assert!(!outside.path().join("new").exists());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);

    // A symlink where a regular file is expected is reported, never followed.
    let sub = fsops::open_dir_below(root.file(), &["sub"], false).unwrap();
    assert_eq!(
        fsops::entry_kind(&sub, "file").unwrap(),
        Some(EntryKind::Symlink)
    );
    assert_eq!(
        fsops::read_regular(&sub, "file", 1024).unwrap(),
        ReadOutcome::NotRegular(EntryKind::Symlink)
    );
    assert_eq!(
        fsops::read_regular(&sub, "link", 1024).unwrap(),
        ReadOutcome::NotRegular(EntryKind::Symlink)
    );
    assert_eq!(
        fsops::read_regular(&sub, "nope", 1024).unwrap(),
        ReadOutcome::Absent
    );
    // A directory in place of a file is "not regular" too.
    assert_eq!(
        fsops::read_regular(root.file(), "sub", 1024).unwrap(),
        ReadOutcome::NotRegular(EntryKind::Directory)
    );
    // Writing a temp file and renaming onto a symlink entry: NOREPLACE refuses.
    write(&t.path().join("sub/plain"), b"plain");
    let (tmp, tmp_name) = fsops::create_temp(&sub).unwrap();
    fsops::write_all(&tmp, b"x", false).unwrap();
    drop(tmp);
    assert!(is_already_exists(
        &fsops::rename_noreplace(&sub, &tmp_name, "file").unwrap_err()
    ));
    fsops::unlink_file(&sub, &tmp_name).unwrap();
    assert_eq!(fs::read(outside.path().join("secret")).unwrap(), b"secret");
}

#[test]
fn size_capped_reads_and_too_large_detection() {
    let t = temp();
    let root = RootDir::open(t.path().to_str().unwrap()).unwrap();
    write(&t.path().join("big"), b"0123456789");
    assert_eq!(
        fsops::read_regular(root.file(), "big", 5).unwrap(),
        ReadOutcome::TooLarge(10)
    );
    assert_eq!(
        fsops::read_regular(root.file(), "big", 10).unwrap(),
        ReadOutcome::Content(b"0123456789".to_vec())
    );
}

#[test]
fn creating_temporary_files_preserves_unrelated_entries() {
    let t = temp();
    let root = RootDir::open(t.path().to_str().unwrap()).unwrap();
    write(&t.path().join(".vane.tmp.abc"), b"");
    write(&t.path().join(".vane.tmp.def"), b"");
    write(&t.path().join("keep.txt"), b"");
    fs::create_dir(t.path().join(".vane.tmp.d")).unwrap();
    symlink(t.path().join("keep.txt"), t.path().join(".vane.tmp.lnk")).unwrap();
    // Temp names carry the prefix and never collide with a second draw.
    let (a, an) = fsops::create_temp(root.file()).unwrap();
    let (b, bn) = fsops::create_temp(root.file()).unwrap();
    assert!(an.starts_with(".vane.tmp.") && bn.starts_with(".vane.tmp.") && an != bn);
    let mut names: Vec<String> = fsops::list_entries(root.file())
        .unwrap()
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| n != &an && n != &bn)
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            ".vane.tmp.abc",
            ".vane.tmp.d",
            ".vane.tmp.def",
            ".vane.tmp.lnk",
            "keep.txt"
        ]
    );
    drop((a, b));
}

#[test]
fn empty_directory_removal_is_never_recursive() {
    let t = temp();
    let root = RootDir::open(t.path().to_str().unwrap()).unwrap();
    fs::create_dir(t.path().join("empty")).unwrap();
    fs::create_dir(t.path().join("full")).unwrap();
    write(&t.path().join("full/x"), b"");
    assert!(fsops::remove_dir_if_empty(root.file(), "empty").unwrap());
    assert!(!t.path().join("empty").exists());
    assert!(
        !fsops::remove_dir_if_empty(root.file(), "full").unwrap(),
        "non-empty stays"
    );
    assert!(t.path().join("full/x").exists());
    assert!(
        fsops::remove_dir_if_empty(root.file(), "missing").unwrap(),
        "absent is fine"
    );
    write(&t.path().join("file"), b"");
    assert!(
        !fsops::remove_dir_if_empty(root.file(), "file").unwrap(),
        "a file is not a dir"
    );
    assert!(!fsops::remove_dir_if_empty(root.file(), "full/x").unwrap());
}

#[test]
fn open_dir_creates_missing_directories_and_keeps_existing() {
    let t = temp();
    let root = RootDir::open(t.path().to_str().unwrap()).unwrap();
    let deep = fsops::open_dir_below(root.file(), &["a", "b", "c"], true).unwrap();
    write(&t.path().join("a/b/c/leaf"), b"leaf");
    let again = fsops::open_dir_below(root.file(), &["a", "b", "c"], true).unwrap();
    assert!(
        fsops::entry_kind(&again, "leaf").unwrap().is_some(),
        "existing directory is reused"
    );
    drop(deep);
    let err = fsops::open_dir_below(root.file(), &["a", "b", "c", "leaf"], false).unwrap_err();
    assert!(fsops::is_not_dir(&err), "{err}");
    assert!(!root.path().is_empty());
}

#[test]
fn unsupported_rename_errors_are_recognisable() {
    let e = std::io::Error::from_raw_os_error(libc_enosys());
    assert!(is_unsupported(&e));
    assert!(
        !is_unsupported(&std::io::Error::from_raw_os_error(17)),
        "EEXIST is not 'unsupported'"
    );
    assert!(!is_already_exists(&std::io::Error::other("x")));
}

#[cfg(target_os = "linux")]
fn libc_enosys() -> i32 {
    38
}
#[cfg(not(target_os = "linux"))]
fn libc_enosys() -> i32 {
    78 // macOS ENOSYS
}

#[test]
fn mtime_is_preserved_when_nothing_is_written() {
    let t = temp();
    let root = RootDir::open(t.path().to_str().unwrap()).unwrap();
    write(&t.path().join("a"), b"a");
    let before = mtime(&t.path().join("a"));
    std::thread::sleep(Duration::from_millis(20));
    // Reading never touches the file.
    assert_eq!(
        fsops::read_regular(root.file(), "a", 10).unwrap(),
        ReadOutcome::Content(b"a".to_vec())
    );
    assert_eq!(mtime(&t.path().join("a")), before);
}

#[test]
fn regular_read_rejects_fifo_without_waiting_for_a_writer() {
    let dir = temp();
    let root = RootDir::open(dir.path().to_str().unwrap()).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(dir.path().join("pipe"))
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        fsops::read_regular(root.file(), "pipe", 8192).unwrap(),
        ReadOutcome::NotRegular(EntryKind::Other)
    );
}
