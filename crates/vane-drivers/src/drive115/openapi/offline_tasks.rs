//! Cloud downloads on the netdisk. Sources and upstream error text stay private.
use std::collections::HashSet;
use vane_cloud::enums::{OfflineClearScope, OfflineTaskStatus};

use reqwest::multipart::Form;
use serde::{Deserialize, Deserializer, de};
use serde_json::Value;
use vane_cloud::credentials::Credentials;
use vane_core::ids::{FileId, OfflineTaskHash};

use super::{error, http::HttpClient, model::opt_u64};
use crate::DriverError;

/// Validated link batch; Debug deliberately omits the potentially signed URLs.
pub struct OfflineLinks {
    urls: Vec<String>,
    directory: FileId,
}

/// Invalid request, without reflecting any input link or credential.
#[derive(Debug, thiserror::Error)]
pub enum OfflineInputError {
    /// The documented upstream batch limit.
    #[error("一次添加 1..115 个链接")]
    Count,
    /// Bounded request payload.
    #[error("每个链接最多 4096 字节，合计最多 128 KiB")]
    Size,
    /// Invalid or unsupported download source.
    #[error("链接格式无效，仅支持 HTTP、HTTPS、FTP、magnet 和 ed2k")]
    Link,
    /// Duplicate links make partial-result correlation ambiguous.
    #[error("同一批次不能包含重复链接")]
    Duplicate,
}

impl std::fmt::Debug for OfflineLinks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfflineLinks")
            .field("count", &self.urls.len())
            .field("directory", &self.directory)
            .finish()
    }
}

impl OfflineLinks {
    /// Validate and trim one source per input string, preserving signed bytes.
    pub fn new(urls: Vec<String>, directory: FileId) -> Result<Self, OfflineInputError> {
        if !(1..=115).contains(&urls.len()) {
            return Err(OfflineInputError::Count);
        }
        if urls.iter().any(|u| u.len() > 4096)
            || urls.iter().map(String::len).sum::<usize>() > 128 * 1024
        {
            return Err(OfflineInputError::Size);
        }
        let mut seen = HashSet::new();
        let mut normalized = Vec::with_capacity(urls.len());
        for source in urls {
            let source = source.trim();
            if source.is_empty() || source.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(OfflineInputError::Link);
            }
            let valid = valid_source(source);
            if !valid {
                return Err(OfflineInputError::Link);
            }
            if !seen.insert(source.to_owned()) {
                return Err(OfflineInputError::Duplicate);
            }
            normalized.push(source.to_owned());
        }
        Ok(Self {
            urls: normalized,
            directory,
        })
    }
}

fn hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_source(source: &str) -> bool {
    // ed2k's pipe-delimited authority is not a standard URL host.
    if source
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("ed2k://"))
    {
        let parts: Vec<_> = source.split('|').collect();
        return parts.len() >= 6
            && parts[1] == "file"
            && !parts[2].is_empty()
            && parts[3].parse::<u64>().is_ok_and(|v| v > 0)
            && hex(parts[4], 32)
            && parts.last() == Some(&"/")
            && parts[5..parts.len() - 1].iter().all(|p| !p.is_empty());
    }
    let Ok(parsed) = url::Url::parse(source) else {
        return false;
    };
    match parsed.scheme() {
        "http" | "https" | "ftp" => parsed.host_str().is_some(),
        "magnet" => parsed.query_pairs().any(|(k, v)| {
            k == "xt"
                && (v.strip_prefix("urn:btih:").is_some_and(|h| {
                    hex(h, 40)
                        || (h.len() == 32
                            && h.bytes().all(|b| {
                                b.to_ascii_uppercase().is_ascii_uppercase()
                                    || (b'2'..=b'7').contains(&b)
                            }))
                }) || v.strip_prefix("urn:btmh:1220").is_some_and(|h| hex(h, 64)))
        }),
        _ => false,
    }
}

/// One safe page; source URLs and ancillary upstream fields are discarded.
#[derive(Clone, Debug)]
pub struct OfflineTaskPage {
    /// Requested page.
    pub page: u32,
    /// Upstream total pages.
    pub page_count: u64,
    /// Upstream total tasks.
    pub count: u64,
    /// Records returned on this page.
    pub tasks: Vec<OfflineTask>,
}

/// Only fields required for task management.
#[derive(Clone, Debug)]
pub struct OfflineTask {
    /// Task identity for deletion.
    pub info_hash: OfflineTaskHash,
    /// Reported display name.
    pub name: Option<String>,
    /// Canonical status, including unknown values.
    pub status: OfflineTaskStatus,
    /// Download percentage; zero is distinct from missing.
    pub percent_done: Option<f64>,
    /// Reported total bytes.
    pub size: Option<u64>,
    /// Downloaded source identity, if reported.
    pub file_id: Option<FileId>,
    /// Parent directory, if reported.
    pub wp_path_id: Option<FileId>,
    /// Unix seconds when added.
    pub add_time: Option<u64>,
    /// Unix seconds when last updated.
    pub last_update: Option<u64>,
}

/// Correlated per-link result, without echoing the submitted link or message.
#[derive(Debug)]
pub struct OfflineAddResult {
    /// Zero-based index in the original batch.
    pub index: usize,
    /// Upstream accepted this link.
    pub success: bool,
    /// Upstream business code.
    pub code: u64,
    /// Task identity if present.
    pub info_hash: Option<OfflineTaskHash>,
}

fn invalid() -> DriverError {
    DriverError::Protocol("invalid cloud download response".into())
}

fn check_write(status: reqwest::StatusCode, body: &[u8]) -> Result<(), DriverError> {
    // A server error does not prove a write was rejected, even if its JSON
    // happens to echo an authentication or business code.
    if status.is_server_error() {
        return Err(DriverError::Upstream {
            code: u64::from(status.as_u16()),
            kind: crate::ErrorKind::Retryable,
            message: "cloud download request failed".into(),
        });
    }
    if status.is_redirection() {
        return Err(invalid());
    }
    check(status, body)
}

fn check(status: reqwest::StatusCode, body: &[u8]) -> Result<(), DriverError> {
    error::check(status, body).map_err(|e| match e {
        DriverError::Upstream { code, kind, .. } => DriverError::Upstream {
            code,
            kind,
            message: "cloud download request failed".into(),
        },
        _ => invalid(),
    })
}

fn number<'de, D>(d: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    opt_u64(d)?.ok_or_else(|| de::Error::custom("missing number"))
}

fn signed<'de, D>(d: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::Number(n) => n
            .as_i64()
            .map(Some)
            .ok_or_else(|| de::Error::custom("invalid status")),
        Value::String(s) => s
            .parse()
            .map(Some)
            .map_err(|_| de::Error::custom("invalid status")),
        _ => Err(de::Error::custom("invalid status")),
    }
}

fn percentage<'de, D>(d: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = match Value::deserialize(d)? {
        Value::Null => return Ok(None),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse::<f64>().ok(),
        _ => None,
    };
    value
        .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
        .map(Some)
        .ok_or_else(|| de::Error::custom("invalid progress"))
}

fn optional_id<'de, D>(d: D) -> Result<Option<FileId>, D::Error>
where
    D: Deserializer<'de>,
{
    let text = match Value::deserialize(d)? {
        Value::Null => return Ok(None),
        Value::String(s) if s.is_empty() => return Ok(None),
        Value::String(s) => s,
        Value::Number(n) => n
            .as_u64()
            .map(|n| n.to_string())
            .ok_or_else(|| de::Error::custom("invalid id"))?,
        _ => return Err(de::Error::custom("invalid id")),
    };
    FileId::new(&text)
        .map(Some)
        .map_err(|_| de::Error::custom("invalid id"))
}

#[derive(Deserialize)]
struct RawPage {
    #[serde(deserialize_with = "number")]
    page: u64,
    #[serde(deserialize_with = "number")]
    page_count: u64,
    #[serde(deserialize_with = "number")]
    count: u64,
    tasks: Vec<RawTask>,
}

#[derive(Deserialize)]
struct RawTask {
    info_hash: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, deserialize_with = "signed")]
    status: Option<i64>,
    #[serde(default, rename = "percentDone", deserialize_with = "percentage")]
    percent_done: Option<f64>,
    #[serde(default, deserialize_with = "opt_u64")]
    size: Option<u64>,
    #[serde(default, deserialize_with = "optional_id")]
    file_id: Option<FileId>,
    #[serde(default, deserialize_with = "optional_id")]
    wp_path_id: Option<FileId>,
    #[serde(default, deserialize_with = "opt_u64")]
    add_time: Option<u64>,
    #[serde(default, deserialize_with = "opt_u64")]
    last_update: Option<u64>,
}

pub(super) async fn list(
    http: &HttpClient,
    creds: &Credentials,
    page: u32,
) -> Result<OfflineTaskPage, DriverError> {
    if !(1..=1_000_000).contains(&page) {
        return Err(DriverError::Protocol("invalid cloud download page".into()));
    }
    let (status, _, body) = http
        .send_auth(
            http.api_get(creds.access_token(), "/open/offline/get_task_list")
                .query(&[("page", page)]),
        )
        .await?;
    check(status, &body)?;
    let mut envelope: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
    let data = envelope
        .get_mut("data")
        .filter(|d| d.is_object())
        .ok_or_else(invalid)?
        .take();
    let items = data
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    if items.len() > 1000 || items.iter().any(|t| !t.is_object()) {
        return Err(invalid());
    }
    let raw: RawPage = serde_json::from_value(data).map_err(|_| invalid())?;
    if raw.page != u64::from(page) {
        return Err(invalid());
    }
    let mut tasks = Vec::with_capacity(raw.tasks.len());
    let mut seen = HashSet::new();
    for task in raw.tasks {
        let hash = OfflineTaskHash::new(&task.info_hash).map_err(|_| invalid())?;
        if !seen.insert(hash.clone()) || task.name.as_ref().is_some_and(|n| n.len() > 1024) {
            return Err(invalid());
        }
        tasks.push(OfflineTask {
            info_hash: hash,
            name: task.name,
            status: match task.status {
                Some(-1) => OfflineTaskStatus::Failed,
                Some(0) => OfflineTaskStatus::Pending,
                Some(1) => OfflineTaskStatus::Downloading,
                Some(2) => OfflineTaskStatus::Completed,
                _ => OfflineTaskStatus::Unknown,
            },
            percent_done: task.percent_done,
            size: task.size,
            file_id: task.file_id,
            wp_path_id: task.wp_path_id,
            add_time: task.add_time,
            last_update: task.last_update,
        });
    }
    Ok(OfflineTaskPage {
        page,
        page_count: raw.page_count,
        count: raw.count,
        tasks,
    })
}

pub(super) async fn add(
    http: &HttpClient,
    creds: &Credentials,
    links: &OfflineLinks,
) -> Result<Vec<OfflineAddResult>, DriverError> {
    let form = Form::new()
        .text("urls", links.urls.join("\n"))
        .text("wp_path_id", links.directory.as_str().to_owned());
    let (status, _, body) = http
        .send_auth(
            http.api_post_form(creds.access_token(), "/open/offline/add_task_urls")
                .multipart(form),
        )
        .await?;
    check_write(status, &body)?;
    let envelope: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
    let rows = envelope
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    if rows.len() != links.urls.len() {
        return Err(invalid());
    }
    let mut seen = HashSet::new();
    let mut results = Vec::with_capacity(rows.len());
    for row in rows {
        if !row.is_object() {
            return Err(invalid());
        }
        let source = row.get("url").and_then(Value::as_str).ok_or_else(invalid)?;
        let index = links
            .urls
            .iter()
            .position(|s| s == source)
            .ok_or_else(invalid)?;
        if !seen.insert(index) {
            return Err(invalid());
        }
        let env: error::ErrorBody = serde_json::from_value(row.clone()).map_err(|_| invalid())?;
        if !matches!(&env.state, Value::Bool(_))
            && !env.state.as_i64().is_some_and(|v| v == 0 || v == 1)
            && !env.state.as_str().is_some_and(|v| v == "0" || v == "1")
        {
            return Err(invalid());
        }
        let code = env.effective_code().map_or(0, |c| c.unsigned_abs());
        let hash = match row.get("info_hash") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(Value::String(s)) => Some(OfflineTaskHash::new(s).map_err(|_| invalid())?),
            _ => return Err(invalid()),
        };
        results.push(OfflineAddResult {
            index,
            success: env.is_success(),
            code,
            info_hash: hash,
        });
    }
    results.sort_by_key(|r| r.index);
    Ok(results)
}

pub(super) async fn delete(
    http: &HttpClient,
    creds: &Credentials,
    hash: &OfflineTaskHash,
) -> Result<(), DriverError> {
    let form = Form::new()
        .text("info_hash", hash.as_str().to_owned())
        .text("del_source_file", "0");
    let (status, _, body) = http
        .send_auth(
            http.api_post_form(creds.access_token(), "/open/offline/del_task")
                .multipart(form),
        )
        .await?;
    check_write(status, &body)
}

pub(super) async fn clear(
    http: &HttpClient,
    creds: &Credentials,
    scope: OfflineClearScope,
) -> Result<(), DriverError> {
    let flag = match scope {
        OfflineClearScope::Completed => "0",
        OfflineClearScope::Failed => "2",
    };
    let (status, _, body) = http
        .send_auth(
            http.api_post_form(creds.access_token(), "/open/offline/clear_task")
                .multipart(Form::new().text("flag", flag)),
        )
        .await?;
    check_write(status, &body)
}
