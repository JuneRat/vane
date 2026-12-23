use super::*;
use vane_core::{
    enums::DriverKind,
    ids::{FileId, MediaFileId, PlayKey, Sha1Hex},
};
use vane_db::{repos::cloud_dirs, rows::CloudDirRecord};
use vane_library::{
    entity::{MediaFile, MediaFileParams},
    enums::{FileCategory, FileStatus},
};

// SHA-1 of the fixture's single-byte subtitle/NFO content, b"x".
const META_SHA1: &str = "11f6ad8ec52a2984abaafd7c3b516503785c2072";

/// Small deterministic description, never a second in-memory media catalog.
pub struct Dataset {
    pub videos: usize,
    pub paths: Vec<String>,
    pub members: Vec<Vec<usize>>,
    pub local_root: PathBuf,
}
impl Dataset {
    pub fn new(videos: usize, local_root: PathBuf) -> Self {
        assert!((1_000..=100_000).contains(&videos));
        let mut paths = vec!["huge-a".into(), "huge-b".into()];
        for depth in 1..=32 {
            paths.push(
                (0..depth)
                    .map(|i| format!("deep-{i}"))
                    .collect::<Vec<_>>()
                    .join("/"),
            );
        }
        for i in paths.len()..videos / 10 {
            paths.push(format!("wide-{i:05}"));
        }
        let mut members = vec![Vec::new(); paths.len()];
        for i in 0..videos {
            let dir = if i < videos / 5 {
                0
            } else if i < 2 * videos / 5 {
                1
            } else if i < videos / 2 {
                33
            } else {
                34 + (i - videos / 2) % (paths.len() - 34)
            };
            members[dir].push(i);
        }
        Self {
            videos,
            paths,
            members,
            local_root,
        }
    }
    pub fn dir(&self, i: usize) -> usize {
        if i < self.videos / 5 {
            0
        } else if i < 2 * self.videos / 5 {
            1
        } else if i < self.videos / 2 {
            33
        } else {
            34 + (i - self.videos / 2) % (self.paths.len() - 34)
        }
    }
    pub fn remote(&self, i: usize, kind: usize) -> String {
        format!(
            "{}/Movie-{i:06}.{}",
            self.paths[self.dir(i)],
            ["mkv", "srt", "nfo"][kind]
        )
    }
    pub fn local(&self, i: usize, kind: usize) -> String {
        format!(
            "{}/Movie-{i:06}.{}",
            self.paths[self.dir(i)],
            ["strm", "srt", "nfo"][kind]
        )
    }
    pub fn key(i: usize, kind: usize) -> String {
        format!("capacity{}", i * 3 + kind)
    }
    pub fn id(i: usize, kind: usize) -> String {
        (9_007_199_254_740_993_u64 + (i * 3 + kind) as u64).to_string()
    }
    pub fn chain(&self, dir: usize) -> Vec<Value> {
        let mut nodes = vec![
            json!({"cid":"0","name":""}),
            json!({"cid":"9","name":"Library"}),
        ];
        if (2..34).contains(&dir) {
            for depth in 2..=dir {
                nodes
                    .push(json!({"cid":(100+depth).to_string(),"name":format!("deep-{}",depth-2)}));
            }
        } else {
            nodes.push(json!({"cid":(100+dir).to_string(),"name":self.paths[dir]}));
        }
        nodes
    }
    pub fn entry(&self, i: usize, kind: usize) -> Value {
        json!({"fid":Self::id(i,kind),"pid":(100+self.dir(i)).to_string(),"fn":format!("Movie-{i:06}.{}",["mkv","srt","nfo"][kind]),
            "fc":"1","aid":"1","fta":"1","fs":if kind==0 {"20971520"} else {"1"},"pc":Self::key(i,kind),"sha1":if kind==0 {None} else {Some(META_SHA1)},"upt":"1700000000"})
    }
}

pub async fn seed(app: &App, task: TaskId, account: vane_core::ids::AccountId, data: Arc<Dataset>) {
    let dirs: Vec<_> = data
        .paths
        .iter()
        .enumerate()
        .map(|(i, path)| CloudDirRecord {
            dir_id: (100 + i).to_string(),
            parent_dir_id: Some(if (3..34).contains(&i) {
                (99 + i).to_string()
            } else {
                "9".into()
            }),
            remote_rel_path: path.clone(),
            remote_mtime: None,
        })
        .collect();
    cloud_dirs::upsert_many(&app.pool, task, 1, &dirs)
        .await
        .unwrap();
    // Rehydrate every entity through its checked constructor before bulk insertion.
    for start in (0..data.videos).step_by(250) {
        let end = (start + 250).min(data.videos);
        let mut files = Vec::with_capacity((end - start) * 3);
        for i in start..end {
            for kind in 0..3 {
                files.push(
                    MediaFile::rehydrate(MediaFileParams {
                        id: MediaFileId::generate(),
                        task_id: task,
                        account_id: account,
                        driver_kind: DriverKind::Open115,
                        file_id: FileId::new(&Dataset::id(i, kind)).unwrap(),
                        play_key: Some(PlayKey::new(&Dataset::key(i, kind)).unwrap()),
                        category: [
                            FileCategory::Video,
                            FileCategory::Subtitle,
                            FileCategory::Nfo,
                        ][kind],
                        remote_rel_path: data.remote(i, kind),
                        local_rel_path: Some(data.local(i, kind)),
                        pending_target_path: None,
                        size_bytes: if kind == 0 { 20_971_520 } else { 1 },
                        sha1: (kind != 0).then(|| Sha1Hex::new(META_SHA1).unwrap()),
                        remote_mtime: Some(
                            time::OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
                        ),
                        status: FileStatus::Active,
                        row_version: 1,
                        delete_protected: false,
                        last_seen_run_seq: 1,
                        last_seen_at: time::OffsetDateTime::now_utc(),
                    })
                    .unwrap(),
                );
            }
        }
        let mut query = sqlx::QueryBuilder::new(
            "INSERT INTO media_files (id,task_id,account_id,driver_kind,file_id,play_key,file_category,remote_rel_path,local_rel_path,size_bytes,sha1,remote_mtime,status,row_version,last_seen_run_seq,last_seen_at) ",
        );
        query.push_values(&files, |mut b, f| {
            b.push_bind(f.id().as_uuid())
                .push_bind(task.as_uuid())
                .push_bind(account.as_uuid())
                .push_bind(f.driver_kind().as_str())
                .push_bind(f.file_id().as_str())
                .push_bind(f.play_key().unwrap().as_str())
                .push_bind(f.category().as_str())
                .push_bind(f.remote_rel_path())
                .push_bind(f.local_rel_path())
                .push_bind(f.size_bytes() as i64)
                .push_bind(f.sha1().map(Sha1Hex::as_str))
                .push_bind(f.remote_mtime())
                .push_bind(f.status().as_str())
                .push_bind(1_i64)
                .push_bind(1_i64)
                .push_bind(f.last_seen_at());
        });
        query.build().execute(&app.pool).await.unwrap();
        let data = data.clone();
        tokio::task::spawn_blocking(move || {
            for i in start..end {
                for kind in 0..3 {
                    let path = data.local_root.join(data.local(i, kind));
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    let content = if kind == 0 {
                        format!(
                            "http://vane.lan:19798/p/115/42/{}.mkv",
                            Dataset::key(i, kind)
                        )
                    } else {
                        "x".into()
                    };
                    std::fs::write(path, content).unwrap();
                }
            }
        })
        .await
        .unwrap();
    }
    sqlx::query("ANALYZE media_files")
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::query("ANALYZE cloud_dirs")
        .execute(&app.pool)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM media_files")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(count, data.videos as i64 * 3);
}

#[test]
fn geometry_covers_every_video_once_and_keeps_large_external_ids_exact() {
    for videos in [1000, 100_000] {
        let data = Dataset::new(videos, PathBuf::from("/fixture"));
        assert_eq!(data.paths.len(), videos / 10);
        assert_eq!(data.paths[33].split('/').count(), 32);
        assert_eq!(data.members[0].len(), videos / 5);
        assert_eq!(data.members[1].len(), videos / 5);
        let mut seen = std::collections::HashSet::new();
        for (dir, members) in data.members.iter().enumerate() {
            for &i in members {
                assert_eq!(data.dir(i), dir);
                assert!(seen.insert(i));
            }
        }
        assert_eq!(seen.len(), videos);
        assert_eq!(Dataset::id(0, 0), "9007199254740993");
        for kind in 0..3 {
            assert!(FileId::new(&Dataset::id(videos - 1, kind)).is_ok());
        }
    }
}
