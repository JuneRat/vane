//! Wire models. Every identifier and numeric-looking field is decoded leniently
//! (string or number) and kept as a string — 19-digit ids never touch float.

use serde::{Deserialize, Deserializer, de};
use time::OffsetDateTime;
use vane_core::{
    ids::{FileId, PlayKey, Sha1Hex},
    strm,
};

use crate::FileEntry;

/// Decode `String | Number | null` into `Option<String>`.
pub(super) fn opt_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s),
        other => Some(other.to_string()),
    })
}

/// Decode `String | Number | null` into a `String` (`""` when null).
pub(super) fn lenient_string<'de, D>(d: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(opt_string(d)?.unwrap_or_default())
}

/// Decode `String | Number` into `Option<u64>`.
pub(super) fn opt_u64<'de, D>(d: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(s) => s.parse().map(Some).map_err(de::Error::custom),
        serde_json::Value::Number(n) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| de::Error::custom("negative or fractional number")),
        other => Err(de::Error::custom(format!("unexpected {other}"))),
    }
}

/// One `/open/ufile/files` row (abbreviated field names, string-typed values).
#[derive(Debug, Clone, Deserialize)]
pub struct RawEntry {
    /// File id.
    #[serde(rename = "fid", deserialize_with = "opt_string")]
    pub fid: Option<String>,
    /// Parent id.
    #[serde(rename = "pid", deserialize_with = "opt_string", default)]
    pub pid: Option<String>,
    /// Name.
    #[serde(rename = "fn", default)]
    pub fn_: String,
    /// `fc`: "0" directory, "1" file.
    #[serde(rename = "fc", deserialize_with = "opt_string", default)]
    pub fc: Option<String>,
    /// Size.
    #[serde(rename = "fs", deserialize_with = "opt_u64", default)]
    pub fs: Option<u64>,
    /// SHA-1.
    #[serde(default)]
    pub sha1: Option<String>,
    /// Pick code.
    #[serde(rename = "pc", deserialize_with = "opt_string", default)]
    pub pc: Option<String>,
    /// Modification time (unix seconds).
    #[serde(rename = "upt", deserialize_with = "opt_u64", default)]
    pub upt: Option<u64>,
    /// Area id: "1" normal, "7" recycle bin, "120" purged.
    #[serde(rename = "aid", deserialize_with = "opt_string", default)]
    pub aid: Option<String>,
    /// Upload state: "1" complete, "0"/"2" in progress.
    #[serde(rename = "fta", deserialize_with = "opt_string", default)]
    pub fta: Option<String>,
}

/// One node of a listing's `path[]` array: the ancestor chain of the listed
/// `cid` (ids arrive as numbers or strings and are kept as exact strings).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PathNode {
    /// Directory id.
    #[serde(deserialize_with = "lenient_string", default)]
    pub cid: String,
    /// Directory name (`""` for the account root).
    #[serde(default)]
    pub name: String,
}

/// `/open/ufile/files` envelope.
#[derive(Debug, Clone, Deserialize)]
pub struct ListResponse {
    /// Rows.
    #[serde(default)]
    pub data: Vec<RawEntry>,
    /// Advisory total.
    #[serde(deserialize_with = "opt_u64", default)]
    pub count: Option<u64>,
    /// Ancestor chain of the listed `cid` (P2-0.2: it describes `cid` itself,
    /// never the rows' parents). Absent on error bodies and on old servers.
    #[serde(default)]
    pub path: Vec<PathNode>,
}

/// Acceptance filter for the `fc` / `file_category` discriminator: only the
/// two documented values are usable rows; anything else (missing, `"2"`…) is
/// rejected rather than guessed to be a file.
fn category_is_dir(fc: Option<&str>) -> Option<bool> {
    match fc {
        Some("0") => Some(true),
        Some("1") => Some(false),
        _ => None,
    }
}

impl RawEntry {
    /// Convert into a domain entry, applying the acceptance filter: rows must
    /// be `fc == "0"` (directory) or `"1"` (file), `aid == "1"` (not
    /// recycled/purged) and files must have `fta == "1"` (fully uploaded).
    /// Returns `None` for rejected or malformed rows.
    #[must_use]
    pub fn into_entry(self) -> Option<FileEntry> {
        if self.aid.as_deref() != Some("1") {
            return None;
        }
        let is_dir = category_is_dir(self.fc.as_deref())?;
        if !is_dir && self.fta.as_deref() != Some("1") {
            return None;
        }
        let file_id = FileId::new(self.fid.as_deref()?).ok()?;
        let parent_id = FileId::new(self.pid.as_deref().unwrap_or("0")).ok()?;
        let sha1 = self
            .sha1
            .as_deref()
            .map(Sha1Hex::new)
            .transpose()
            .ok()
            .flatten();
        let play_key = self
            .pc
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(PlayKey::new)
            .transpose()
            .ok()
            .flatten();
        let mtime = self
            .upt
            .and_then(|secs| i64::try_from(secs).ok())
            .and_then(|secs| OffsetDateTime::from_unix_timestamp(secs).ok());
        let ext = if is_dir {
            None
        } else {
            strm::ext_from_remote_name(&self.fn_)
        };
        Some(FileEntry {
            file_id,
            parent_id,
            name: self.fn_,
            is_dir,
            size_bytes: if is_dir { 0 } else { self.fs.unwrap_or(0) },
            sha1,
            play_key,
            mtime,
            ext,
        })
    }
}

/// One `/open/ufile/search` row (long field names).
#[derive(Debug, Clone, Deserialize)]
pub struct SearchRow {
    /// File id.
    #[serde(rename = "file_id", deserialize_with = "opt_string")]
    pub file_id: Option<String>,
    /// Parent id.
    #[serde(rename = "parent_id", deserialize_with = "opt_string", default)]
    pub parent_id: Option<String>,
    /// Name.
    #[serde(rename = "file_name", default)]
    pub file_name: String,
    /// Size.
    #[serde(rename = "file_size", deserialize_with = "opt_u64", default)]
    pub file_size: Option<u64>,
    /// SHA-1.
    #[serde(default)]
    pub sha1: Option<String>,
    /// Pick code.
    #[serde(rename = "pick_code", deserialize_with = "opt_string", default)]
    pub pick_code: Option<String>,
    /// Modification time.
    #[serde(rename = "user_utime", deserialize_with = "opt_u64", default)]
    pub user_utime: Option<u64>,
    /// Area id.
    #[serde(rename = "area_id", deserialize_with = "opt_string", default)]
    pub area_id: Option<String>,
    /// `file_category`: "1" file, "0" folder.
    #[serde(rename = "file_category", deserialize_with = "opt_string", default)]
    pub file_category: Option<String>,
}

/// `/open/ufile/search` envelope (`count` is officially inaccurate and ignored).
#[derive(Debug, Clone, Deserialize)]
pub struct SearchResponse {
    /// Rows.
    #[serde(default)]
    pub data: Vec<SearchRow>,
}

impl SearchRow {
    /// Convert into a domain entry (same acceptance filter as listings).
    #[must_use]
    pub fn into_entry(self) -> Option<FileEntry> {
        if self.area_id.as_deref() != Some("1") {
            return None;
        }
        let is_dir = category_is_dir(self.file_category.as_deref())?;
        let file_id = FileId::new(self.file_id.as_deref()?).ok()?;
        let parent_id = FileId::new(self.parent_id.as_deref().unwrap_or("0")).ok()?;
        let sha1 = self
            .sha1
            .as_deref()
            .map(Sha1Hex::new)
            .transpose()
            .ok()
            .flatten();
        let play_key = self
            .pick_code
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(PlayKey::new)
            .transpose()
            .ok()
            .flatten();
        let mtime = self
            .user_utime
            .and_then(|secs| i64::try_from(secs).ok())
            .and_then(|secs| OffsetDateTime::from_unix_timestamp(secs).ok());
        let ext = if is_dir {
            None
        } else {
            strm::ext_from_remote_name(&self.file_name)
        };
        Some(FileEntry {
            file_id,
            parent_id,
            name: self.file_name,
            is_dir,
            size_bytes: if is_dir {
                0
            } else {
                self.file_size.unwrap_or(0)
            },
            sha1,
            play_key,
            mtime,
            ext,
        })
    }
}

/// `/open/ufile/downurl` data item keyed by `file_id`.
#[derive(Debug, Clone, Deserialize)]
pub struct DownUrlItem {
    /// File name.
    #[serde(default)]
    pub file_name: String,
    /// Size.
    #[serde(deserialize_with = "opt_u64", default)]
    pub file_size: Option<u64>,
    /// Nested URL object.
    pub url: DownUrlUrl,
}

/// Nested `url` object of `downurl`.
#[derive(Debug, Clone, Deserialize)]
pub struct DownUrlUrl {
    /// The CDN URL.
    #[serde(default)]
    pub url: String,
}

/// `/open/user/info` data.
#[derive(Debug, Clone, Deserialize)]
pub struct UserInfoData {
    /// User id (lenient).
    #[serde(rename = "user_id", deserialize_with = "opt_string")]
    pub user_id: Option<String>,
    /// Nickname; never used as a Vane account identifier.
    #[serde(default)]
    pub user_name: Option<String>,
    /// VIP info.
    #[serde(rename = "vip_info", default)]
    pub vip_info: Option<serde_json::Value>,
    /// Optional real-time space counters.
    #[serde(default)]
    pub rt_space_info: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(fc: Option<&str>) -> Option<FileEntry> {
        RawEntry {
            fid: Some("1".into()),
            pid: None,
            fn_: "x.mkv".into(),
            fc: fc.map(str::to_owned),
            fs: Some(1),
            sha1: None,
            pc: None,
            upt: None,
            aid: Some("1".into()),
            fta: Some("1".into()),
        }
        .into_entry()
    }

    #[test]
    fn unknown_categories_are_rejected_not_guessed() {
        assert!(entry(Some("0")).is_some_and(|e| e.is_dir));
        assert!(entry(Some("1")).is_some_and(|e| !e.is_dir));
        for fc in [None, Some("2"), Some(""), Some("01"), Some("true")] {
            assert!(entry(fc).is_none(), "{fc:?} is not a documented category");
        }
    }

    #[test]
    fn lenient_decoders_keep_19_digit_ids_exact() {
        let raw: RawEntry = serde_json::from_str(
            r#"{"fid":3531545733687674737,"pid":"0","fn":"Folder","fc":1,"fs":"5","upt":"1760160620","aid":1,"fta":1}"#,
        )
        .unwrap();
        let e = raw.into_entry().unwrap();
        assert_eq!(e.file_id.as_str(), "3531545733687674737");
        assert_eq!(e.parent_id.as_str(), "0");
        assert!(!e.is_dir && e.size_bytes == 5);
        assert_eq!(e.mtime.map(|t| t.unix_timestamp()), Some(1760160620));
    }

    #[test]
    fn path_chain_keeps_numeric_cids_exact_and_tolerates_absence() {
        // Wave 0 shape: the root lists itself as the single chain node, and
        // deep chains carry the directory ids as bare numbers.
        let resp: ListResponse = serde_json::from_str(
            r#"{"state":true,"code":0,"count":"1150",
                "path":[{"cid":0,"name":"根目录"},{"cid":278520080439585,"name":"媒体库"},{"cid":"3531545733687674737","name":"电影"}],
                "data":[]}"#,
        )
        .unwrap();
        let chain: Vec<(&str, &str)> = resp
            .path
            .iter()
            .map(|n| (n.cid.as_str(), n.name.as_str()))
            .collect();
        assert_eq!(
            chain,
            [
                ("0", "根目录"),
                ("278520080439585", "媒体库"),
                ("3531545733687674737", "电影")
            ],
            "numeric cids are read as their exact decimal"
        );
        let no_path: ListResponse = serde_json::from_str(r#"{"data":[],"count":0}"#).unwrap();
        assert!(no_path.path.is_empty(), "path[] is optional");
    }
}
