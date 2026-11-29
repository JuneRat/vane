//! Stateless `/open/ufile/*` and `/open/user/info` calls.

use std::collections::HashMap;

use time::OffsetDateTime;
use vane_core::{
    credentials::Credentials,
    ids::{FileId, PlayKey, Sha1Hex},
};

use super::{
    error,
    http::HttpClient,
    model::{DownUrlItem, ListResponse, SearchResponse, UserInfoData},
};
use crate::{DownloadLink, DriverError, FileEntry, ListPage, UserInfo};

/// List one page of `dir_id`. Ordering is pinned (`user_utime desc`, custom
/// order, dirs first) so offset pagination is stable across checkpoints
/// (architecture.md §5.1: otherwise the netdisk applies a "remembered" sort).
pub async fn list_dir(
    http: &HttpClient,
    creds: &Credentials,
    dir_id: &FileId,
    offset: u64,
    limit: u64,
) -> Result<ListPage, DriverError> {
    let rb = http
        .api_get(creds.access_token(), "/open/ufile/files")
        .query(&[
            ("cid", dir_id.as_str().to_owned()),
            ("offset", offset.to_string()),
            ("limit", limit.to_string()),
            ("show_dir", "1".to_owned()),
            ("fc_mix", "0".to_owned()),
            ("custom_order", "2".to_owned()),
            ("o", "user_utime".to_owned()),
            ("asc", "0".to_owned()),
            ("record_open_time", "0".to_owned()),
        ])
        .header("User-Agent", "vane-open115");
    let (status, _, body) = http.send(rb).await?;
    error::check(status, &body)?;
    let resp: ListResponse =
        serde_json::from_slice(&body).map_err(|e| DriverError::Protocol(format!("files: {e}")))?;
    let page_len = resp.data.len() as u64;
    let entries: Vec<FileEntry> = resp
        .data
        .into_iter()
        .filter_map(|r| r.into_entry())
        .collect();
    // The listing is exhausted when the page is short; never trust `count`.
    let next_offset = (page_len >= limit).then_some(offset + page_len);
    Ok(ListPage {
        entries,
        next_offset,
        total_count: resp.count,
    })
}

/// Resolve a download link bound to `user_agent` (POST form `pick_code`).
pub async fn download_url(
    http: &HttpClient,
    creds: &Credentials,
    play_key: &PlayKey,
    user_agent: &str,
) -> Result<DownloadLink, DriverError> {
    let rb = http
        .api_post_form(creds.access_token(), "/open/ufile/downurl")
        .header("User-Agent", user_agent)
        .form(&[("pick_code", play_key.as_str())]);
    let (status, _, body) = http.send(rb).await?;
    error::check(status, &body)?;
    let envelope: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| DriverError::Protocol(format!("downurl: {e}")))?;
    let data: HashMap<String, DownUrlItem> = serde_json::from_value(
        envelope
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    )
    .map_err(|e| DriverError::Protocol(format!("downurl data: {e}")))?;
    let item = data
        .into_values()
        .next()
        .ok_or_else(|| DriverError::Protocol("downurl returned no entry".into()))?;
    if item.url.url.is_empty() {
        return Err(DriverError::Protocol(
            "downurl returned an empty url".into(),
        ));
    }
    let expires_at = expiry_from_url(&item.url.url);
    Ok(DownloadLink {
        url: item.url.url,
        expires_at,
        file_name: item.file_name,
        size_bytes: item.file_size.unwrap_or(0),
    })
}

/// `t` query parameter is the expiry as unix seconds (Wave 0: request time + 7200).
fn expiry_from_url(url: &str) -> Option<OffsetDateTime> {
    let query = url.split_once('?')?.1;
    let t = query.split('&').find_map(|kv| kv.strip_prefix("t="))?;
    let secs: i64 = t.parse().ok()?;
    OffsetDateTime::from_unix_timestamp(secs).ok()
}

/// Content-hash search under `root` (used by the delete re-validation).
pub async fn search_by_sha1(
    http: &HttpClient,
    creds: &Credentials,
    sha1: &Sha1Hex,
    root: &FileId,
    limit: u64,
) -> Result<Vec<FileEntry>, DriverError> {
    let rb = http
        .api_get(creds.access_token(), "/open/ufile/search")
        .query(&[
            ("search_value", sha1.as_str().to_owned()),
            ("cid", root.as_str().to_owned()),
            ("fc", "2".to_owned()),
            ("limit", limit.to_string()),
            ("offset", "0".to_owned()),
        ])
        .header("User-Agent", "vane-open115");
    let (status, _, body) = http.send(rb).await?;
    error::check(status, &body)?;
    let resp: SearchResponse =
        serde_json::from_slice(&body).map_err(|e| DriverError::Protocol(format!("search: {e}")))?;
    Ok(resp
        .data
        .into_iter()
        .filter_map(|r| r.into_entry())
        .collect())
}

/// Identity probe.
pub async fn probe(http: &HttpClient, creds: &Credentials) -> Result<UserInfo, DriverError> {
    let rb = http
        .api_get(creds.access_token(), "/open/user/info")
        .header("User-Agent", "vane-open115");
    let (status, _, body) = http.send(rb).await?;
    error::check(status, &body)?;
    let envelope: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| DriverError::Protocol(format!("user/info: {e}")))?;
    let data: UserInfoData = serde_json::from_value(
        envelope
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    )
    .map_err(|e| DriverError::Protocol(format!("user/info data: {e}")))?;
    let is_vip = data
        .vip_info
        .as_ref()
        .and_then(|v| v.get("expire"))
        .and_then(serde_json::Value::as_u64)
        .map(|exp| exp > now_unix());
    Ok(UserInfo {
        user_id: data
            .user_id
            .ok_or_else(|| DriverError::Protocol("user/info without user_id".into()))?,
        is_vip,
    })
}

fn now_unix() -> u64 {
    u64::try_from(OffsetDateTime::now_utc().unix_timestamp()).unwrap_or(0)
}
