//! Coverage evidence describes a bounded observation, never an atomic cloud snapshot.
use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Subtree,
    Directory,
    Selection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actions {
    Upsert,
    Reconcile,
}

pub const PAGE_SIZE: u64 = 200;
// Up to 250 full data pages and one empty exhaustion probe.
pub const MAX_PAGES: u32 = 251;
pub const MAX_ENTRIES: u64 = 50_000;
pub const SLICE_PAGES: u32 = 4;
pub const SLICE_SECONDS: u64 = 30;
pub const MAX_AGE_SECONDS: i64 = 86_400;
pub const REVISIT_SECONDS: i64 = 21_600;
/// Bound the scheduler's directory selection, including excluded scopes.
pub const ROTATION_CANDIDATES: usize = 32;

/// Restored only through checked construction. Page replay must use the saved
/// offset; cross-page duplicate identities are checked by the durable adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    total: Option<u64>,
    offset: u64,
    pages: u32,
    complete: bool,
}

impl Progress {
    pub fn restore(
        total: Option<u64>,
        offset: u64,
        pages: u32,
        complete: bool,
    ) -> Result<Self, Error> {
        if pages > MAX_PAGES
            || offset > MAX_ENTRIES
            || total.is_some_and(|n| n < offset || n > MAX_ENTRIES)
            || (pages == 0 && (offset != 0 || total.is_some() || complete))
            || (pages > 0 && total.is_none())
            || (complete && total != Some(offset))
            || (!complete && pages == MAX_PAGES)
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            total,
            offset,
            pages,
            complete,
        })
    }

    pub fn fresh() -> Self {
        Self {
            total: None,
            offset: 0,
            pages: 0,
            complete: false,
        }
    }

    pub fn page(self, total: Option<u64>, count: usize, next: Option<u64>) -> Result<Self, Error> {
        let total = total.ok_or(Error::Invalid)?;
        let offset = self
            .offset
            .checked_add(count as u64)
            .ok_or(Error::Invalid)?;
        if self.complete
            || self.pages >= MAX_PAGES
            || count as u64 > PAGE_SIZE
            || self.total.is_some_and(|old| old != total)
            || total > MAX_ENTRIES
            || match next {
                Some(n) => n != offset || n <= self.offset || n > total,
                None => offset != total,
            }
        {
            return Err(Error::Invalid);
        }
        Self::restore(Some(total), offset, self.pages + 1, next.is_none())
    }
    pub fn total(self) -> Option<u64> {
        self.total
    }
    pub fn offset(self) -> u64 {
        self.offset
    }
    pub fn pages(self) -> u32 {
        self.pages
    }
    pub fn complete(self) -> bool {
        self.complete
    }
}

pub fn contains(scope: Scope, directory: &str, path: &str) -> bool {
    match scope {
        Scope::Selection => false, // A selection is not continuous coverage of any path.
        Scope::Directory => path.rsplit_once('/').map_or("", |(parent, _)| parent) == directory,
        Scope::Subtree => {
            directory.is_empty()
                || path
                    .strip_prefix(directory)
                    .is_some_and(|tail| tail.starts_with('/'))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn complete_pages_are_coverage_and_replays_cannot_extend_them() {
        let first = Progress::fresh().page(Some(201), 200, Some(200)).unwrap();
        assert!(first.page(Some(202), 1, None).is_err());
        assert!(first.page(Some(201), 0, Some(200)).is_err());
        let complete = first.page(Some(201), 1, None).unwrap();
        assert!(complete.complete());
        assert!(complete.page(Some(201), 0, None).is_err());
        assert!(Progress::fresh().page(None, 0, None).is_err());
        assert!(Progress::fresh().page(Some(1), 0, None).is_err());
        assert!(Progress::fresh().page(Some(201), 201, None).is_err());
        assert!(Progress::fresh().page(Some(0), 0, None).unwrap().complete());
    }
    #[test]
    fn scopes_do_not_expand_into_neighbours_or_descendants() {
        assert!(contains(Scope::Directory, "", "video.mkv"));
        assert!(!contains(Scope::Directory, "", "a/video.mkv"));
        assert!(contains(Scope::Directory, "a", "a/video.mkv"));
        assert!(!contains(Scope::Directory, "a", "ab/video.mkv"));
        assert!(!contains(Scope::Directory, "a", "a/b/video.mkv"));
        assert!(contains(Scope::Subtree, "a", "a/b/video.mkv"));
    }
    #[test]
    fn full_final_pages_require_an_exhaustion_probe_after_restore() {
        for total in [200, 400, MAX_ENTRIES] {
            let mut progress = Progress::fresh();
            while progress.offset() < total {
                progress = progress
                    .page(Some(total), 200, Some(progress.offset() + 200))
                    .unwrap();
            }
            assert!(!progress.complete());
            let restored =
                Progress::restore(progress.total(), progress.offset(), progress.pages(), false)
                    .unwrap();
            assert!(restored.page(Some(total + 1), 0, None).is_err());
            assert!(restored.page(Some(total), 1, None).is_err());
            let done = restored.page(Some(total), 0, None).unwrap();
            assert!(done.complete());
            assert_eq!(done.offset(), total);
            assert!(done.pages() <= MAX_PAGES);
        }
        assert!(
            Progress::fresh()
                .page(Some(MAX_ENTRIES + 1), 200, Some(200))
                .is_err()
        );
    }
}
