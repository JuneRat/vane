//! `:8097` — multi-instance Emby/Jellyfin reverse proxy (architecture.md §3).
//!
//! Request flow: route by `Host`/port (default deny) → classify →
//! * `WebSocket` upgrade → raw pass-through;
//! * `OPTIONS` on an intercepted endpoint → `204` + CORS;
//! * `GET/HEAD /Videos/{id}/(stream|original).*` and `/Items/{id}/Download` →
//!   Layer-2 oracle (`GET /Items?Ids=` with the *client's* token) → managed
//!   source → task-scoped `LinkResolver` → single-hop `302`;
//! * everything else (HLS, transcode, PlaybackInfo, …) → transparent
//!   pass-through, with a read-only mapping side-cache fed by `PlaybackInfo`.

use std::{collections::HashSet, sync::Arc};

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use vane_core::ids::TaskId;

use crate::{
    ClientIp, LocalPort, MediaServerRoute, ResolveError, ResolveRequest, SharedState,
    auth::{
        AuthKey, ItemLookup, LookupUnavailable, extract_client_token, lookup_url, parse_lookup,
    },
    mapping::{ManagedSource, MappingKey, extract_managed},
    redirect::validate_location,
};

/// Router bound to the proxy listener (fallback handler owns every path).
pub fn router(state: SharedState) -> Router {
    Router::new()
        .fallback(handle)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::attach_connection_info,
        ))
        .with_state(state)
}

/// Build the single-hop redirect: `Location` is validated first, then the
/// response carries the no-store and `Vary: User-Agent` headers (§4 #5).
pub fn redirect_response(location: &str) -> Response {
    if let Err(e) = validate_location(location) {
        return plain(StatusCode::BAD_GATEWAY, &format!("refused redirect: {e}"));
    }
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location)
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::VARY, header::USER_AGENT.as_str())
        .body(Body::empty())
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

/// What to do with an incoming request.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Disposition {
    Intercept {
        item: String,
        source_id: Option<String>,
        is_download: bool,
    },
    Upgrade,
    Passthrough,
}

fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn is_upgrade(headers: &HeaderMap) -> bool {
    let upgrade = headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|u| u.to_ascii_lowercase().contains("websocket"));
    let connection = headers
        .get(header::CONNECTION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.to_ascii_lowercase().contains("upgrade"));
    (upgrade && connection) || headers.contains_key("sec-websocket-version")
}

/// Container suffixes that mark HLS/DASH segments and playlists.
fn is_streaming_manifest(tail: &str) -> bool {
    let lower = tail.to_ascii_lowercase();
    [".m3u8", ".ts", ".m4s", ".mpd"]
        .iter()
        .any(|e| lower.ends_with(e))
}

fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .find_map(|kv| {
            kv.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('='))
        })
        .filter(|v| !v.is_empty())
}

fn classify(method: &Method, path: &str, query: &str, headers: &HeaderMap) -> Disposition {
    if is_upgrade(headers) {
        return Disposition::Upgrade;
    }
    let p = path.strip_prefix("/emby").unwrap_or(path);
    let segs: Vec<&str> = p
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let interceptable = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    if interceptable && segs.len() == 3 && eq_ignore_case(segs[0], "Videos") {
        let tail = segs[2];
        let base = tail.split('.').next().unwrap_or("");
        if (eq_ignore_case(base, "stream") || eq_ignore_case(base, "original"))
            && !is_streaming_manifest(tail)
        {
            return Disposition::Intercept {
                item: segs[1].to_owned(),
                source_id: query_param(query, "MediaSourceId").map(str::to_owned),
                is_download: false,
            };
        }
        return Disposition::Passthrough;
    }
    if interceptable
        && segs.len() == 3
        && eq_ignore_case(segs[0], "Items")
        && eq_ignore_case(segs[2], "Download")
    {
        return Disposition::Intercept {
            item: segs[1].to_owned(),
            source_id: query_param(query, "MediaSourceId").map(str::to_owned),
            is_download: true,
        };
    }
    Disposition::Passthrough
}

/// `Static=true`, or no transcoding knobs at all → Direct Play.
fn is_direct_play(query: &str) -> bool {
    if query_param(query, "Static").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return true;
    }
    [
        "AudioCodec",
        "VideoCodec",
        "SubtitleCodec",
        "TranscodingMaxAudioChannels",
        "AudioBitRate",
        "VideoBitRate",
        "MaxStreamingBitrate",
        "EnableSubtitleInManifest",
    ]
    .iter()
    .all(|k| query_param(query, k).is_none())
}

fn is_playback_info(method: &Method, path: &str) -> Option<String> {
    if !matches!(*method, Method::GET | Method::POST) {
        return None;
    }
    let p = path.strip_prefix("/emby").unwrap_or(path);
    let segs: Vec<&str> = p
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    (segs.len() == 3 && eq_ignore_case(segs[0], "Items") && eq_ignore_case(segs[2], "PlaybackInfo"))
        .then(|| segs[1].to_owned())
}

async fn handle(State(state): State<SharedState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let host = parts
        .headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    let local_port = parts.extensions.get::<LocalPort>().map(|p| p.0);
    let Some(server) = state.servers().route(host, local_port) else {
        return plain(
            StatusCode::NOT_FOUND,
            "unknown media server for this Host/port",
        );
    };
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().unwrap_or("").to_owned();
    match classify(&parts.method, &path, &query, &parts.headers) {
        Disposition::Upgrade => match state
            .upstream()
            .websocket_passthrough(server.upstream.as_str(), Request::from_parts(parts, body))
            .await
        {
            Ok(r) => r,
            Err(e) => plain(StatusCode::BAD_GATEWAY, &e),
        },
        Disposition::Intercept {
            item,
            source_id,
            is_download,
        } => {
            if parts.method == Method::OPTIONS {
                return cors_preflight(&parts.headers);
            }
            intercept(
                state.clone(),
                &server,
                parts,
                body,
                item,
                source_id,
                is_download,
            )
            .await
        }
        Disposition::Passthrough => passthrough(&state, &server, parts, body).await,
    }
}

fn hop_headers_strip(headers: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (k, v) in headers {
        if !matches!(
            k.as_str(),
            "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "host"
                | "content-length"
        ) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

async fn passthrough(
    state: &SharedState,
    server: &Arc<MediaServerRoute>,
    parts: http::request::Parts,
    body: Body,
) -> Response {
    let headers = hop_headers_strip(&parts.headers);
    let upstream = state.upstream();
    if let Some(item) = is_playback_info(&parts.method, parts.uri.path()) {
        // Conservative mode: pass through untouched, but remember managed sources.
        let uri: axum::http::Uri = parts.uri.clone();
        let body_bytes = match axum::body::to_bytes(body, 4 * 1024 * 1024).await {
            Ok(b) => b,
            Err(e) => return plain(StatusCode::BAD_REQUEST, &e.to_string()),
        };
        let url = format!(
            "{}{}",
            server.upstream.as_str().trim_end_matches('/'),
            uri.path_and_query()
                .map_or_else(|| uri.path().to_owned(), |pq| pq.as_str().to_owned())
        );
        let resp = match upstream
            .buffered(&parts.method, &url, &headers, body_bytes.to_vec())
            .await
        {
            Ok(r) => r,
            Err(e) => return plain(StatusCode::BAD_GATEWAY, &e),
        };
        if resp.0.is_success()
            && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&resp.2)
            && let Some(sources) = v.get("MediaSources").and_then(serde_json::Value::as_array)
        {
            for s in sources {
                let Some(path) = s.get("Path").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let Some((driver, play_key, ext)) =
                    extract_managed(&state.cfg.internal_bases, path)
                else {
                    continue;
                };
                let key = MappingKey {
                    server: server.id,
                    item: item.clone(),
                    source: s
                        .get("Id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                };
                state
                    .mapping_cache()
                    .insert(
                        key,
                        ManagedSource {
                            driver,
                            play_key,
                            ext,
                            task: None,
                            raw_url: path.to_owned(),
                        },
                    )
                    .await;
            }
        }
        return buffered_response(resp);
    }
    match upstream
        .passthrough(
            server.upstream.as_str(),
            parts.method.clone(),
            &parts.uri,
            headers,
            body,
        )
        .await
    {
        Ok(r) => r,
        Err(e) => plain(StatusCode::BAD_GATEWAY, &e),
    }
}

fn buffered_response(resp: (StatusCode, HeaderMap, Vec<u8>)) -> Response {
    let mut b = Response::builder().status(resp.0);
    for (k, v) in &resp.1 {
        if !matches!(
            k.as_str(),
            "connection" | "keep-alive" | "transfer-encoding" | "upgrade" | "content-length"
        ) {
            b = b.header(k.clone(), v.clone());
        }
    }
    b.body(Body::from(resp.2))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

async fn intercept(
    state: SharedState,
    server: &Arc<MediaServerRoute>,
    parts: http::request::Parts,
    body: Body,
    item: String,
    source_id: Option<String>,
    is_download: bool,
) -> Response {
    // Transcoded streams and (optionally) HEAD probes pass through untouched.
    if (!is_download && !is_direct_play(parts.uri.query().unwrap_or("")))
        || (parts.method == Method::HEAD && state.cfg.head_passthrough)
    {
        return passthrough(&state, server, parts, body).await;
    }
    // No client token → never a 302; let the upstream answer (401) itself.
    let Some(token) = extract_client_token(&parts) else {
        return passthrough(&state, server, parts, body).await;
    };
    let client_ip = parts.extensions.get::<ClientIp>().map(|c| c.0);
    let auth_key = AuthKey::new(server.id, &token, &item);
    let mut inferred_task: Option<Option<TaskId>> = state.auth_cache().get(&auth_key).await;
    if inferred_task.is_none() {
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("x-emby-token"),
            HeaderValue::from_str(token.expose()).unwrap_or_else(|_| HeaderValue::from_static("")),
        );
        match state
            .upstream()
            .get(&lookup_url(&server.upstream, &item), headers)
            .await
        {
            Ok((status, _, resp_body)) if status.is_success() => match parse_lookup(&resp_body) {
                Ok(lookup) => {
                    if !lookup.visible {
                        return plain(StatusCode::NOT_FOUND, "forbidden");
                    }
                    inferred_task = Some(remember_lookup(&state, server, &item, &lookup).await);
                    state
                        .auth_cache()
                        .insert(auth_key, inferred_task.unwrap_or(None))
                        .await;
                }
                Err(LookupUnavailable(e)) => return plain(StatusCode::BAD_GATEWAY, &e),
            },
            _ => return passthrough(&state, server, parts, body).await,
        }
    }
    // Authorized. Resolve the managed source the client selected.
    let key = MappingKey {
        server: server.id,
        item: item.clone(),
        source: source_id.clone(),
    };
    let mut managed = state.mapping_cache().get(&key).await;
    if managed.is_none() && source_id.is_some() {
        managed = state
            .mapping_cache()
            .get(&MappingKey {
                server: server.id,
                item: item.clone(),
                source: None,
            })
            .await;
    }
    let Some(m) = managed else {
        // Not a Vane-managed item (local file or foreign .strm): pass through.
        return passthrough(&state, server, parts, body).await;
    };
    let allowed: HashSet<TaskId> = match inferred_task.flatten() {
        Some(t) if server.allowed_tasks.contains(&t) => HashSet::from([t]),
        Some(_) => {
            return plain(
                StatusCode::NOT_FOUND,
                "task outside this media server's scope",
            );
        }
        None => (*server.allowed_tasks).clone(),
    };
    if allowed.is_empty() {
        return plain(StatusCode::NOT_FOUND, "no authorised task");
    }
    let ua = parts
        .headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    match state
        .resolver
        .resolve(ResolveRequest {
            driver: m.driver,
            play_key: &m.play_key,
            allowed_tasks: Some(&allowed),
            user_agent: ua,
            client_ip,
        })
        .await
    {
        Ok(link) => redirect_response(&link.location),
        Err(e) => plain(
            match e {
                ResolveError::NotFound | ResolveError::Ambiguous { .. } => StatusCode::NOT_FOUND,
                ResolveError::RateLimited => StatusCode::SERVICE_UNAVAILABLE,
                ResolveError::Upstream(_) => StatusCode::BAD_GATEWAY,
            },
            &e.to_string(),
        ),
    }
}

/// Feed the mapping cache from an oracle response and return the inferred task.
/// Also stores the first managed source under the `None` source key so clients
/// that omit `MediaSourceId` still resolve.
async fn remember_lookup(
    state: &SharedState,
    server: &Arc<MediaServerRoute>,
    item: &str,
    lookup: &ItemLookup,
) -> Option<TaskId> {
    let host_path = lookup.path.as_deref().map(|p| {
        server
            .map_item_path_to_host(p)
            .unwrap_or_else(|| p.to_owned())
    });
    let task = host_path.as_deref().and_then(|h| server.infer_task(h));
    let mut first: Option<ManagedSource> = None;
    for src in &lookup.sources {
        let Some(path) = src.path.as_deref() else {
            continue;
        };
        let Some((driver, play_key, ext)) = extract_managed(&state.cfg.internal_bases, path) else {
            continue;
        };
        let managed = ManagedSource {
            driver,
            play_key,
            ext,
            task,
            raw_url: path.to_owned(),
        };
        state
            .mapping_cache()
            .insert(
                MappingKey {
                    server: server.id,
                    item: item.to_owned(),
                    source: src.id.clone(),
                },
                managed.clone(),
            )
            .await;
        if first.is_none() {
            first = Some(managed);
        }
    }
    if let Some(first) = first {
        state
            .mapping_cache()
            .insert(
                MappingKey {
                    server: server.id,
                    item: item.to_owned(),
                    source: None,
                },
                first,
            )
            .await;
    }
    task
}

fn cors_preflight(headers: &HeaderMap) -> Response {
    let origin = headers.get(header::ORIGIN).cloned();
    let requested_headers = headers.get("access-control-request-headers").cloned();
    let mut b = Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(header::VARY, "Origin")
        .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
        .header(header::ACCESS_CONTROL_MAX_AGE, "600");
    b = match origin {
        Some(o) => b.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, o),
        None => b,
    };
    b = b.header(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        requested_headers.unwrap_or_else(|| HeaderValue::from_static("Authorization, X-Emby-Authorization, X-Emby-Token, X-MediaBrowser-Token, Range, Content-Type")),
    );
    b.body(Body::empty())
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

pub(crate) fn plain(status: StatusCode, msg: &str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(msg.to_owned()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}
