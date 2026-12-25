//! Scoped, revocable persistent API keys for password-mode and least-privilege
//! automation (Tampermonkey offline download, Prometheus `/metrics`, `vane admin` CLI).
//!
//! Only BLAKE3 digests are stored; plaintext tokens (`vane_key_<64 hex>`) are
//! returned once at creation with `Cache-Control: no-store`. An API key never
//! grants access to manage API keys or change the admin password.

use super::*;
use axum::http::Method;
use rand::TryRngCore;
use vane_db::repos::settings;

const TOKEN_PREFIX: &str = "vane_key_";
const MAX_ACTIVE_KEYS: usize = 64;
const MAX_TOTAL_KEYS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKeyScope {
    DownloadPush,
    OfflineDownload,
    Metrics,
    Admin,
}

impl ApiKeyScope {
    #[must_use]
    pub fn allows(self, method: &Method, path: &str) -> bool {
        match self {
            Self::DownloadPush => matches!(
                (method, path),
                (&Method::GET, "/api/v1/push/targets") | (&Method::POST, "/api/v1/push/downloads")
            ),
            Self::Metrics => *method == Method::GET && matches!(path, "/metrics" | "/healthz"),
            Self::OfflineDownload => {
                if *method == Method::GET
                    && matches!(path, "/api/v1/accounts" | "/api/v1/sync-tasks")
                {
                    return true;
                }
                let Some(rest) = path.strip_prefix("/api/v1/accounts/") else {
                    return false;
                };
                let Some((account_id, suffix)) = rest.split_once('/') else {
                    return false;
                };
                if account_id.is_empty() || account_id.contains('/') {
                    return false;
                }
                match suffix {
                    "offline-tasks" => matches!(*method, Method::GET | Method::POST),
                    "offline-tasks/clear" => *method == Method::POST,
                    "offline-quota" => matches!(*method, Method::GET | Method::POST),
                    other => {
                        if let Some(hash) = other.strip_prefix("offline-tasks/") {
                            *method == Method::DELETE && !hash.is_empty() && !hash.contains('/')
                        } else {
                            false
                        }
                    }
                }
            }
            Self::Admin => {
                // Never allow an API key to manage API keys or rotate the admin password.
                if path == "/api/v1/api-keys"
                    || path.starts_with("/api/v1/api-keys/")
                    || path == crate::browser_sessions::SESSION_PATH
                    || path.starts_with("/api/v1/session/")
                {
                    return false;
                }
                path == "/metrics" || path == "/healthz" || path.starts_with("/api/v1/")
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredApiKey {
    pub id: Uuid,
    pub name: String,
    pub scopes: Vec<ApiKeyScope>,
    #[serde(default)]
    pub push: Option<push::Grant>,
    pub token_hash: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub revoked_at: Option<OffsetDateTime>,
}

#[derive(Serialize)]
struct ApiKeyView<'a> {
    id: Uuid,
    name: &'a str,
    scopes: &'a [ApiKeyScope],
    push: Option<&'a push::Grant>,
    enabled: bool,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    revoked_at: Option<OffsetDateTime>,
}

impl StoredApiKey {
    fn view(&self) -> ApiKeyView<'_> {
        ApiKeyView {
            id: self.id,
            name: &self.name,
            scopes: &self.scopes,
            push: self.push.as_ref(),
            enabled: self.revoked_at.is_none(),
            created_at: self.created_at,
            revoked_at: self.revoked_at,
        }
    }
}

pub(crate) fn decode_stored((_, raw): (Uuid, String)) -> Result<Vec<StoredApiKey>, ServerError> {
    serde_json::from_str::<Vec<StoredApiKey>>(&raw)
        .map_err(|_| ServerError::Inconsistent("invalid stored api_keys".into()))
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn extract_api_key_token(req: &Request) -> Option<&str> {
    let mut values = req.headers().get_all(header::AUTHORIZATION).iter();
    let header_val = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let bearer = header_val.to_str().ok()?.strip_prefix("Bearer ")?;
    let hex = bearer.strip_prefix(TOKEN_PREFIX)?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(bearer)
}

pub(crate) fn authorize_request(keys: &[StoredApiKey], req: &Request) -> bool {
    authorized_key(keys, req).is_some()
}
pub(super) fn authorized_key<'a>(
    keys: &'a [StoredApiKey],
    req: &Request,
) -> Option<&'a StoredApiKey> {
    let token = extract_api_key_token(req)?;
    let digest = blake3::hash(token.as_bytes()).to_hex();
    let digest_bytes = digest.as_bytes();
    let mut matched: Option<&StoredApiKey> = None;
    for key in keys {
        if key.revoked_at.is_none() && ct_eq(key.token_hash.as_bytes(), digest_bytes) {
            matched = Some(key);
        }
    }
    matched.filter(|key| {
        key.scopes
            .iter()
            .any(|scope| scope.allows(req.method(), req.uri().path()))
    })
}

fn generate_token() -> ApiResult<String> {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| ApiError::internal("无法生成随机密钥"))?;
    let mut out = String::with_capacity(TOKEN_PREFIX.len() + 64);
    out.push_str(TOKEN_PREFIX);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateApiKey {
    name: String,
    scopes: Vec<ApiKeyScope>,
    push: Option<push::Grant>,
}

pub(super) async fn list(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    let stored = settings::api_keys(&state.app.pool)
        .await?
        .map(decode_stored)
        .transpose()?
        .unwrap_or_default();
    let mut ordered = stored;
    ordered.sort_by_key(|k| std::cmp::Reverse(k.created_at));
    let views: Vec<ApiKeyView<'_>> = ordered.iter().map(StoredApiKey::view).collect();
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(views)).into_response())
}

pub(super) async fn create(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<CreateApiKey>,
) -> ApiResult<Response> {
    let name = body.name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request("密钥名称需为 1–80 个可见字符"));
    }
    let mut scopes = Vec::new();
    for scope in body.scopes {
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    if scopes.is_empty() {
        return Err(ApiError::bad_request("请至少选择一项权限范围"));
    }

    match &body.push {
        Some(g) if scopes == [ApiKeyScope::DownloadPush] => {
            g.validate(&state.app).await?;
        }
        None if !scopes.contains(&ApiKeyScope::DownloadPush) => {}
        _ => return Err(ApiError::bad_request("受限推送须单独签发并指定保存目标")),
    }
    let current = settings::api_keys(&state.app.pool).await?;
    let expected = current.as_ref().map(|(id, _)| *id);
    let mut keys = current.map(decode_stored).transpose()?.unwrap_or_default();
    let active_count = keys.iter().filter(|k| k.revoked_at.is_none()).count();
    if active_count >= MAX_ACTIVE_KEYS {
        return Err(ApiError::conflict(
            "生效中的 API 密钥数量已达上限，请先吊销不再使用的密钥",
        ));
    }
    if keys.len() >= MAX_TOTAL_KEYS {
        // Evict oldest revoked records beyond retention cap.
        keys.sort_by_key(|k| (k.revoked_at.is_none(), k.created_at));
        if keys.first().is_some_and(|k| k.revoked_at.is_some()) {
            keys.remove(0);
        }
    }

    let token = generate_token()?;
    let token_hash = blake3::hash(token.as_bytes()).to_hex().to_string();
    let id = Uuid::now_v7();
    let created_at = OffsetDateTime::now_utc();
    let record = StoredApiKey {
        id,
        name: name.to_owned(),
        scopes: scopes.clone(),
        push: body.push,
        token_hash,
        created_at,
        revoked_at: None,
    };
    keys.push(record);
    let raw = serde_json::to_string(&keys).map_err(|_| ApiError::internal("无法保存 API 密钥"))?;
    if !settings::set_api_keys(&state.app.pool, expected, (Uuid::new_v4(), raw)).await? {
        return Err(ApiError::conflict("密钥列表已变化，请重试"));
    }
    reload_after_save(&state.app).await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "id": id,
            "name": name,
            "scopes": scopes,
            "enabled": true,
            "created_at": created_at
                .format(&time::format_description::well_known::Rfc3339)
                .map_err(|_| ApiError::internal("时间编码失败"))?,
            "token": token,
        })),
    )
        .into_response())
}

pub(super) async fn revoke(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let current = settings::api_keys(&state.app.pool).await?;
    let expected = current.as_ref().map(|(ver, _)| *ver);
    let mut keys = current.map(decode_stored).transpose()?.unwrap_or_default();
    let Some(target) = keys.iter_mut().find(|k| k.id == id) else {
        return Err(ApiError::not_found("api key"));
    };
    if target.revoked_at.is_none() {
        target.revoked_at = Some(OffsetDateTime::now_utc());
        let raw =
            serde_json::to_string(&keys).map_err(|_| ApiError::internal("无法保存 API 密钥"))?;
        if !settings::set_api_keys(&state.app.pool, expected, (Uuid::new_v4(), raw)).await? {
            return Err(ApiError::conflict("密钥列表已变化，请重试"));
        }
        reload_after_save(&state.app).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    fn make_req(method: Method, uri: &str, token: Option<&str>) -> Request {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        builder.body(Body::empty()).unwrap()
    }

    fn stored(token: &str, scopes: Vec<ApiKeyScope>, revoked: bool) -> StoredApiKey {
        StoredApiKey {
            id: Uuid::now_v7(),
            name: "test".into(),
            scopes,
            token_hash: blake3::hash(token.as_bytes()).to_hex().to_string(),
            created_at: OffsetDateTime::now_utc(),
            push: None,
            revoked_at: revoked.then(OffsetDateTime::now_utc),
        }
    }

    #[test]
    fn offline_download_scope_is_strictly_bounded() {
        let token = format!("{TOKEN_PREFIX}{}", "a".repeat(64));
        let keys = vec![stored(&token, vec![ApiKeyScope::OfflineDownload], false)];

        assert!(authorize_request(
            &keys,
            &make_req(
                Method::POST,
                "/api/v1/accounts/acc-1/offline-tasks",
                Some(&token)
            )
        ));
        assert!(authorize_request(
            &keys,
            &make_req(
                Method::GET,
                "/api/v1/accounts/acc-1/offline-tasks",
                Some(&token)
            )
        ));
        assert!(authorize_request(
            &keys,
            &make_req(
                Method::POST,
                "/api/v1/accounts/acc-1/offline-tasks/clear",
                Some(&token)
            )
        ));
        assert!(authorize_request(
            &keys,
            &make_req(
                Method::DELETE,
                "/api/v1/accounts/acc-1/offline-tasks/0123456789abcdef",
                Some(&token)
            )
        ));
        assert!(authorize_request(
            &keys,
            &make_req(Method::GET, "/api/v1/accounts", Some(&token))
        ));
        assert!(authorize_request(
            &keys,
            &make_req(Method::GET, "/api/v1/sync-tasks", Some(&token))
        ));

        // Disallowed endpoints for offline_download scope:
        assert!(!authorize_request(
            &keys,
            &make_req(Method::DELETE, "/api/v1/accounts/acc-1", Some(&token))
        ));
        assert!(!authorize_request(
            &keys,
            &make_req(Method::POST, "/api/v1/sync-tasks", Some(&token))
        ));
        assert!(!authorize_request(
            &keys,
            &make_req(Method::GET, "/metrics", Some(&token))
        ));
        assert!(!authorize_request(
            &keys,
            &make_req(Method::GET, "/api/v1/api-keys", Some(&token))
        ));
    }

    #[test]
    fn metrics_and_admin_scopes_enforce_privilege_boundaries_and_revocation() {
        let metrics_tok = format!("{TOKEN_PREFIX}{}", "b".repeat(64));
        let admin_tok = format!("{TOKEN_PREFIX}{}", "c".repeat(64));
        let revoked_tok = format!("{TOKEN_PREFIX}{}", "d".repeat(64));
        let keys = vec![
            stored(&metrics_tok, vec![ApiKeyScope::Metrics], false),
            stored(&admin_tok, vec![ApiKeyScope::Admin], false),
            stored(&revoked_tok, vec![ApiKeyScope::Admin], true),
        ];

        assert!(authorize_request(
            &keys,
            &make_req(Method::GET, "/metrics", Some(&metrics_tok))
        ));
        assert!(!authorize_request(
            &keys,
            &make_req(Method::GET, "/api/v1/overview", Some(&metrics_tok))
        ));

        assert!(authorize_request(
            &keys,
            &make_req(Method::GET, "/api/v1/overview", Some(&admin_tok))
        ));
        assert!(authorize_request(
            &keys,
            &make_req(Method::GET, "/metrics", Some(&admin_tok))
        ));
        // Admin API key must never manage API keys or change the admin password.
        assert!(!authorize_request(
            &keys,
            &make_req(Method::POST, "/api/v1/api-keys", Some(&admin_tok))
        ));
        assert!(!authorize_request(
            &keys,
            &make_req(Method::DELETE, "/api/v1/api-keys/some-id", Some(&admin_tok))
        ));
        assert!(!authorize_request(
            &keys,
            &make_req(Method::POST, "/api/v1/session/password", Some(&admin_tok))
        ));

        // Revoked key is rejected everywhere.
        assert!(!authorize_request(
            &keys,
            &make_req(Method::GET, "/api/v1/overview", Some(&revoked_tok))
        ));
        // Wrong prefix is ignored.
        assert!(!authorize_request(
            &keys,
            &make_req(Method::GET, "/api/v1/overview", Some("not_a_vane_key"))
        ));
    }
}
