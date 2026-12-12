//! Shared account access, credential lifecycle, resource admission and identity observation.
pub mod account;
pub mod credentials;
pub mod driver;
pub mod enums;
pub mod model;
pub mod quota;
pub mod quota_config;
pub mod recovery_authorization;
pub mod recovery_journal;
pub mod token;
pub mod traffic;
pub mod upstream;
use std::collections::HashSet;
use vane_core::{ids::FileId, path::validate_relative_path};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("cloud access temporarily unavailable")]
    Unavailable,
    #[error("directory not found")]
    NotFound,
    #[error("directory observation incomplete or ambiguous")]
    Incomplete,
    #[error("directory identity or location changed")]
    Changed,
    #[error("directory observation budget exhausted")]
    Budget,
}
#[derive(Clone, Debug)]
pub struct Node {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub parent_id: String,
    pub name: String,
    pub directory: bool,
}
pub struct Page {
    pub entries: Vec<Entry>,
    pub next: Option<u64>,
    pub total: Option<u64>,
}
/// Bounded path lookup pages; callers still observe every parent entry.
/// Single-directory reconciliation has its own smaller page and slice budget.
pub const PATH_PAGE_SIZE: u64 = 1000;
#[async_trait::async_trait]
pub trait DirectoryReader: Send + Sync {
    async fn ancestors(&self, id: &str) -> Result<Vec<Node>, Error>;
    async fn list(&self, id: &str, offset: u64) -> Result<Page, Error>;
}
fn valid_id(id: &str) -> bool {
    FileId::new(id).is_ok() && (id == "0" || !id.starts_with('0'))
}
/// Validate the entire absolute ancestry, including the configured root identity.
pub async fn verify(
    reader: &dyn DirectoryReader,
    root_id: &str,
    root_path: &str,
    id: &str,
    relative: &str,
) -> Result<(), Error> {
    let nodes = reader.ancestors(id).await?;
    if nodes.is_empty()
        || nodes.len() > 128
        || nodes[0].id != "0"
        || nodes.last().is_none_or(|n| n.id != id)
    {
        return Err(Error::Incomplete);
    }
    let mut seen = HashSet::new();
    let mut path = String::new();
    let mut root_found = false;
    for (index, node) in nodes.iter().enumerate() {
        if !valid_id(&node.id) || !seen.insert(&node.id) {
            return Err(Error::Incomplete);
        }
        if index > 0 {
            if node.name.contains(['/', '\\'])
                || node.name.chars().any(char::is_control)
                || validate_relative_path(&node.name).is_err()
            {
                return Err(Error::Incomplete);
            }
            path.push('/');
            path.push_str(&node.name);
        }
        let absolute = if path.is_empty() { "/" } else { &path };
        root_found |= node.id == root_id && absolute == root_path;
    }
    let expected = if relative.is_empty() {
        root_path.to_owned()
    } else {
        format!("{}/{relative}", root_path.trim_end_matches('/'))
    };
    let absolute = if path.is_empty() { "/" } else { &path };
    if !root_found || absolute != expected {
        return Err(Error::Changed);
    }
    Ok(())
}
/// Observe all pages of each parent so ambiguous names or truncated results fail closed.
pub async fn locate(
    reader: &dyn DirectoryReader,
    root_id: &str,
    root_path: &str,
    relative: &str,
) -> Result<String, Error> {
    validate_relative_path(relative).map_err(|_| Error::Changed)?;
    verify(reader, root_id, root_path, root_id, "").await?;
    let mut current = root_id.to_owned();
    let mut pages = 0;
    for name in relative.split('/') {
        let mut offset = 0;
        let mut total = None;
        let mut ids = HashSet::new();
        let mut found = None;
        loop {
            pages += 1;
            if pages > 256 {
                return Err(Error::Budget);
            }
            let page = reader.list(&current, offset).await?;
            let count = page.total.ok_or(Error::Incomplete)?;
            if count > 50_000 {
                return Err(Error::Budget);
            }
            if page.entries.len() as u64 > PATH_PAGE_SIZE || total.is_some_and(|old| old != count) {
                return Err(Error::Incomplete);
            }
            total = Some(count);
            let next = offset + page.entries.len() as u64;
            for entry in page.entries {
                if entry.parent_id != current
                    || entry.id == current
                    || !valid_id(&entry.id)
                    || !ids.insert(entry.id.clone())
                {
                    return Err(Error::Incomplete);
                }
                if entry.directory && entry.name == name && found.replace(entry.id).is_some() {
                    return Err(Error::Incomplete);
                }
            }
            match page.next {
                Some(n) if n == next && n > offset && n < count => offset = n,
                None if next == count => break,
                _ => return Err(Error::Incomplete),
            }
        }
        current = found.ok_or(Error::NotFound)?;
    }
    verify(reader, root_id, root_path, &current, relative).await?;
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    struct Reader {
        duplicate: bool,
        truncated: bool,
        moved: bool,
    }
    #[async_trait::async_trait]
    impl DirectoryReader for Reader {
        async fn ancestors(&self, id: &str) -> Result<Vec<Node>, Error> {
            let mut nodes = vec![Node {
                id: "0".into(),
                name: String::new(),
            }];
            if id != "0" {
                nodes.push(Node {
                    id: id.into(),
                    name: if self.moved { "replacement" } else { "Movie" }.into(),
                });
            }
            Ok(nodes)
        }
        async fn list(&self, id: &str, _: u64) -> Result<Page, Error> {
            let mut entries = vec![Entry {
                id: "20".into(),
                parent_id: id.into(),
                name: "Movie".into(),
                directory: true,
            }];
            if self.duplicate {
                entries.push(Entry {
                    id: "21".into(),
                    parent_id: id.into(),
                    name: "Movie".into(),
                    directory: true,
                });
            }
            Ok(Page {
                total: Some(entries.len() as u64 + u64::from(self.truncated)),
                entries,
                next: None,
            })
        }
    }
    #[tokio::test]
    async fn identity_requires_complete_unique_observation_and_live_ancestry() {
        assert_eq!(
            locate(
                &Reader {
                    duplicate: false,
                    truncated: false,
                    moved: false
                },
                "0",
                "/",
                "Movie"
            )
            .await,
            Ok("20".into())
        );
        assert_eq!(
            locate(
                &Reader {
                    duplicate: true,
                    truncated: false,
                    moved: false
                },
                "0",
                "/",
                "Movie"
            )
            .await,
            Err(Error::Incomplete)
        );
        assert_eq!(
            locate(
                &Reader {
                    duplicate: false,
                    truncated: true,
                    moved: false
                },
                "0",
                "/",
                "Movie"
            )
            .await,
            Err(Error::Incomplete)
        );
        assert_eq!(
            locate(
                &Reader {
                    duplicate: false,
                    truncated: false,
                    moved: true
                },
                "0",
                "/",
                "Movie"
            )
            .await,
            Err(Error::Changed)
        );
    }

    struct WideReader {
        count: usize,
        page_size: usize,
        duplicate: bool,
        offsets: Mutex<Vec<u64>>,
    }
    #[async_trait::async_trait]
    impl DirectoryReader for WideReader {
        async fn ancestors(&self, id: &str) -> Result<Vec<Node>, Error> {
            Reader {
                duplicate: false,
                truncated: false,
                moved: false,
            }
            .ancestors(id)
            .await
        }
        async fn list(&self, id: &str, offset: u64) -> Result<Page, Error> {
            self.offsets.lock().unwrap().push(offset);
            let start = usize::try_from(offset).unwrap();
            let end = (start + self.page_size).min(self.count);
            Ok(Page {
                entries: (start..end)
                    .map(|i| Entry {
                        id: (20 + i).to_string(),
                        parent_id: id.into(),
                        directory: true,
                        name: if i == 0 || (self.duplicate && i + 1 == self.count) {
                            "Movie".into()
                        } else {
                            format!("Other-{i}")
                        },
                    })
                    .collect(),
                next: (end < self.count).then_some(end as u64),
                total: Some(self.count as u64),
            })
        }
    }
    #[tokio::test]
    async fn wide_parent_lookup_reads_all_pages_and_rejects_a_late_duplicate() {
        for duplicate in [false, true] {
            let reader = WideReader {
                count: 10_000,
                page_size: 1000,
                duplicate,
                offsets: Mutex::default(),
            };
            assert_eq!(
                locate(&reader, "0", "/", "Movie").await,
                if duplicate {
                    Err(Error::Incomplete)
                } else {
                    Ok("20".into())
                }
            );
            assert_eq!(
                *reader.offsets.lock().unwrap(),
                (0..10).map(|i| i * 1000).collect::<Vec<u64>>()
            );
        }
    }
    #[tokio::test]
    async fn path_lookup_keeps_parent_and_response_size_budgets() {
        for (count, page_size, expected) in [
            (10_000, 1001, Error::Incomplete),
            (50_001, 1000, Error::Budget),
        ] {
            let reader = WideReader {
                count,
                page_size,
                duplicate: false,
                offsets: Mutex::default(),
            };
            assert_eq!(locate(&reader, "0", "/", "Movie").await, Err(expected));
            assert_eq!(*reader.offsets.lock().unwrap(), vec![0]);
        }
    }
}
