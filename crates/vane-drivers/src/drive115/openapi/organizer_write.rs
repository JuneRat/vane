//! Organizer operations. No retry, purge, upload or response-message exposure.
use super::{error, http::HttpClient};
use crate::DriverError;
use vane_cloud::credentials::Credentials;
use vane_core::{ids::FileId, path::validate_relative_path};

#[derive(Debug, Clone)]
pub enum OrganizerWrite {
    /// The explicit browser action may create one folder at the drive root.
    CreateRootDirectory {
        name: String,
    },
    CreateDirectory {
        parent: FileId,
        name: String,
    },
    Recycle {
        id: FileId,
        parent: FileId,
    },
    RecycleBatch {
        ids: Vec<FileId>,
        parent: FileId,
    },
    MoveBatch {
        ids: Vec<FileId>,
        parent: FileId,
    },
    MoveFile {
        id: FileId,
        parent: FileId,
    },
    RenameFile {
        id: FileId,
        name: String,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteReceipt {
    pub created_id: Option<FileId>,
}

fn decimal(id: &FileId) -> Result<String, DriverError> {
    let value = id.as_str();
    if value.is_empty()
        || value.len() > 19
        || value.starts_with('0')
        || !value.bytes().all(|c| c.is_ascii_digit())
    {
        return Err(DriverError::Protocol(
            "organizer requires canonical non-root IDs".into(),
        ));
    }
    Ok(value.into())
}
fn file_ids(ids: &[FileId], parent: &FileId) -> Result<String, DriverError> {
    let mut seen = std::collections::HashSet::new();
    if ids.is_empty()
        || ids
            .iter()
            .any(|id| id == parent || !seen.insert(id.as_str()))
    {
        return Err(DriverError::Protocol("invalid organizer batch".into()));
    }
    Ok(ids
        .iter()
        .map(decimal)
        .collect::<Result<Vec<_>, _>>()?
        .join(","))
}
fn name(value: &str) -> Result<String, DriverError> {
    if value.len() > 255
        || value.trim() != value
        || value.ends_with('.')
        || value.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || value.chars().any(char::is_control)
        || validate_relative_path(value).is_err()
    {
        return Err(DriverError::Protocol("invalid organizer name".into()));
    }
    Ok(value.into())
}
fn sanitized(error: DriverError) -> DriverError {
    match error {
        DriverError::Upstream { code, kind, .. } => DriverError::Upstream {
            code,
            kind,
            message: "organizer write refused".into(),
        },
        DriverError::AdmissionDenied => DriverError::AdmissionDenied,
        DriverError::Protocol(_) => {
            DriverError::Protocol("organizer write response is invalid or incomplete".into())
        }
        _ => DriverError::Transport("organizer write request or response failed".into()),
    }
}
pub(super) async fn send<F, Fut>(
    http: &HttpClient,
    creds: &Credentials,
    request: &OrganizerWrite,
    check: F,
) -> Result<WriteReceipt, DriverError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), DriverError>>,
{
    let (path, fields) = match request {
        OrganizerWrite::CreateRootDirectory { name: n } => (
            "/open/folder/add",
            vec![("pid", "0".into()), ("file_name", name(n)?)],
        ),
        OrganizerWrite::CreateDirectory { parent, name: n } => (
            "/open/folder/add",
            vec![("pid", decimal(parent)?), ("file_name", name(n)?)],
        ),
        OrganizerWrite::MoveBatch { ids, parent } => (
            "/open/ufile/move",
            vec![
                ("file_ids", file_ids(ids, parent)?),
                ("to_cid", decimal(parent)?),
            ],
        ),
        OrganizerWrite::RecycleBatch { ids, parent } => (
            "/open/ufile/delete",
            vec![
                ("file_ids", file_ids(ids, parent)?),
                ("parent_id", decimal(parent)?),
            ],
        ),
        OrganizerWrite::Recycle { id, parent } => {
            if id == parent {
                return Err(DriverError::Protocol("invalid recycle parent".into()));
            }
            (
                "/open/ufile/delete",
                vec![("file_ids", decimal(id)?), ("parent_id", decimal(parent)?)],
            )
        }
        OrganizerWrite::MoveFile { id, parent } => (
            "/open/ufile/move",
            vec![("file_ids", decimal(id)?), ("to_cid", decimal(parent)?)],
        ),
        OrganizerWrite::RenameFile { id, name: n } => (
            "/open/ufile/update",
            vec![("file_id", decimal(id)?), ("file_name", name(n)?)],
        ),
    };
    let form = fields
        .into_iter()
        .fold(reqwest::multipart::Form::new(), |form, (key, value)| {
            form.text(key, value)
        });
    let (status, _, body) = http
        .send_auth_checked(
            http.api_post_form(creds.access_token(), path)
                .multipart(form),
            check,
        )
        .await
        .map_err(sanitized)?;
    if status.is_redirection() {
        return Err(DriverError::Protocol(
            "organizer write redirect refused".into(),
        ));
    }
    error::check(status, &body).map_err(sanitized)?;
    let created_id = if matches!(
        request,
        OrganizerWrite::CreateDirectory { .. } | OrganizerWrite::CreateRootDirectory { .. }
    ) {
        let value: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|_| DriverError::Protocol("invalid organizer create response".into()))?;
        let id = match value.get("data").and_then(|v| v.get("file_id")) {
            Some(serde_json::Value::String(id)) => id.clone(),
            Some(serde_json::Value::Number(id)) => id
                .as_u64()
                .ok_or_else(|| DriverError::Protocol("invalid organizer created ID".into()))?
                .to_string(),
            _ => return Err(DriverError::Protocol("missing organizer created ID".into())),
        };
        let id = FileId::new(&id)
            .map_err(|_| DriverError::Protocol("invalid organizer created ID".into()))?;
        decimal(&id)?;
        if matches!(request, OrganizerWrite::CreateDirectory { parent, .. } if &id == parent) {
            return Err(DriverError::Protocol(
                "organizer create reused parent ID".into(),
            ));
        }
        Some(id)
    } else {
        None
    };
    Ok(WriteReceipt { created_id })
}
