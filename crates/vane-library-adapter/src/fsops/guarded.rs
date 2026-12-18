//! Keep displaced objects until their actual contents have been verified.
//! The private directory is on the output filesystem and never swept.
use super::*;

struct Stage<'a> {
    parent: &'a File,
    name: String,
    dir: File,
}

pub(super) fn private_dir(parent: &File) -> io::Result<(String, File)> {
    let name = format!("{TEMP_PREFIX}{:032x}", rand::rng().next_u64());
    fs::mkdirat(parent, &name, Mode::from_bits_retain(0o700))?;
    let dir = open_dir_at(parent, &name, false)?;
    Ok((name, dir))
}

impl<'a> Stage<'a> {
    fn new(parent: &'a File) -> io::Result<Self> {
        let (name, dir) = private_dir(parent)?;
        Ok(Self { parent, name, dir })
    }
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        // Never recursively clean a failed restoration.
        if !matches!(remove_dir_if_empty(self.parent, &self.name), Ok(true)) {
            tracing::warn!(stage = %self.name, "retained staging directory for review");
        }
    }
}

pub(super) fn same_file(dir: &File, name: &str, file: &File) -> io::Result<bool> {
    let current = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let ours = fs::fstat(file)?;
    Ok((current.st_dev, current.st_ino) == (ours.st_dev, ours.st_ino))
}

pub(crate) fn create_checked(dir: &File, name: &str, bytes: &[u8], sync: bool) -> io::Result<()> {
    let stage = Stage::new(dir)?;
    let (tmp, temp_name) = create_temp(&stage.dir)?;
    let result = write_all(&tmp, bytes, sync)
        .and_then(|()| rename_noreplace_between(&stage.dir, &temp_name, dir, name));
    if result.is_err() && same_file(&stage.dir, &temp_name, &tmp).unwrap_or(false) {
        let _ = unlink_file(&stage.dir, &temp_name);
    }
    result
}

pub(crate) fn remove_checked(
    dir: &File,
    name: &str,
    verify: impl FnOnce(&File, &str) -> io::Result<bool>,
) -> io::Result<bool> {
    let stage = Stage::new(dir)?;
    rename_noreplace_between(dir, name, &stage.dir, "original")?;
    let result = verify(&stage.dir, "original");
    if matches!(result, Ok(true)) {
        unlink_file(&stage.dir, "original")?;
    } else {
        rename_noreplace_between(&stage.dir, "original", dir, name)?;
    }
    result
}

pub(crate) fn replace_checked(
    dir: &File,
    name: &str,
    bytes: &[u8],
    sync: bool,
    verify: impl FnOnce(&File, &str) -> io::Result<bool>,
) -> io::Result<bool> {
    let stage = Stage::new(dir)?;
    let (tmp, temp_name) = create_temp(&stage.dir)?;
    if let Err(error) = write_all(&tmp, bytes, sync) {
        let _ = unlink_file(&stage.dir, &temp_name);
        return Err(error);
    }
    if let Err(error) = fs::renameat_with(&stage.dir, &temp_name, dir, name, RenameFlags::EXCHANGE)
    {
        // An ambiguous failure may have displaced the old file. Clean up
        // only if the staged entry is still the file we created.
        if same_file(&stage.dir, &temp_name, &tmp)? {
            let _ = unlink_file(&stage.dir, &temp_name);
        }
        return Err(error.into());
    }
    let result = verify(&stage.dir, &temp_name);
    if !matches!(result, Ok(true)) {
        // Claim the published entry before rollback. Another writer may
        // already have changed it. Never replace that writer's entry.
        rename_noreplace_between(dir, name, &stage.dir, "published")?;
        if !same_file(&stage.dir, "published", &tmp)?
            || !matches!(read_regular(&stage.dir,"published",bytes.len() as u64)?, ReadOutcome::Content(v) if v == bytes)
        {
            rename_noreplace_between(&stage.dir, "published", dir, name)?;
            return Err(io::Error::other("output changed during rollback"));
        }
        rename_noreplace_between(&stage.dir, &temp_name, dir, name)?;
        unlink_file(&stage.dir, "published")?;
    } else {
        unlink_file(&stage.dir, &temp_name)?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs as disk;

    #[test]
    fn displaced_foreign_bytes_survive_update_and_delete() {
        let t = tempfile::tempdir().unwrap();
        let dir = File::open(t.path()).unwrap();
        let path = t.path().join("item");
        let verify = |d: &File, n: &str| {
            Ok(matches!(read_regular(d,n,32)?, ReadOutcome::Content(v) if v == b"owned"))
        };
        disk::write(&path, b"owned").unwrap();
        assert!(verify(&dir, "item").unwrap());
        disk::write(&path, b"external").unwrap();
        assert!(!replace_checked(&dir, "item", b"new", false, verify).unwrap());
        assert_eq!(disk::read(&path).unwrap(), b"external");
        assert!(!remove_checked(&dir, "item", verify).unwrap());
        assert_eq!(disk::read(&path).unwrap(), b"external");
        assert_eq!(disk::read_dir(t.path()).unwrap().count(), 1);
    }

    #[test]
    fn conflicting_rollback_keeps_both_foreign_versions() {
        let t = tempfile::tempdir().unwrap();
        let dir = File::open(t.path()).unwrap();
        let path = t.path().join("item");
        disk::write(&path, b"first").unwrap();
        let result = replace_checked(&dir, "item", b"new", false, |_, _| {
            disk::write(&path, b"second")?;
            Ok(false)
        });
        assert!(result.is_err());
        assert_eq!(disk::read(&path).unwrap(), b"second");
        let stage = disk::read_dir(t.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.is_dir())
            .unwrap();
        let retained = disk::read_dir(stage)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(disk::read(retained).unwrap(), b"first");
    }
}
