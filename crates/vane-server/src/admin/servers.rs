use super::*;

// --------------------------------------------------------- media servers

#[derive(Serialize)]
pub(super) struct PrefixMapOut {
    pub(super) container: String,
    pub(super) host: String,
}

#[derive(Deserialize)]
pub(super) struct PrefixMapIn {
    pub(super) container: String,
    pub(super) host: String,
}

#[derive(Serialize)]
pub(super) struct MediaServerOut {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) server_kind: String,
    pub(super) upstream_url: String,
    pub(super) route_host: Option<String>,
    #[serde(default)]
    pub(super) resolver_host: Option<String>,
    #[serde(default)]
    pub(super) resolver_allow_cidrs: Vec<String>,
    pub(super) listen_port: Option<u16>,
    pub(super) path_prefix_map: Vec<PrefixMapOut>,
    pub(super) enabled: bool,
    pub(super) bound_tasks: Vec<Uuid>,
}

pub(super) async fn server_out(
    pool: &sqlx::PgPool,
    row: MediaServerRow,
) -> ApiResult<MediaServerOut> {
    let bound = media_servers::task_ids_for_server(pool, MediaServerId::from_uuid(row.id)).await?;
    server_snapshot(row, bound)
}
pub(super) fn server_snapshot(row: MediaServerRow, bound: Vec<Uuid>) -> ApiResult<MediaServerOut> {
    let map: Vec<PrefixMapOut> = vane_db::json::path_prefix_map_from_value(&row.path_prefix_map)
        .map_err(|e| ApiError::internal(e.to_string()))?
        .iter()
        .map(|m| PrefixMapOut {
            container: m.container().to_owned(),
            host: m.host().to_owned(),
        })
        .collect();
    Ok(MediaServerOut {
        id: row.id,
        name: row.name,
        server_kind: row.server_kind,
        upstream_url: row.upstream_url,
        route_host: row.route_host,
        resolver_host: row.resolver_host,
        resolver_allow_cidrs: serde_json::from_value::<Vec<vane_core::isolation::ResolverCidr>>(
            row.resolver_allow_cidrs,
        )
        .map_err(|_| ApiError::internal("invalid resolver CIDRs"))?
        .iter()
        .map(ToString::to_string)
        .collect(),
        listen_port: row.listen_port.and_then(|p| u16::try_from(p).ok()),
        path_prefix_map: map,
        enabled: row.enabled,
        bound_tasks: bound,
    })
}

pub(super) async fn servers_list(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<Vec<MediaServerOut>>> {
    let rows = media_servers::list(&state.app.pool).await?;
    let bindings = vane_db::repos::console::bindings(&state.app.pool).await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| {
                let bound = bindings
                    .iter()
                    .filter(|b| b.media_server_id == r.id)
                    .map(|b| b.task_id)
                    .collect();
                server_snapshot(r, bound)
            })
            .collect::<ApiResult<_>>()?,
    ))
}
pub(super) async fn server_get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<MediaServerOut>> {
    let row = media_servers::get(&state.app.pool, MediaServerId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("media server"))?;
    Ok(Json(server_out(&state.app.pool, row).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MediaServerCreate {
    pub(super) name: String,
    pub(super) server_kind: String,
    pub(super) upstream_url: String,
    pub(super) api_key: String,
    #[serde(default)]
    pub(super) route_host: Option<String>,
    #[serde(default)]
    pub(super) resolver_host: Option<String>,
    #[serde(default)]
    pub(super) resolver_allow_cidrs: Vec<String>,
    #[serde(default)]
    pub(super) listen_port: Option<u16>,
    #[serde(default)]
    pub(super) path_prefix_map: Vec<PrefixMapIn>,
    #[serde(default = "default_true")]
    pub(super) enabled: bool,
}

pub(super) fn default_true() -> bool {
    true
}

pub(super) fn parse_resolver_cidrs(
    raw: Vec<String>,
) -> ApiResult<Vec<vane_core::isolation::ResolverCidr>> {
    raw.iter()
        .map(|value| {
            vane_core::isolation::ResolverCidr::new(value)
                .map_err(|e| ApiError::bad_request(e.to_string()))
        })
        .collect()
}

pub(super) fn parse_prefix_map(map: Vec<PrefixMapIn>) -> ApiResult<Vec<PathPrefixMapping>> {
    map.into_iter()
        .map(|m| {
            PathPrefixMapping::new(&m.container, &m.host)
                .map_err(|e| ApiError::bad_request(e.to_string()))
        })
        .collect()
}

pub(super) async fn servers_create(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<MediaServerCreate>,
) -> ApiResult<(StatusCode, Json<MediaServerOut>)> {
    let kind = parse_enum::<ServerKind>(&body.server_kind)?;
    let server = MediaServer::register(
        &body.name,
        kind,
        UpstreamUrl::new(&body.upstream_url).map_err(|e| ApiError::bad_request(e.to_string()))?,
        SecretString::new(body.api_key),
        body.route_host.as_deref(),
        body.listen_port,
        parse_prefix_map(body.path_prefix_map)?,
    )
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    // `register` always enables; honour an explicit `enabled = false`.
    let server = MediaServer::rehydrate(MediaServerParams {
        id: server.id(),
        name: server.name().to_owned(),
        server_kind: server.server_kind(),
        upstream_url: server.upstream_url().clone(),
        api_key: server.api_key().clone(),
        route_host: server.route_host().map(str::to_owned),
        resolver_host: body.resolver_host,
        resolver_allow_cidrs: parse_resolver_cidrs(body.resolver_allow_cidrs)?,
        listen_port: server.listen_port(),
        path_prefix_map: server.path_prefix_map().to_vec(),
        enabled: body.enabled,
    })
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let row = media_servers::insert(&state.app.pool, &server, &state.app.key).await?;
    reload_after_save(&state.app).await?;
    Ok((
        StatusCode::CREATED,
        Json(server_out(&state.app.pool, row).await?),
    ))
}

#[derive(Deserialize, Serialize)]
pub(super) struct Library {
    #[serde(rename(deserialize = "Id"))]
    pub(super) id: String,
    #[serde(rename(deserialize = "Name"))]
    pub(super) name: String,
}

#[derive(Deserialize)]
pub(super) struct LibraryList {
    #[serde(rename = "Items")]
    pub(super) items: Vec<Library>,
}

pub(super) async fn fetch_libraries(state: &AdminState, id: Uuid) -> ApiResult<Vec<Library>> {
    let row = media_servers::get(&state.app.pool, MediaServerId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("media server"))?;
    let server = row.into_domain(&state.app.key)?;
    read_libraries(
        &state.http,
        server.server_kind(),
        server.upstream_url(),
        server.api_key(),
    )
    .await
}

#[derive(Deserialize)]
pub(super) struct Probe {
    server_kind: String,
    upstream_url: String,
    api_key: String,
}

pub(super) async fn probe(
    State(state): State<Arc<AdminState>>,
    Json(input): Json<Probe>,
) -> ApiResult<Json<Vec<Library>>> {
    let kind = parse_enum::<ServerKind>(&input.server_kind)?;
    let url = UpstreamUrl::new(&input.upstream_url)
        .map_err(|_| ApiError::bad_request("请检查媒体服务器地址"))?;
    if input.api_key.trim().is_empty() {
        return Err(ApiError::bad_request("请填写服务器 API Key"));
    }
    read_libraries(&state.http, kind, &url, &SecretString::new(input.api_key))
        .await
        .map(Json)
}

async fn read_libraries(
    http: &reqwest::Client,
    kind: ServerKind,
    upstream: &UpstreamUrl,
    key: &SecretString,
) -> ApiResult<Vec<Library>> {
    let prefix = if kind == ServerKind::Emby {
        "/emby"
    } else {
        ""
    };
    let url = format!(
        "{}{prefix}/Library/MediaFolders",
        upstream.as_str().trim_end_matches('/')
    );
    let failure = || {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "media_server_unavailable",
            "媒体库响应无效，请检查服务器类型、地址和反向代理路径",
        )
    };
    let (auth_name, auth_value) = vane_media::http::auth_header(kind, key.expose())
        .ok_or_else(|| ApiError::bad_request("服务器 API Key 包含非法字符"))?;
    let mut response = http
        .get(url)
        .header(auth_name, auth_value)
        .send()
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "media_server_unreachable",
                "无法连接媒体服务器，请检查上游地址、端口、网络与证书",
            )
        })?;
    let status = response.status().as_u16();
    if matches!(status, 401 | 403) {
        let hint = if status == 401 {
            "认证被拒绝，请核对控制台签发的 API Key、接口地址和反代认证头"
        } else {
            "没有读取媒体库的权限，请检查服务器授权与反代访问策略"
        };
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "media_server_unauthorized",
            format!("媒体服务器已连接（{status}）。{hint}"),
        ));
    }
    if !response.status().is_success() {
        return Err(failure());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
        if body.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(failure());
        }
        body.extend_from_slice(&chunk);
    }
    let data: LibraryList = serde_json::from_slice(&body).map_err(|_| failure())?;
    Ok(data.items)
}

pub(super) async fn libraries(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Library>>> {
    Ok(Json(fetch_libraries(&state, id).await?))
}

pub(super) async fn test_server(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    let libraries = fetch_libraries(&state, id).await?;
    Ok(Json(
        serde_json::json!({"connected":true,"libraries":libraries.len()}),
    ))
}

/// `Option<Option<T>>` PATCH semantics: absent = keep, `null` = clear.
pub(super) fn double_option<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    let v = Option::<T>::deserialize(d)?;
    Ok(Some(v))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MediaServerPatch {
    pub(super) name: Option<String>,
    pub(super) server_kind: Option<String>,
    pub(super) upstream_url: Option<String>,
    pub(super) api_key: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub(super) route_host: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub(super) resolver_host: Option<Option<String>>,
    pub(super) resolver_allow_cidrs: Option<Vec<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub(super) listen_port: Option<Option<u16>>,
    pub(super) path_prefix_map: Option<Vec<PrefixMapIn>>,
    pub(super) enabled: Option<bool>,
}

pub(super) async fn server_patch(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<MediaServerPatch>,
) -> ApiResult<Json<MediaServerOut>> {
    let mid = MediaServerId::from_uuid(id);
    let mut tx = state.app.pool.begin().await.map_err(DbError::from)?;
    let row = media_servers::get_for_update(&mut tx, mid)
        .await?
        .ok_or_else(|| ApiError::not_found("media server"))?;
    let current = row.into_domain(&state.app.key)?;
    let kind = match &body.server_kind {
        Some(k) => parse_enum::<ServerKind>(k)?,
        None => current.server_kind(),
    };
    let updated = MediaServer::rehydrate(MediaServerParams {
        id: mid,
        name: body.name.unwrap_or_else(|| current.name().to_owned()),
        server_kind: kind,
        upstream_url: match &body.upstream_url {
            Some(u) => UpstreamUrl::new(u).map_err(|e| ApiError::bad_request(e.to_string()))?,
            None => current.upstream_url().clone(),
        },
        api_key: body
            .api_key
            .map(SecretString::new)
            .unwrap_or_else(|| current.api_key().clone()),
        route_host: match body.route_host {
            Some(v) => v,
            None => current.route_host().map(str::to_owned),
        },
        resolver_host: body
            .resolver_host
            .unwrap_or_else(|| current.resolver_host().map(str::to_owned)),
        resolver_allow_cidrs: match body.resolver_allow_cidrs {
            Some(raw) => parse_resolver_cidrs(raw)?,
            None => current.resolver_allow_cidrs().to_vec(),
        },
        listen_port: match body.listen_port {
            Some(v) => v,
            None => current.listen_port(),
        },
        path_prefix_map: match body.path_prefix_map {
            Some(m) => parse_prefix_map(m)?,
            None => current.path_prefix_map().to_vec(),
        },
        enabled: body.enabled.unwrap_or(current.enabled()),
    })
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    if !media_servers::update(&mut *tx, &updated, &state.app.key).await? {
        return Err(ApiError::not_found("media server"));
    }
    tx.commit().await.map_err(DbError::from)?;
    reload_after_save(&state.app).await?;
    let row = media_servers::get(&state.app.pool, mid)
        .await?
        .ok_or_else(|| ApiError::not_found("media server"))?;
    Ok(Json(server_out(&state.app.pool, row).await?))
}

pub(super) async fn server_delete(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    if !media_servers::delete(&state.app.pool, MediaServerId::from_uuid(id)).await? {
        return Err(ApiError::not_found("media server"));
    }
    reload_after_save(&state.app).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, path},
    };
    #[tokio::test]
    async fn probe_checks_authenticated_library_access_without_echoing_secrets() {
        for (kind, endpoint, header_name, header_value) in [
            (
                ServerKind::Jellyfin,
                "/Library/MediaFolders",
                "Authorization",
                "MediaBrowser Token=\"fixture-key\"",
            ),
            (
                ServerKind::Emby,
                "/emby/Library/MediaFolders",
                "X-Emby-Token",
                "fixture-key",
            ),
        ] {
            for status in [200, 401, 403] {
                let mock = MockServer::start().await;
                Mock::given(path(endpoint))
                    .and(header(header_name, header_value))
                    .respond_with(
                        ResponseTemplate::new(status)
                            .set_body_json(serde_json::json!({"Items":[]})),
                    )
                    .expect(1)
                    .mount(&mock)
                    .await;
                let result = read_libraries(
                    &reqwest::Client::new(),
                    kind,
                    &UpstreamUrl::new(&mock.uri()).unwrap(),
                    &SecretString::new("fixture-key"),
                )
                .await;
                if status == 200 {
                    assert!(result.unwrap().is_empty());
                } else {
                    let err = result.err().unwrap();
                    assert!(err.message.contains(&status.to_string()));
                    assert!(!err.message.contains("fixture-key"));
                }
            }
        }
        let mock = MockServer::start().await;
        let bad_key = "bad\"secret";
        let err = read_libraries(
            &reqwest::Client::new(),
            ServerKind::Jellyfin,
            &UpstreamUrl::new(&mock.uri()).unwrap(),
            &SecretString::new(bad_key),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert!(!err.message.contains(bad_key));
        assert!(mock.received_requests().await.unwrap().is_empty());
    }
}
