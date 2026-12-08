//! Stateless `/open/ufile/*` and `/open/user/info` calls.

use std::collections::HashMap;

use time::OffsetDateTime;
use vane_cloud::credentials::Credentials;
use vane_core::ids::{FileId, PlayKey, Sha1Hex};

use super::{
    error,
    http::HttpClient,
    model::{DownUrlItem, ListResponse, SearchResponse, UserInfoData},
};
use crate::{DownloadLink, DriverError, FileEntry, ListPage, SearchResult, UserInfo};

/// Send a `/open/ufile/files` request and decode the envelope: the usable
/// rows and the advisory total. `page_len` is the raw row count.
async fn send_listing(
    http: &HttpClient,
    rb: reqwest::RequestBuilder,
) -> Result<(Vec<FileEntry>, u64, Option<u64>), DriverError> {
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
    Ok((entries, page_len, resp.count))
}

/// The ordering every listing pins (architecture.md §5.1/§6.1): without an
/// explicit `o`/`asc`/`custom_order` the netdisk applies a "remembered" sort
/// and offset pagination silently skips or repeats rows. `custom_order=2` is
/// what makes `o`/`asc` apply at all; `o=user_utime` is the `user_utime` key
/// (the documented `user__utime` maps to `user_ptime` — never send it).
const ORDER_USER_UTIME_DESC: [(&str, &str); 3] =
    [("custom_order", "2"), ("o", "user_utime"), ("asc", "0")];

/// GET /open/folder/get_info supports file IDs, not only directories (official
/// reference rl8zrhe2nag21dfw). Only a successful matching ID proves presence.
/// Live samples include 430004 and success with empty data, but do not establish
/// why the original IDs are unavailable. Neither shape authorizes deletion.
pub async fn object_presence(
    http: &HttpClient,
    creds: &Credentials,
    file_id: &FileId,
) -> Result<crate::ObjectPresence, DriverError> {
    use crate::{ErrorKind, ObjectPresence};
    let (status, _, body) = http
        .send_auth(
            http.api_get(creds.access_token(), "/open/folder/get_info")
                .query(&[("file_id", file_id.as_str())])
                .header("User-Agent", "vane-open115"),
        )
        .await?;
    if let Err(err) = error::check(status, &body) {
        return match err {
            DriverError::Upstream {
                kind: ErrorKind::Permanent,
                ..
            } => Ok(ObjectPresence::Unknown),
            DriverError::Upstream { code, kind, .. } => Err(DriverError::Upstream {
                code,
                kind,
                message: "object identity lookup unavailable".into(),
            }),
            _ => Err(DriverError::Protocol(
                "invalid object identity response".into(),
            )),
        };
    }
    let value: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|_| DriverError::Protocol("invalid object identity response".into()))?;
    // This endpoint documents a boolean state. Do not accept a truthy malformed
    // value or let the shared envelope's errno precedence hide a conflicting code.
    if value.get("state") != Some(&serde_json::Value::Bool(true))
        || ["code", "errno"].into_iter().any(|key| {
            value
                .get(key)
                .is_some_and(|code| !code.is_null() && code.as_i64() != Some(0))
        })
    {
        return Ok(ObjectPresence::Unknown);
    }
    let id = value.pointer("/data/file_id").and_then(|v| match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => n.as_u64().map(|n| n.to_string()),
        _ => None,
    });
    Ok(if id.as_deref() == Some(file_id.as_str()) {
        ObjectPresence::Present(file_id.clone())
    } else {
        ObjectPresence::Unknown
    })
}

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
    let (entries, page_len, count) = send_listing(http, rb).await?;
    // The listing is exhausted when the page is short; never trust `count`.
    let next_offset = (page_len >= limit).then_some(offset + page_len);
    Ok(ListPage {
        entries,
        next_offset,
        total_count: count,
    })
}

/// One page of the **flat reverse-chronological** listing of the whole
/// subtree under `dir_id` (P2-0.2 measurements, architecture.md §6.1):
/// `show_dir=0&cur=0` recurses into every level and returns files only,
/// newest `user_utime` first, each identified by `pid` alone. `limit` must be
/// clamped by the caller to [`FLAT_LIST_MAX_LIMIT`](super::FLAT_LIST_MAX_LIMIT)
/// (the server clamps silently anyway). `record_open_time=0` keeps the call
/// free of side effects on the account's "recently opened" list.
pub async fn list_flat_recent(
    http: &HttpClient,
    creds: &Credentials,
    dir_id: &FileId,
    offset: u64,
    limit: u64,
) -> Result<ListPage, DriverError> {
    let rb = http
        .api_get(creds.access_token(), "/open/ufile/files")
        .query(&[
            ("cid", dir_id.as_str()),
            ("offset", &offset.to_string()),
            ("limit", &limit.to_string()),
            ("show_dir", "0"),
            ("cur", "0"),
            ("fc_mix", "0"),
            ("record_open_time", "0"),
            ORDER_USER_UTIME_DESC[0],
            ORDER_USER_UTIME_DESC[1],
            ORDER_USER_UTIME_DESC[2],
        ])
        .header("User-Agent", "vane-open115");
    let (entries, page_len, count) = send_listing(http, rb).await?;
    // Past the end the server answers an empty page with `state = true`; a
    // short page ends the listing. `count` stays advisory.
    let next_offset = (page_len >= limit).then_some(offset + page_len);
    Ok(ListPage {
        entries,
        next_offset,
        total_count: count,
    })
}

/// The ancestor chain of `dir_id` as the netdisk reports it in `path[]` for a
/// listing of that directory — one request with `limit=1`, whatever the
/// depth (the O(1) parent lookup of the incremental sync). Wave 0 shape:
/// the chain starts at the account root and ends with `dir_id` itself.
pub async fn dir_ancestors(
    http: &HttpClient,
    creds: &Credentials,
    dir_id: &FileId,
) -> Result<Vec<vane_cloud::driver::PathNode>, DriverError> {
    let rb = http
        .api_get(creds.access_token(), "/open/ufile/files")
        .query(&[
            ("cid", dir_id.as_str()),
            ("offset", "0"),
            ("limit", "1"),
            ("show_dir", "0"),
            ("cur", "0"),
            ("fc_mix", "0"),
            ("record_open_time", "0"),
            ORDER_USER_UTIME_DESC[0],
            ORDER_USER_UTIME_DESC[1],
            ORDER_USER_UTIME_DESC[2],
        ])
        .header("User-Agent", "vane-open115");
    let (status, _, body) = http.send(rb).await?;
    error::check(status, &body)?;
    let resp: ListResponse =
        serde_json::from_slice(&body).map_err(|e| DriverError::Protocol(format!("files: {e}")))?;
    if resp.path.is_empty() {
        return Err(DriverError::Protocol(
            "files response carried no path[] for the queried directory".into(),
        ));
    }
    Ok(resp
        .path
        .into_iter()
        .map(|node| vane_cloud::driver::PathNode {
            cid: node.cid,
            name: node.name,
        })
        .collect())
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
    let parsed = url::Url::parse(url).ok()?;
    let t = parsed
        .query_pairs()
        .find(|(k, _)| k == "t")
        .map(|(_, v)| v.into_owned())?;
    let secs: i64 = t.parse().ok()?;
    OffsetDateTime::from_unix_timestamp(secs).ok()
}

/// Content-hash search under `root` (used by the delete re-validation).
///
/// Wave 0: `/open/ufile/search` sporadically answers `200` with an **empty
/// body**; one immediate retry recovers. An empty body is never treated as "no
/// results" — the delete re-validation must fail closed, so a second empty
/// body is a protocol error.
pub async fn search_by_sha1(
    http: &HttpClient,
    creds: &Credentials,
    sha1: &Sha1Hex,
    root: &FileId,
    limit: u64,
) -> Result<SearchResult, DriverError> {
    let request = || {
        http.api_get(creds.access_token(), "/open/ufile/search")
            .query(&[
                ("search_value", sha1.as_str().to_owned()),
                ("cid", root.as_str().to_owned()),
                ("fc", "2".to_owned()),
                ("limit", limit.to_string()),
                ("offset", "0".to_owned()),
            ])
            .header("User-Agent", "vane-open115")
    };
    let (status, _, body) = http.send(request()).await?;
    let (status, body) = if status.is_success() && is_blank(&body) {
        let (status, _, body) = http.send(request()).await?;
        if status.is_success() && is_blank(&body) {
            return Err(DriverError::Protocol(
                "search returned an empty body twice".into(),
            ));
        }
        (status, body)
    } else {
        (status, body)
    };
    error::check(status, &body)?;
    let resp: SearchResponse =
        serde_json::from_slice(&body).map_err(|e| DriverError::Protocol(format!("search: {e}")))?;
    let raw_len = resp.data.len();
    let entries: Vec<_> = resp
        .data
        .into_iter()
        .filter_map(|r| r.into_entry())
        .collect();
    // `count` is unreliable. A short, fully decoded page exhausts this search;
    // it does not prove absence of an ID whose content or indexed location changed.
    let complete = (raw_len as u64) < limit && entries.len() == raw_len;
    Ok(SearchResult { entries, complete })
}

/// `true` when the body is empty or ASCII whitespace only.
fn is_blank(body: &[u8]) -> bool {
    body.iter().all(u8::is_ascii_whitespace)
}

/// Identity probe.
pub async fn probe(http: &HttpClient, creds: &Credentials) -> Result<UserInfo, DriverError> {
    let rb = http
        .api_get(creds.access_token(), "/open/user/info")
        .header("User-Agent", "vane-open115");
    let (status, _, body) = http.send_auth(rb).await?;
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
    let vip_expires_at = data
        .vip_info
        .as_ref()
        .and_then(|v| v.get("expire"))
        .and_then(profile_number);
    let space = |field| {
        data.rt_space_info
            .as_ref()
            .and_then(|v| v.get(field))
            .and_then(|v| v.get("size"))
            .and_then(profile_number)
    };
    let user_id = data
        .user_id
        .filter(|id| !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| DriverError::Protocol("user/info without a valid user_id".into()))?;
    Ok(UserInfo {
        user_id,
        is_vip: vip_expires_at.map(|exp| exp > now_unix()),
        nickname: data.user_name.as_deref().and_then(profile_text),
        vip_label: data
            .vip_info
            .as_ref()
            .and_then(|v| v.get("level_name"))
            .and_then(serde_json::Value::as_str)
            .and_then(profile_text),
        vip_expires_at,
        total_bytes: space("all_total"),
        used_bytes: space("all_use"),
        remaining_bytes: space("all_remain"),
    })
}

fn profile_number(value: &serde_json::Value) -> Option<u64> {
    match value {
        serde_json::Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse().ok()
        }
        serde_json::Value::Number(n) => n.as_u64(),
        _ => None,
    }
}

fn profile_text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.chars().count() <= 128 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn now_unix() -> u64 {
    u64::try_from(OffsetDateTime::now_utc().unix_timestamp()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_is_read_from_the_t_parameter_regardless_of_order_or_fragment() {
        let cases = [
            ("https://cdn.example/x.mkv?t=1795963673&u=1", 1_795_963_673),
            ("https://cdn.example/x.mkv?u=1&t=1795963673", 1_795_963_673),
            (
                "https://cdn.example/x.mkv?u=1&t=1795963673#frag",
                1_795_963_673,
            ),
            ("https://cdn.example/x.mkv?x=%2F&t=1", 1),
        ];
        for (url, secs) in cases {
            assert_eq!(
                expiry_from_url(url).map(|t| t.unix_timestamp()),
                Some(secs),
                "{url}"
            );
        }
        for url in [
            "https://cdn.example/x.mkv",
            "https://cdn.example/x.mkv?u=1",
            "https://cdn.example/x.mkv?t=abc",
            "not a url",
        ] {
            assert_eq!(expiry_from_url(url), None, "{url}");
        }
    }
}
