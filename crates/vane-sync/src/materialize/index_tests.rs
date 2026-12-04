use super::*;
use vane_core::{
    enums::DriverKind,
    ids::{AccountId, TaskId},
};

fn row(id: usize, pk: &str, sha: u8, size: u64) -> DomainFile {
    DomainFile::begin_write(
        TaskId::generate(),
        AccountId::generate(),
        DriverKind::Open115,
        FileId::new(&id.to_string()).unwrap(),
        Some(PlayKey::new(pk).unwrap()),
        FileCategory::Video,
        &format!("{id}.mkv"),
        &format!("{id}.strm"),
        size,
        Some(Sha1Hex::new(&format!("{sha:040x}")).unwrap()),
        None,
        OffsetDateTime::now_utc(),
    )
    .unwrap()
}

fn item(pk: &str, sha: u8, size: i64) -> SyncRunItemRow {
    SyncRunItemRow {
        file_id: "new".into(),
        play_key: Some(pk.into()),
        file_category: "VIDEO".into(),
        remote_rel_path: "new.mkv".into(),
        size_bytes: size,
        sha1: Some(format!("{sha:040x}")),
        remote_mtime: None,
    }
}

fn reference<'a>(
    rows: &'a [DomainFile],
    item: &SyncRunItemRow,
    staged: &HashSet<&str>,
) -> Option<&'a DomainFile> {
    let unique = |hits: Vec<&'a DomainFile>| if hits.len() == 1 { Some(hits[0]) } else { None };
    let vanished = || {
        rows.iter()
            .filter(|r| !staged.contains(r.file_id().as_str()))
    };
    if let Some(pk) = &item.play_key
        && let Some(row) = unique(
            vanished()
                .filter(|r| r.play_key().is_some_and(|v| v.as_str() == pk))
                .collect(),
        )
    {
        return Some(row);
    }
    item.sha1.as_deref().and_then(|sha| {
        unique(
            vanished()
                .filter(|r| {
                    r.sha1().is_some_and(|v| v.as_str() == sha) && r.size_bytes() == item_size(item)
                })
                .collect(),
        )
    })
}

#[test]
fn index_preserves_ambiguity_fallback_and_copy_semantics() {
    let live = vec![
        row(1, "same", 1, 100),
        row(2, "same", 2, 100),
        row(3, "unique", 2, 100),
        row(4, "different", 2, 200),
    ];
    for staged in [
        HashSet::new(),
        HashSet::from(["1"]),
        HashSet::from(["1", "2", "3", "4"]),
    ] {
        let index = LiveIndex::new(&live, &staged, true);
        for pk in ["same", "unique", "different", "absent"] {
            for sha in 1..=3 {
                for size in [100, 200, 300] {
                    let item = item(pk, sha, size);
                    assert_eq!(
                        index.move_candidate(&item).map(DomainFile::id),
                        reference(&live, &item, &staged).map(DomainFile::id)
                    );
                }
            }
        }
        for r in &live {
            assert_eq!(index.by_id.get(r.file_id().as_str()).unwrap().id(), r.id());
        }
        let partial = LiveIndex::new(&live, &staged, false);
        assert!(partial.move_candidate(&item("unique", 1, 100)).is_none());
    }
}

/// Manual synthetic measurement; no wall-time assertion on shared CI hosts.
/// Measures matching only, not SQL, filesystem work, or provider traffic.
#[test]
#[ignore]
fn matching_index_synthetic_measurement() {
    use std::{hint::black_box, time::Instant};
    for count in [10_000, 100_000] {
        let rows: Vec<_> = (0..count)
            .map(|i| row(i, &format!("key{i}"), (i % 255) as u8, i as u64))
            .collect();
        let staged: HashSet<_> = rows.iter().map(|r| r.file_id().as_str()).collect();
        let start = Instant::now();
        let index = LiveIndex::new(&rows, &staged, true);
        let build = start.elapsed();
        let start = Instant::now();
        for row in &rows {
            black_box(index.by_id.get(black_box(row.file_id().as_str())));
        }
        let lookup = start.elapsed();
        let start = Instant::now();
        // Identical evenly distributed 1,000 lookups give a bounded baseline.
        for row in rows.iter().step_by(count / 1000) {
            black_box(
                rows.iter()
                    .find(|r| r.file_id() == black_box(row.file_id())),
            );
        }
        eprintln!(
            "rows={count} index_build={build:?} indexed_all={lookup:?} linear_1000={:?}",
            start.elapsed()
        );
    }
}
