use super::*;
use vane_core::node::NodeId;
use vane_db::repos::proxy_grants as repo;

fn node(raw: &str) -> ApiResult<NodeId> {
    NodeId::new(raw).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_node",
            "invalid proxy identity",
        )
    })
}
fn scope(ids: &[Uuid]) -> ApiResult<()> {
    vane_core::node::ProxyGrant::new(
        NodeId::for_role(vane_core::node::NodeRole::Proxy),
        true,
        1,
        ids.to_vec(),
    )
    .map_err(|_| ApiError::bad_request("invalid proxy instance scope"))?;
    Ok(())
}
fn token() -> String {
    let bytes: [u8; 32] = rand::random();
    format!(
        "vane_proxy_{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Create {
    node_id: String,
    server_ids: Vec<Uuid>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Replace {
    generation: i64,
    enabled: bool,
    server_ids: Vec<Uuid>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rotate {
    generation: i64,
}
pub(super) async fn list(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<Vec<repo::Grant>>> {
    Ok(Json(repo::list(&state.app.pool).await?))
}
pub(super) async fn create(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<Create>,
) -> ApiResult<Response> {
    scope(&body.server_ids)?;
    let node = node(&body.node_id)?;
    let token = token();
    repo::create(
        &state.app.pool,
        &node,
        &blake3::hash(token.as_bytes()).to_hex(),
        &body.server_ids,
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({"node_id":node,"generation":1,"token":token})),
    )
        .into_response())
}
pub(super) async fn replace(
    State(state): State<Arc<AdminState>>,
    Path(raw): Path<String>,
    Json(body): Json<Replace>,
) -> ApiResult<StatusCode> {
    scope(&body.server_ids)?;
    if body.generation < 1 {
        return Err(ApiError::bad_request("invalid proxy generation"));
    }
    if !repo::replace(
        &state.app.pool,
        &node(&raw)?,
        body.generation,
        body.enabled,
        &body.server_ids,
    )
    .await?
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "proxy_generation_changed",
            "proxy grant changed or is missing",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}
pub(super) async fn rotate(
    State(state): State<Arc<AdminState>>,
    Path(raw): Path<String>,
    Json(body): Json<Rotate>,
) -> ApiResult<Response> {
    if body.generation < 1 {
        return Err(ApiError::bad_request("invalid proxy generation"));
    }
    let node = node(&raw)?;
    let token = token();
    if !repo::rotate(
        &state.app.pool,
        &node,
        body.generation,
        &blake3::hash(token.as_bytes()).to_hex(),
    )
    .await?
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "proxy_generation_changed",
            "proxy grant changed or is missing",
        ));
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({"node_id":node,"generation":body.generation+1,"token":token})),
    )
        .into_response())
}
