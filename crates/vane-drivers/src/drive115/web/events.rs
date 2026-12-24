use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
/// Only bounded, normalized facts may leave this adapter. No play keys or URLs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventHint {
    pub id: String,
    pub kind: u32,
    pub file_id: String,
    pub parent_id: String,
    pub is_dir: bool,
    pub name: String,
    pub updated: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub sha1: String,
}

#[derive(Debug, Clone)]
pub struct CurrentObject {
    pub file_id: String,
    pub parent_id: String,
    pub is_dir: bool,
}

impl WebClient {
    /// One overlap page. A successful short page marks a complete snapshot.
    pub async fn page(&self, cookie: &WebCookie, offset: u32) -> Result<Vec<EventHint>, WebError> {
        let v = self
            .json(
                self.client
                    .get(format!("{}/android/behavior/detail", self.app))
                    .header(reqwest::header::COOKIE, cookie.secret().expose())
                    .query(&[("limit", 100), ("offset", offset)]),
            )
            .await?;
        let rows = v
            .pointer("/data/list")
            .and_then(Value::as_array)
            .ok_or(WebError::Protocol)?;
        if rows.len() > 100 {
            return Err(WebError::Protocol);
        }
        rows.iter().map(parse_hint).collect()
    }
    /// Read current location. Ambiguous negative responses fail closed.
    pub async fn current(&self, cookie: &WebCookie, id: &str) -> Result<CurrentObject, WebError> {
        let v = self
            .json(
                self.client
                    .get(format!("{}/files/get_info", self.web))
                    .header(reqwest::header::COOKIE, cookie.secret().expose())
                    .query(&[("file_id", id)]),
            )
            .await?;
        let data = v.get("data").ok_or(WebError::Protocol)?;
        let row = if let Some(rows) = data.as_array() {
            if rows.len() != 1 {
                return Err(WebError::Protocol);
            }
            &rows[0]
        } else {
            data
        };
        let file = string(row.get("fid")).filter(|v| !v.is_empty() && v != "0");
        let is_dir = file.is_none();
        let file_id = file
            .or_else(|| string(row.get("cid")))
            .ok_or(WebError::Protocol)?;
        let parent_id =
            string(row.get(if is_dir { "pid" } else { "cid" })).ok_or(WebError::Protocol)?;
        if file_id != id {
            return Err(WebError::Protocol);
        }
        Ok(CurrentObject {
            file_id,
            parent_id,
            is_dir,
        })
    }
}
pub(super) fn parse_hint(v: &Value) -> Result<EventHint, WebError> {
    let kind = v
        .get("type")
        .and_then(number)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(WebError::Protocol)?;
    let category = v
        .get("file_category")
        .and_then(number)
        .ok_or(WebError::Protocol)?;
    if ![0, 1].contains(&category) {
        return Err(WebError::Protocol);
    }
    let name = string(v.get("file_name")).ok_or(WebError::Protocol)?;
    if name.len() > 4096 {
        return Err(WebError::Protocol);
    }
    Ok(EventHint {
        id: identifier(v.get("id"))?,
        kind,
        file_id: identifier(v.get("file_id"))?,
        parent_id: identifier(v.get("parent_id"))?,
        is_dir: category == 0,
        name,
        updated: string(v.get("update_time")).unwrap_or_default(),
        size: string(v.get("file_size")).unwrap_or_default(),
        sha1: string(v.get("sha1")).unwrap_or_default(),
    })
}
impl EventHint {
    pub fn affects_files(&self) -> bool {
        matches!(self.kind, 1 | 2 | 5 | 6 | 14 | 17 | 18 | 20 | 22 | 23 | 24)
    }
}
/// Missing snapshot rows are only recheck hints (e.g. restore erases a delete row).
pub fn changed_hints(previous: &[EventHint], current: &[EventHint]) -> Vec<EventHint> {
    let before: std::collections::HashMap<_, _> = previous.iter().map(|h| (&h.id, h)).collect();
    let after: HashSet<_> = current.iter().map(|h| &h.id).collect();
    // The queue keeps the last hint per file. A vanished move must never
    // overwrite the current deletion for the same object.
    previous
        .iter()
        .filter(|h| !after.contains(&h.id))
        .chain(
            current
                .iter()
                .rev() // 115 returns newest first; enqueue the newest change last.
                .filter(|h| before.get(&h.id).is_none_or(|old| *old != *h)),
        )
        .filter(|h| h.affects_files())
        .cloned()
        .collect()
}
