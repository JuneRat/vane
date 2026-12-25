//! One pinned destination per restricted key. No general account browsing.
use super::*;
use api_keys::StoredApiKey;
use axum::Extension;
use serde_json::{Value, json};
use vane_db::repos::push::{self, Claim};
use vane_drivers::downloads::OfflineLinks;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    account_id: Uuid,
    target: String,
    directory_id: String,
    #[serde(default)]
    use_default: bool,
}
impl Grant {
    pub(super) async fn validate(&self, app: &App) -> ApiResult<FileId> {
        let invalid = || ApiError::bad_request("推送目标无效、已停用或超出授权范围");
        let account = AccountId::from_uuid(self.account_id);
        let row = account_repo::get(&app.pool, account)
            .await?
            .ok_or_else(invalid)?;
        if row.status != AccountStatus::Active.as_str()
            || app.provider(&row.driver_kind).downloads.is_none()
        {
            return Err(invalid());
        }
        let (kind, id) = self.target.split_once(':').ok_or_else(invalid)?;
        let dir = FileId::new(&self.directory_id).map_err(|_| invalid())?;
        if kind == "dir" {
            if id != dir.as_str() {
                return Err(invalid());
            }
        } else if push::directory(
            &app.pool,
            self.account_id,
            kind,
            id.parse().map_err(|_| invalid())?,
        )
        .await?
        .as_deref()
            != Some(dir.as_str())
        {
            return Err(invalid());
        }
        Ok(dir)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Submission {
    target: Option<String>,
    urls: Vec<String>,
}

pub(super) async fn targets(
    State(state): State<Arc<AdminState>>,
    Extension(key): Extension<StoredApiKey>,
) -> ApiResult<Json<Value>> {
    let g = key.push.ok_or_else(ApiError::unauthorized)?;
    g.validate(&state.app).await?;
    Ok(Json(json!({"targets":[g]})))
}
pub(super) async fn submit(
    State(state): State<Arc<AdminState>>,
    Extension(key): Extension<StoredApiKey>,
    headers: axum::http::HeaderMap,
    body: Result<Json<Submission>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("无效的推送请求"))?;
    let g = key.push.ok_or_else(ApiError::unauthorized)?;
    if !match body.target.as_deref() {
        Some(t) => t == g.target,
        None => g.use_default,
    } {
        return Err(ApiError::bad_request("请指定已授权的推送目标"));
    }
    let app = &state.app;
    let dir = g.validate(app).await?;
    let n = body.urls.len();
    let content = serde_json::to_vec(&(&g.target, &body.urls))
        .map_err(|_| ApiError::bad_request("无效的推送内容"))?;
    let links = OfflineLinks::new(body.urls, dir.clone())
        .map_err(|_| ApiError::bad_request("链接无效、重复或超出数量限制"))?;
    let unknown = || json!({"results":(0..n).map(|index|json!({"index":index,"status":"unknown","message":"请先核对原下载任务，勿重复提交"})).collect::<Vec<_>>()});
    let mut ids = headers.get_all("idempotency-key").iter();
    let request = ids.next().map(|v| blake3::hash(v.as_bytes()));
    if let Some(hash) = request {
        if ids.next().is_some()
            || !headers["idempotency-key"]
                .to_str()
                .is_ok_and(|s| !s.trim().is_empty() && s.len() <= 128)
        {
            return Err(ApiError::bad_request("无效的 Idempotency-Key"));
        }
        match push::claim(
            &app.pool,
            key.id,
            hash.as_bytes(),
            blake3::hash(&content).as_bytes(),
        )
        .await?
        {
            Claim::Owner => {}
            Claim::Conflict => return Err(ApiError::conflict("幂等标识已用于其他内容")),
            Claim::Previous(value) => return Ok(Json(value.unwrap_or_else(unknown))),
        }
    }
    let outcome = async {
        directories::resolve(app, AccountId::from_uuid(g.account_id), &dir).await?;
        g.validate(app).await?;
        if !app
            .operator
            .overrides
            .load()
            .api_keys
            .iter()
            .any(|k| k.id == key.id && k.revoked_at.is_none())
        {
            return Err(ApiError::unauthorized());
        }
        offline_tasks::submit_links(app, g.account_id, links).await
    }
    .await;
    let result = match outcome {
        Ok(mut data) => {
            if let Some(items) = data["results"].as_array_mut() {
                for item in items {
                    item["status"] = json!(if item["success"] == true {
                        "accepted"
                    } else {
                        "failed"
                    });
                }
            }
            data
        }
        Err(e) if e.code == "offline_outcome_unknown" => unknown(),
        Err(e) => {
            json!({"results":(0..n).map(|index|json!({"index":index,"status":"failed","code":e.code})).collect::<Vec<_>>()})
        }
    };
    if let Some(hash) = request {
        push::finish(&app.pool, key.id, hash.as_bytes(), &result).await?;
    }
    Ok(Json(result))
}
