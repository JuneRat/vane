use super::*;
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::{get, post},
};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Default)]
pub struct Calls {
    pub flat: AtomicU64,
    pub lists: AtomicU64,
    pub links: AtomicU64,
    pub permissions: AtomicU64,
    pub probes: AtomicU64,
    pub refreshes: AtomicU64,
    pub refresh_revision: AtomicU64,
}
impl Calls {
    pub fn snapshot(&self) -> Value {
        json!({"flat": self.flat.load(Ordering::Relaxed), "lists":self.lists.load(Ordering::Relaxed),"links":self.links.load(Ordering::Relaxed),
            "permissions":self.permissions.load(Ordering::Relaxed),"probes":self.probes.load(Ordering::Relaxed),"refreshes":self.refreshes.load(Ordering::Relaxed)})
    }
}
#[derive(Clone)]
pub struct MockState {
    pub data: Arc<dataset::Dataset>,
    pub calls: Arc<Calls>,
    pub delay: Duration,
}
pub fn router(state: MockState) -> Router {
    Router::new()
        .route("/open/ufile/files", get(files))
        .route("/open/ufile/downurl", post(downurl))
        .route(
            "/emby/Sessions",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                Json(json!([{"DeviceId": q.get("DeviceId"), "UserId": "client"}]))
            }),
        )
        .route(
            "/emby/Users/client",
            get(|| async {
                Json(
                    json!({"Id":"client","Policy":{"IsDisabled":false,"EnableMediaPlayback":true}}),
                )
            }),
        )
        .route("/emby/Items", get(items))
        .route("/emby/Items/{id}/PlaybackInfo", post(probe))
        .route("/emby/Items/lib/Refresh", post(refresh))
        .with_state(state)
}
async fn files(
    State(s): State<MockState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    s.calls.lists.fetch_add(1, Ordering::Relaxed);
    tokio::time::sleep(s.delay).await;
    let cid = q.get("cid").map(String::as_str).unwrap_or("0");
    let offset = q
        .get("offset")
        .and_then(|x| x.parse::<usize>().ok())
        .unwrap_or(0);
    let limit = q
        .get("limit")
        .and_then(|x| x.parse::<usize>().ok())
        .unwrap_or(1000)
        .min(1000);
    if cid == "9"
        && limit > 1
        && q.get("show_dir").is_some_and(|v| v == "0")
        && q.get("cur").is_some_and(|v| v == "0")
    {
        s.calls.flat.fetch_add(1, Ordering::Relaxed);
        // The static fixture has no arrivals since the stored watermark.
        let end = (offset + limit).min(s.data.videos);
        let entries: Vec<_> = (offset..end).map(|i| s.data.entry(i, 0)).collect();
        return Json(
            json!({"state":true,"code":0,"count":s.data.videos,"path":[{"cid":"0","name":""},{"cid":"9","name":"Library"}],"data":entries}),
        );
    }
    let (chain, total, entries) = match cid {
        "10" | "20" => {
            let name = if cid == "10" { "Inbox" } else { "Archive" };
            let entries = if cid == "10" {
                (offset..(offset+limit).min(1000)).map(|i|json!({"fid":(8_000_000+i).to_string(),"pid":"10","fn":format!("ABP-{i:06}-ch.mkv"),"fc":"1","aid":"1","fta":"1","fs":"4294967296","pc":format!("inbox{i}")})).collect()
            } else {
                vec![]
            };
            (
                vec![json!({"cid":"0","name":""}), json!({"cid":cid,"name":name})],
                if cid == "10" { 1000 } else { 0 },
                entries,
            )
        }
        "9" => {
            let roots: Vec<_> = (0..s.data.paths.len())
                .filter(|i| !(3..34).contains(i))
                .collect();
            let entries=roots.iter().skip(offset).take(limit).map(|&i|json!({"fid":(100+i).to_string(),"pid":"9","fn":s.data.paths[i],"fc":"0","aid":"1"})).collect();
            (
                vec![
                    json!({"cid":"0","name":""}),
                    json!({"cid":"9","name":"Library"}),
                ],
                roots.len(),
                entries,
            )
        }
        _ => {
            let dir = cid.parse::<usize>().unwrap().checked_sub(100).unwrap();
            let members = &s.data.members[dir];
            let child = usize::from((2..33).contains(&dir));
            let total = members.len() * 3 + child;
            let mut entries: Vec<Value> = (offset..(offset + limit).min(total))
                .map(|j| if child == 1 && j == 0 {
                    json!({"fid":(101+dir).to_string(),"pid":cid,"fn":format!("deep-{}",dir-1),"fc":"0","aid":"1"})
                } else { let j=j-child; s.data.entry(members[j / 3], j % 3) })
                .collect();
            if dir == 34 && offset == 0 && !entries.is_empty() {
                let revision = s.calls.refresh_revision.load(Ordering::Relaxed);
                entries[0]["upt"] = json!((1_700_000_000 + revision).to_string());
            }
            (s.data.chain(dir), total, entries)
        }
    };
    Json(json!({"state":true,"code":0,"count":total,"path":chain,"data":entries}))
}
async fn downurl(
    State(s): State<MockState>,
    axum::extract::Form(q): axum::extract::Form<HashMap<String, String>>,
) -> Json<Value> {
    s.calls.links.fetch_add(1, Ordering::Relaxed);
    tokio::time::sleep(s.delay).await;
    let key = &q["pick_code"];
    let expires = time::OffsetDateTime::now_utc().unix_timestamp() + 7200;
    Json(
        json!({"state":true,"code":0,"data":{"fixture":{"file_name":"Movie.mkv","file_size":"20971520","url":{"url":format!("https://cdn.example/{key}.mkv?t={expires}")}}}}),
    )
}
fn item(s: &MockState, i: usize) -> Value {
    json!({"Id":i.to_string(),"Path":s.data.local_root.join(s.data.local(i,0)),
        "MediaSources":[{"Id":format!("source-{i}"),"Path":format!("http://vane.lan:19798/p/115/42/{}.mkv",dataset::Dataset::key(i,0)),"MediaStreams":[]}]})
}
async fn items(
    State(s): State<MockState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    s.calls.permissions.fetch_add(1, Ordering::Relaxed);
    tokio::time::sleep(s.delay).await;
    if let Some(ids) = q.get("Ids") {
        let i = ids.parse::<usize>().unwrap();
        return Json(json!({"TotalRecordCount":1,"Items":[item(&s,i)]}));
    }
    let i = q
        .get("StartIndex")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let entries = if i < 100 {
        vec![item(&s, s.data.videos - 1 - i)]
    } else {
        vec![]
    };
    Json(json!({"TotalRecordCount":100,"Items":entries}))
}
async fn probe(State(s): State<MockState>) -> Json<Value> {
    s.calls.probes.fetch_add(1, Ordering::Relaxed);
    tokio::time::sleep(s.delay).await;
    Json(json!({"MediaSources":[]}))
}
async fn refresh(State(s): State<MockState>) -> StatusCode {
    s.calls.refreshes.fetch_add(1, Ordering::Relaxed);
    tokio::time::sleep(s.delay).await;
    StatusCode::NO_CONTENT
}

#[tokio::test]
async fn root_ancestry_does_not_count_as_incremental_work() {
    let s = MockState {
        data: Arc::new(dataset::Dataset::new(1000, PathBuf::from("/library"))),
        calls: Arc::default(),
        delay: Duration::ZERO,
    };
    for (limit, count) in [("1", 0), ("100", 1)] {
        let query = [
            ("cid", "9"),
            ("cur", "0"),
            ("show_dir", "0"),
            ("limit", limit),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let Json(body) = files(State(s.clone()), Query(query)).await;
        assert_eq!(body["path"][1]["cid"], "9");
        assert_eq!(s.calls.flat.load(Ordering::Relaxed), count);
    }
}
