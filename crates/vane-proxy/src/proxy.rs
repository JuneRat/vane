//! `:8097` — multi-instance Emby/Jellyfin reverse proxy (architecture.md §3).
//!
//! Request flow: route by `Host`/port (default deny) → classify →
//! * `WebSocket` upgrade → raw pass-through;
//! * `OPTIONS` on an intercepted endpoint → `204` + CORS;
//! * `GET/HEAD /Videos/{id}/(stream|original).*` and `/Items/{id}/Download` →
//!   Layer-2 oracle (dialect-specific `Items` lookup with the *client's* token;
//!   no token → 401 without touching upstream) → managed
//!   source → task-scoped `LinkResolver` → single-hop `302`;
//! * `PlaybackInfo` → cache original managed paths; present Jellyfin's managed
//!   direct-play HTTP sources as files so clients build authenticated streams;
//! * everything else (HLS, transcode, …) → transparent pass-through.
//!
//! Invariants (architecture.md §3.2–§3.3):
//! * the stream request is **never** forwarded once a client token is present
//!   but the oracle refused it — Emby's `/stream` does not check library
//!   permissions, so relaying would bypass Layer 2;
//! * a missing mapping is re-fetched through the oracle, never turned into
//!   NAS relay for a managed item;
//! * only requests that omit `MediaSourceId` fall back to the item's default
//!   managed source; an explicit `MediaSourceId` must match exactly.

use std::{collections::HashSet, sync::Arc};
use vane_media::ServerKind;

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use http::request::Parts;
use vane_core::{enums::QuotaClass, ids::TaskId, playback_policy::PlaybackAction};
use vane_media::permission::{ItemLookup, lookup_response, lookup_url};

use crate::{
    ClientIp, LocalPort, MediaServerRoute, ResolveError, ResolveRequest, SharedState,
    access::{self, Action, note},
    auth::{AuthKey, CurrentUser, MediaAction, extract_client_token},
    mapping::{AuthorizedItem, ManagedSource, MappingKey, extract_managed},
    redirect::validate_location,
    upstream::BufferedKind,
};

/// Router bound to the proxy listener (fallback handler owns every path).
/// `listen_port` is attached as [`LocalPort`] for same-port fallback.
pub fn router(state: SharedState, listen_port: u16) -> Router {
    Router::new()
        .fallback(handle)
        .layer(axum::Extension(LocalPort(listen_port)))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::attach_connection_info,
        ))
        .layer(axum::middleware::from_fn_with_state(
            "client",
            crate::record_response,
        ))
        .with_state(state)
}

/// Build the single-hop redirect: `Location` is validated first, then the
/// response carries the no-store and `Vary: User-Agent` headers (§4 #5).
pub fn redirect_response(location: &str) -> Response {
    let Ok(Ok(location)) = validate_location(location).map(|_| HeaderValue::from_str(location))
    else {
        return plain(
            StatusCode::BAD_GATEWAY,
            "refused redirect: location is not a safe absolute URL",
        );
    };
    let mut res = Response::new(Body::empty());
    vane_core::metrics::route("direct_redirect");
    *res.status_mut() = StatusCode::FOUND;
    res.headers_mut().insert(header::LOCATION, location);
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    res.headers_mut()
        .insert(header::VARY, HeaderValue::from_static("user-agent"));
    res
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
    use base64::{Engine, engine::general_purpose::STANDARD};
    let single = |name: HeaderName| {
        let mut values = headers.get_all(name).iter();
        let value = values.next()?.to_str().ok()?.trim();
        values.next().is_none().then_some(value)
    };
    single(header::UPGRADE).is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        && headers
            .get_all(header::CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
        && single(header::SEC_WEBSOCKET_VERSION) == Some("13")
        && single(header::SEC_WEBSOCKET_KEY).is_some_and(|key| {
            key.len() == 24 && STANDARD.decode(key).is_ok_and(|bytes| bytes.len() == 16)
        })
}

/// Container suffixes that mark HLS/DASH segments and playlists.
fn is_streaming_manifest(tail: &str) -> bool {
    let lower = tail.to_ascii_lowercase();
    [".m3u8", ".ts", ".m4s", ".mpd"]
        .iter()
        .any(|e| lower.ends_with(e))
}

fn classify(
    method: &Method,
    path: &str,
    query: &str,
    version: http::Version,
    headers: &HeaderMap,
) -> Disposition {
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
                source_id: crate::query_param(query, "MediaSourceId").map(str::to_owned),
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
            source_id: crate::query_param(query, "MediaSourceId").map(str::to_owned),
            is_download: true,
        };
    }
    if method == Method::GET
        && version == http::Version::HTTP_11
        && matches!(path, "/embywebsocket" | "/socket")
        && is_upgrade(headers)
    {
        return Disposition::Upgrade;
    }
    Disposition::Passthrough
}

/// Classify only playback entry points for access logs. Segments, subtitles,
/// PlaybackInfo, WebSockets and preflights must not flood the normal log.
pub(crate) fn access_kind(req: &Request) -> Option<&'static str> {
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return None;
    }
    match classify(
        req.method(),
        req.uri().path(),
        req.uri().query().unwrap_or(""),
        req.version(),
        req.headers(),
    ) {
        Disposition::Intercept { is_download, .. } => {
            Some(if is_download { "download" } else { "stream" })
        }
        Disposition::Passthrough => {
            let path = req
                .uri()
                .path()
                .strip_prefix("/emby")
                .unwrap_or(req.uri().path());
            let segments: Vec<_> = path.trim_matches('/').split('/').collect();
            (segments.len() == 3
                && segments[0].eq_ignore_ascii_case("Videos")
                && (segments[2].to_ascii_lowercase().ends_with(".m3u8")
                    || segments[2].to_ascii_lowercase().ends_with(".mpd")))
            .then_some("manifest")
        }
        Disposition::Upgrade => None,
    }
}

/// Transcoding knobs whose presence marks a request as progressive transcode.
const TRANSCODE_KNOBS: &[&str] = &[
    "AudioCodec",
    "VideoCodec",
    "SubtitleCodec",
    "TranscodingMaxAudioChannels",
    "AudioBitRate",
    "VideoBitRate",
    "MaxStreamingBitrate",
    "EnableSubtitleInManifest",
];

/// Direct Play: an explicit `Static=true`, or no transcoding knobs at all. An
/// explicit `Static=false` is never Direct Play even without knobs.
fn is_direct_play(query: &str) -> bool {
    if let Some(v) = crate::query_param(query, "Static") {
        return v.eq_ignore_ascii_case("true");
    }
    TRANSCODE_KNOBS
        .iter()
        .all(|k| crate::query_param(query, k).is_none())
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
    let snapshot = parts
        .extensions
        .get::<Arc<crate::ProxySnapshot>>()
        .cloned()
        .unwrap_or_else(|| state.snapshot());
    let Some(server) = snapshot.servers.route(host, local_port) else {
        return note(
            plain(
                StatusCode::NOT_FOUND,
                "unknown media server for this Host/port",
            ),
            Action::Reject,
            "unknown_server",
            None,
        );
    };
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().unwrap_or("").to_owned();
    let response = match classify(&parts.method, &path, &query, parts.version, &parts.headers) {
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
        Disposition::Passthrough => {
            // HLS manifests and segments of a managed item are playback
            // activity too (§5.3): refresh its key in the window.
            if let Some(item) = stream_item(&path) {
                record_item(&state, &server, item).await;
            }
            let observation = if (path.ends_with("/master.m3u8") || path.ends_with("/main.m3u8"))
                && let Some(item) = stream_item(&path)
                && let Some(token) = extract_client_token(&parts)
            {
                Some(
                    state
                        .cached_task(&AuthKey::for_route(&server, &token, item))
                        .await,
                )
            } else {
                None
            };
            let response = passthrough(&state, &server, parts, body).await;
            if response.status().is_success()
                && let Some(task) = observation
            {
                state
                    .usage()
                    .record(server.id, task, crate::usage::Action::Transcode);
            }
            note(
                response,
                Action::Transcode,
                "streaming_manifest",
                observation.flatten(),
            )
        }
    };
    access::server(response, server.id)
}

/// `item` of a `/[emby/]Videos/{id}/…` stream path, when it is one.
fn stream_item(path: &str) -> Option<&str> {
    let p = path.strip_prefix("/emby").unwrap_or(path);
    let mut segs = p.trim_matches('/').split('/');
    (segs.next()?.eq_ignore_ascii_case("Videos"))
        .then_some(segs.next())
        .flatten()
}

/// Refresh a `:8097` item's play_key in the active-playback window when the
/// media server previously reported a managed source for it.
async fn record_item(state: &SharedState, server: &Arc<MediaServerRoute>, item: &str) {
    if let Some(key) = state.playback_hints.get(&hint_key(server, item)).await {
        state.playback().record(&key);
    }
}

fn hint_key(server: &MediaServerRoute, item: &str) -> MappingKey {
    MappingKey {
        routing: server.cache_namespace(),
        server: server.id,
        item: item.to_owned(),
        source: None,
    }
}

async fn passthrough(
    state: &SharedState,
    server: &Arc<MediaServerRoute>,
    parts: Parts,
    body: Body,
) -> Response {
    vane_core::metrics::route("passthrough");
    let headers = parts.headers;
    let upstream = state.upstream();
    let cfg = state.cfg();
    if let Some(item) = is_playback_info(&parts.method, parts.uri.path()) {
        // Remember original managed sources before adapting Jellyfin's
        // client-facing protocol. reqwest does not decompress, so
        // upstream is asked for an identity representation.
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
        let mut resp = match upstream
            .buffered(&parts.method, &url, &headers, body_bytes.to_vec())
            .await
        {
            Ok(r) => r,
            Err(e) => return plain(StatusCode::BAD_GATEWAY, &e),
        };
        if resp.0.is_success()
            && let Ok(mut v) = serde_json::from_slice::<serde_json::Value>(&resp.2)
            && let Some(sources) = v
                .get_mut("MediaSources")
                .and_then(serde_json::Value::as_array_mut)
        {
            let mut changed = false;
            let mut hint = None;
            for s in sources {
                let Some(path) = s.get("Path").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let Some(reference) = extract_managed(&cfg.internal_bases, path) else {
                    continue;
                };
                // The client asked how to play this item: mark it active so a
                // transcode that follows on :19798 is promoted to P0.
                state.playback().record(&reference.play_key);
                hint.get_or_insert(reference.play_key);
                // Jellyfin Web directly opens an Http source's Path, even
                // when it names a Docker-only resolver. File protocol makes
                // it construct /Videos/{id}/stream with Static=true, the
                // exact MediaSourceId and its own api_key instead. Keep the
                // server's compatibility flags and transcode URL unchanged.
                if server.kind == ServerKind::Jellyfin
                    && s.get("Protocol").and_then(serde_json::Value::as_str) == Some("Http")
                    && s.get("SupportsDirectPlay")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                {
                    s["Protocol"] = serde_json::Value::String("File".to_owned());
                    changed = true;
                }
            }
            if let Some(key) = hint {
                state
                    .playback_hints
                    .insert(hint_key(server, &item), key)
                    .await;
            }
            if changed {
                resp.2 = match serde_json::to_vec(&v) {
                    Ok(body) => body,
                    Err(_) => return plain(StatusCode::BAD_GATEWAY, "invalid playback response"),
                };
                // Upstream validators describe the original representation.
                for name in ["etag", "last-modified", "content-md5", "digest"] {
                    resp.1.remove(name);
                }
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

/// Buffered response for an inspected body: the body length is recomputed by
/// `Body::from`, so the upstream `content-length` is dropped.
fn buffered_response(resp: (StatusCode, HeaderMap, Vec<u8>)) -> Response {
    let mut res = Response::new(Body::from(resp.2));
    *res.status_mut() = resp.0;
    for (k, v) in &resp.1 {
        if k != header::CONTENT_LENGTH {
            res.headers_mut().append(k.clone(), v.clone());
        }
    }
    res
}

async fn intercept(
    state: SharedState,
    server: &Arc<MediaServerRoute>,
    parts: Parts,
    body: Body,
    item: String,
    source_id: Option<String>,
    is_download: bool,
) -> Response {
    // No client token: refuse here instead of relaying — and do so *before*
    // any pass-through decision. Emby would answer 401 itself, but Jellyfin
    // 10.10 serves `/Videos/{id}/stream` to anonymous callers (P2-0.2,
    // relaying the media, and even starting a transcode when asked), so an
    // anonymous request must never reach upstream — not through a bare
    // `Static=false` or any other transcode knob, and not as a HEAD probe
    // under `head_passthrough` either.
    let Some(token) = extract_client_token(&parts) else {
        return note(
            plain(StatusCode::UNAUTHORIZED, "missing client token"),
            Action::Reject,
            "missing_token",
            None,
        );
    };
    // The token travels upstream in a dialect-appropriate header; bytes that
    // cannot safely appear in that header are a bogus token.
    let Some(auth_header) = UpstreamAuthHeader::for_server(server.kind, token.expose()) else {
        return note(
            plain(StatusCode::UNAUTHORIZED, "invalid token"),
            Action::Reject,
            "invalid_token",
            None,
        );
    };
    // Transcoded streams and (optionally) HEAD probes pass through untouched.
    let transcode = !is_download && !is_direct_play(parts.uri.query().unwrap_or(""));
    if transcode || (parts.method == Method::HEAD && state.cfg().head_passthrough) {
        // A progressive transcode of a managed item is playback activity:
        // keep its key active (only possible when the mapping is cached,
        // i.e. after a PlaybackInfo or an earlier play).
        record_item(&state, server, &item).await;
        let task = state
            .cached_task(&AuthKey::for_route(server, &token, &item))
            .await;
        let response = passthrough(&state, server, parts, body).await;
        if response.status().is_success() {
            state.usage().record(
                server.id,
                task,
                if transcode {
                    crate::usage::Action::Transcode
                } else {
                    crate::usage::Action::Origin
                },
            );
        }
        return note(
            response,
            if transcode {
                Action::Transcode
            } else {
                Action::Origin
            },
            if transcode {
                "progressive_transcode"
            } else {
                "head_passthrough"
            },
            task,
        );
    }
    let client_ip = parts.extensions.get::<ClientIp>().map(|c| c.0);
    let auth_key = AuthKey::for_route(server, &token, &item);
    let slot = state
        .auth_cache
        .get_with(auth_key.clone(), async { Arc::default() })
        .await;
    let cfg = state.cfg();
    let cached = slot.lock().await.current(cfg.auth_ttl.min(cfg.mapping_ttl));
    let grant = if let Some(grant) = cached
        .as_ref()
        .filter(|g| g.sources.contains_key(&source_id))
    {
        Arc::clone(grant)
    } else {
        let ticket = slot.lock().await.begin();
        let result = oracle_lookup(&state, server, &item, &auth_header).await;
        let mut decision = slot.lock().await;
        match result {
            Ok(lookup) => {
                let Some(item_grant) = authorized_item(&cfg, server, &lookup) else {
                    decision.apply(ticket, None);
                    return note(
                        plain(StatusCode::NOT_FOUND, "invalid managed source"),
                        Action::Reject,
                        "invalid_source",
                        None,
                    );
                };
                let grant = Arc::new(item_grant);
                if !state
                    .auth_cache
                    .get(&auth_key)
                    .await
                    .is_some_and(|entry| Arc::ptr_eq(&entry, &slot))
                    || !decision.apply(ticket, Some(Arc::clone(&grant)))
                {
                    return note(
                        plain(StatusCode::FORBIDDEN, "superseded permission lookup"),
                        Action::Reject,
                        "authorization_lookup",
                        None,
                    );
                }
                let key = hint_key(server, &item);
                if let Some(Some(source)) = grant.sources.get(&None) {
                    state
                        .playback_hints
                        .insert(key, source.play_key.clone())
                        .await;
                } else {
                    state.playback_hints.invalidate(&key).await;
                }
                grant
            }
            Err(resp) => {
                if resp.status().is_client_error() {
                    decision.apply(ticket, None);
                }
                return note(
                    *resp,
                    Action::Reject,
                    "authorization_lookup",
                    cached.and_then(|grant| grant.task),
                );
            }
        }
    };
    let Some(source) = grant.sources.get(&source_id) else {
        return note(
            plain(StatusCode::NOT_FOUND, "media source unavailable"),
            Action::Reject,
            "unknown_source",
            grant.task,
        );
    };
    let Some(m) = source else {
        return note(
            passthrough(&state, server, parts, body).await,
            Action::Origin,
            "unmanaged_source",
            grant.task,
        );
    };
    let allowed: HashSet<TaskId> = match grant.task {
        Some(t) if server.allowed_tasks.contains(&t) => HashSet::from([t]),
        Some(_) => {
            return note(
                plain(
                    StatusCode::NOT_FOUND,
                    "task outside this media server's scope",
                ),
                Action::Reject,
                "task_scope",
                None,
            );
        }
        None => (*server.allowed_tasks).clone(),
    };
    if allowed.is_empty() {
        return note(
            plain(StatusCode::NOT_FOUND, "no authorised task"),
            Action::Reject,
            "empty_scope",
            None,
        );
    }
    let observed_task = (allowed.len() == 1)
        .then(|| allowed.iter().next().copied())
        .flatten();
    let ua = parts
        .headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let cfg = parts
        .extensions
        .get::<Arc<crate::ProxySnapshot>>()
        .map(|snapshot| snapshot.cfg.clone())
        .unwrap_or_else(|| state.cfg());
    // Visibility and source selection are cached per item. Action policy uses
    // a short-TTL per-token `/Users/Me` cache (capped at 30s) so repeated
    // Range/seek requests avoid redundant upstream round-trips while keeping
    // revocation bounded and refusal ordering strict.
    let action = if is_download {
        MediaAction::Download
    } else {
        MediaAction::Play
    };
    let user_policy_ttl = cfg.auth_ttl.min(std::time::Duration::from_secs(30));
    let before = slot.lock().await.refusals(action);
    let user = match authenticated_user(
        &state,
        server,
        &token,
        &auth_header,
        action,
        user_policy_ttl,
    )
    .await
    {
        Ok(user) => user,
        Err(response) => {
            slot.lock().await.refuse(action);
            return note(
                *response,
                Action::Reject,
                "policy_user_lookup",
                observed_task,
            );
        }
    };
    let current = || async {
        state
            .auth_cache
            .get(&auth_key)
            .await
            .is_some_and(|entry| Arc::ptr_eq(&entry, &slot))
            && slot.lock().await.still_current(&grant, action, before)
    };
    let superseded = || {
        note(
            plain(StatusCode::FORBIDDEN, "superseded permission lookup"),
            Action::Reject,
            "authorization_lookup",
            observed_task,
        )
    };
    if !current().await {
        return superseded();
    }
    let client = client_name(&parts);
    if cfg
        .playback_rules
        .action(&client, ua, Some(&user), client_ip)
        == PlaybackAction::Origin
    {
        // The same Layer-2 oracle and task scope were checked above. No CDN request is needed.
        state.playback().record(&m.play_key);
        let response = passthrough(&state, server, parts, body).await;
        if response.status().is_success() {
            state
                .usage()
                .record(server.id, observed_task, crate::usage::Action::Origin);
        }
        return note(response, Action::Origin, "playback_policy", observed_task);
    }
    match state
        .resolver
        .resolve(ResolveRequest {
            driver: m.driver,
            user_id: m.user_id.clone(),
            play_key: &m.play_key,
            media_server_id: Some(server.id),
            allowed_tasks: Some(&allowed),
            user_agent: ua,
            client_ip,
            // A client is playing this right now (§5.3).
            class: QuotaClass::Playback,
        })
        .await
    {
        Ok(link) => {
            // A refusal or a different source may have arrived during resolution.
            if !current().await {
                return superseded();
            }
            // Keep the key in the active-playback window so the media
            // server's follow-up transcode fetches on :19798 rank as P0 too.
            state.playback().record(&m.play_key);
            match cfg.direct_link_rewrites.rewrite(&link.location) {
                Ok(location) => {
                    let response = redirect_response(&location);
                    if response.status() == StatusCode::FOUND {
                        state.usage().record(
                            server.id,
                            observed_task,
                            crate::usage::Action::Redirect,
                        );
                        note(response, Action::Redirect, "direct_play", observed_task)
                    } else {
                        note(response, Action::Reject, "invalid_redirect", observed_task)
                    }
                }
                Err(_) => note(
                    plain(StatusCode::BAD_GATEWAY, "invalid direct link rewrite"),
                    Action::Reject,
                    "invalid_rewrite",
                    observed_task,
                ),
            }
        }
        Err(e) => note(
            plain(
                match e {
                    ResolveError::NotFound | ResolveError::Ambiguous { .. } => {
                        StatusCode::NOT_FOUND
                    }
                    ResolveError::RateLimited => StatusCode::SERVICE_UNAVAILABLE,
                    ResolveError::Upstream(_) => StatusCode::BAD_GATEWAY,
                },
                &e.to_string(),
            ),
            Action::Resolve,
            access::resolve_reason(&e),
            observed_task,
        ),
    }
}

fn client_name(parts: &Parts) -> String {
    for header in ["x-emby-authorization", "authorization"] {
        if let Some(value) = parts.headers.get(header).and_then(|v| v.to_str().ok()) {
            let value = value.strip_prefix("MediaBrowser ").unwrap_or(value);
            for part in value.split(',') {
                if let Some((key, value)) = part.trim().split_once('=')
                    && key.trim().eq_ignore_ascii_case("client")
                {
                    return value.trim().trim_matches('"').to_owned();
                }
            }
        }
    }
    String::new()
}

#[derive(Clone)]
struct UpstreamAuthHeader {
    name: HeaderName,
    value: HeaderValue,
}

impl UpstreamAuthHeader {
    fn for_server(kind: ServerKind, token: &str) -> Option<Self> {
        let (name, value) = vane_media::http::auth_header(kind, token)?;
        Some(Self {
            name: HeaderName::from_bytes(name.as_bytes()).ok()?,
            value: HeaderValue::from_str(&value).ok()?,
        })
    }

    fn insert_into(&self, headers: &mut HeaderMap) {
        headers.insert(self.name.clone(), self.value.clone());
    }
}

/// Query the token's real identity; request UserId parameters never select a user's rule.
/// Active user policies are cached briefly per `(route_namespace, server, token)` to avoid
/// hammering upstream user-policy endpoints on every Range/seek request.
///
/// Dialect difference (verified empirically against Emby 4.9.5.0 and Jellyfin 10.10.7 / 12.4.0):
/// - **Jellyfin**: `GET /Users/Me` with `Authorization: MediaBrowser Token="..."` returns the
///   caller's `UserDto` directly.
/// - **Emby**: `/emby/Users/Me` does not exist (routes to `/Users/{Id}` and returns
///   HTTP 500 `Unrecognized Guid format.`). Emby resolves the caller's authoritative
///   `UserId` via `GET /emby/Sessions?DeviceId={tag}` (using an unforgeable per-token
///   tag derived with a process-random key, rejecting userless server API keys), then
///   reads `GET /emby/Users/{user_id}` and checks exact `Id` equality.
async fn authenticated_user(
    state: &SharedState,
    server: &Arc<MediaServerRoute>,
    token: &vane_core::secret::SecretString,
    auth_header: &UpstreamAuthHeader,
    action: MediaAction,
    ttl: std::time::Duration,
) -> Result<String, Box<Response>> {
    let user_key = crate::auth::UserPolicyKey::for_route(server, token);
    let user_slot = state
        .user_policy_cache
        .get_with(user_key.clone(), async { Arc::default() })
        .await;
    if let Some(cached) = user_slot.lock().await.current(ttl) {
        if !cached.permits(action) {
            return Err(Box::new(plain(
                StatusCode::FORBIDDEN,
                "media action not authorized",
            )));
        }
        return Ok(cached.id.clone());
    }
    let ticket = user_slot.lock().await.begin();
    let user = match fetch_current_user(state, server, token, auth_header).await {
        Ok(user) => user,
        Err(UserLookupError::Refused(status)) => {
            user_slot.lock().await.apply(ticket, None);
            return Err(Box::new(plain(status, "user policy unavailable")));
        }
        Err(UserLookupError::Unavailable) => {
            return Err(Box::new(plain(
                StatusCode::BAD_GATEWAY,
                "cannot verify playback policy user",
            )));
        }
    };
    let cache_entry = user.cacheable().then(|| Arc::new(user.clone()));
    let applied = state
        .user_policy_cache
        .get(&user_key)
        .await
        .is_some_and(|entry| Arc::ptr_eq(&entry, &user_slot))
        && user_slot.lock().await.apply(ticket, cache_entry);
    if !applied {
        return Err(Box::new(plain(
            StatusCode::FORBIDDEN,
            "superseded permission lookup",
        )));
    }
    if !user.permits(action) {
        return Err(Box::new(plain(
            StatusCode::FORBIDDEN,
            "media action not authorized",
        )));
    }
    Ok(user.id)
}

enum UserLookupError {
    Refused(StatusCode),
    Unavailable,
}

async fn fetch_current_user(
    state: &SharedState,
    server: &Arc<MediaServerRoute>,
    token: &vane_core::secret::SecretString,
    auth_header: &UpstreamAuthHeader,
) -> Result<CurrentUser, UserLookupError> {
    let base = server.upstream.as_str().trim_end_matches('/');
    match server.kind {
        ServerKind::Jellyfin => {
            let mut headers = HeaderMap::new();
            auth_header.insert_into(&mut headers);
            let url = format!("{base}/Users/Me");
            let bytes = fetch_user_json(state, &url, headers).await?;
            let user: CurrentUser =
                serde_json::from_slice(&bytes).map_err(|_| UserLookupError::Unavailable)?;
            if !crate::auth::valid_user_id(&user.id) {
                return Err(UserLookupError::Unavailable);
            }
            Ok(user)
        }
        ServerKind::Emby => {
            let tag = state.emby_session_tag(token);
            let mut session_headers = HeaderMap::new();
            auth_header.insert_into(&mut session_headers);
            let emby_auth = HeaderValue::from_str(&format!(
                "MediaBrowser Client=\"Vane\", Device=\"Vane\", DeviceId=\"{tag}\", Version=\"1\""
            ))
            .map_err(|_| UserLookupError::Unavailable)?;
            session_headers.insert(HeaderName::from_static("x-emby-authorization"), emby_auth);
            let session_url = format!("{base}/emby/Sessions?DeviceId={tag}");
            let session_bytes = fetch_user_json(state, &session_url, session_headers).await?;
            let sessions: Vec<crate::auth::EmbySession> =
                serde_json::from_slice(&session_bytes).map_err(|_| UserLookupError::Unavailable)?;
            let [session] = sessions.as_slice() else {
                return Err(UserLookupError::Unavailable);
            };
            if session.device_id.as_deref() != Some(tag.as_str()) {
                return Err(UserLookupError::Unavailable);
            }
            // Server API keys have no UserId on Emby sessions; refuse as non-user identity.
            let Some(uid) = session.user_id.as_deref().filter(|id| !id.is_empty()) else {
                return Err(UserLookupError::Refused(StatusCode::FORBIDDEN));
            };
            if !crate::auth::valid_user_id(uid) {
                return Err(UserLookupError::Unavailable);
            }
            let mut user_headers = HeaderMap::new();
            auth_header.insert_into(&mut user_headers);
            let encoded_uid = percent_encode_path_segment(uid);
            let user_url = format!("{base}/emby/Users/{encoded_uid}");
            let user_bytes = fetch_user_json(state, &user_url, user_headers).await?;
            let user: CurrentUser =
                serde_json::from_slice(&user_bytes).map_err(|_| UserLookupError::Unavailable)?;
            if user.id != uid {
                return Err(UserLookupError::Unavailable);
            }
            Ok(user)
        }
    }
}

async fn fetch_user_json(
    state: &SharedState,
    url: &str,
    headers: HeaderMap,
) -> Result<Vec<u8>, UserLookupError> {
    let (status, _, bytes) = state
        .upstream()
        .get(BufferedKind::User, url, headers)
        .await
        .map_err(|_| UserLookupError::Unavailable)?;
    if matches!(status.as_u16(), 401 | 403 | 404) {
        return Err(UserLookupError::Refused(status));
    }
    if status != StatusCode::OK {
        return Err(UserLookupError::Unavailable);
    }
    Ok(bytes)
}

fn percent_encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Run the Layer-2 oracle with the client's token.
/// `Err` carries the response to return: the media server's refusal is
/// relayed as-is (`401`/`403`/`404`), anything else is `502`. The stream
/// request itself is never forwarded on this path.
async fn oracle_lookup(
    state: &SharedState,
    server: &Arc<MediaServerRoute>,
    item: &str,
    auth_header: &UpstreamAuthHeader,
) -> Result<ItemLookup, Box<Response>> {
    let mut headers = HeaderMap::new();
    auth_header.insert_into(&mut headers);
    let lookup_failed = |e: String| {
        Box::new(plain(
            StatusCode::BAD_GATEWAY,
            &format!("authorization lookup failed: {e}"),
        ))
    };
    match state
        .upstream()
        .get(
            BufferedKind::Item,
            &lookup_url(&server.upstream, server.kind, item),
            headers,
        )
        .await
    {
        Ok((status, _, resp_body)) if status.is_success() => {
            match lookup_response(server.kind, item, &resp_body) {
                Ok(lookup) => {
                    if !lookup.visible() {
                        return Err(Box::new(plain(StatusCode::NOT_FOUND, "forbidden")));
                    }
                    Ok(lookup)
                }
                Err(e) => Err(lookup_failed(e.to_string())),
            }
        }
        Ok((status, _, _)) => {
            let status = match status.as_u16() {
                401 => StatusCode::UNAUTHORIZED,
                403 => StatusCode::FORBIDDEN,
                404 => StatusCode::NOT_FOUND,
                _ => StatusCode::BAD_GATEWAY,
            };
            Err(Box::new(plain(
                status,
                "media server refused the authorization lookup",
            )))
        }
        Err(e) => Err(lookup_failed(e)),
    }
}

fn infer_task(server: &MediaServerRoute, lookup: &ItemLookup) -> Option<TaskId> {
    let host_path = lookup.path().map(|p| {
        server
            .map_item_path_to_host(p)
            .unwrap_or_else(|| p.to_owned())
    });
    host_path.as_deref().and_then(|h| server.infer_task(h))
}

/// Replace all versions together, including explicit local versions.
fn authorized_item(
    cfg: &crate::ProxyConfig,
    server: &MediaServerRoute,
    lookup: &ItemLookup,
) -> Option<AuthorizedItem> {
    let task = infer_task(server, lookup);
    let mut sources = std::collections::HashMap::new();
    let mut first: Option<ManagedSource> = None;
    for src in lookup.sources() {
        let Some(path) = src.path() else {
            continue;
        };
        let reference = extract_managed(&cfg.internal_bases, path);
        if reference.is_none()
            && cfg.internal_bases.iter().any(|base| {
                path.strip_prefix(base.as_str())
                    .is_some_and(|tail| tail.starts_with("/p/"))
            })
        {
            return None;
        }
        let managed = reference.map(|r| ManagedSource {
            driver: r.driver,
            user_id: r.user_id,
            play_key: r.play_key,
            ext: r.ext,
            task,
        });
        if let Some(id) = src.id() {
            sources.insert(Some(id.to_owned()), managed.clone());
        }
        if first.is_none() {
            first = managed;
        }
    }
    sources.insert(None, first);
    Some(AuthorizedItem { task, sources })
}

fn cors_preflight(headers: &HeaderMap) -> Response {
    let origin = headers.get(header::ORIGIN).cloned();
    let requested_headers = headers.get("access-control-request-headers").cloned();
    let mut res = Response::new(Body::empty());
    *res.status_mut() = StatusCode::NO_CONTENT;
    let h = res.headers_mut();
    h.insert(header::VARY, HeaderValue::from_static("Origin"));
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
    if let Some(o) = origin {
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, o);
    }
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        requested_headers.unwrap_or_else(|| {
            HeaderValue::from_static(
                "Authorization, X-Emby-Authorization, X-Emby-Token, X-MediaBrowser-Token, Range, Content-Type",
            )
        }),
    );
    res
}

pub(crate) fn plain(status: StatusCode, msg: &str) -> Response {
    let mut res = Response::new(Body::from(msg.to_owned()));
    *res.status_mut() = status;
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_play_detection_honours_static_and_knobs_case_insensitively() {
        assert!(is_direct_play("Static=true"));
        assert!(is_direct_play("static=TRUE"));
        assert!(is_direct_play(""), "no knobs → Direct Play");
        assert!(
            !is_direct_play("Static=false"),
            "explicit Static=false is transcode"
        );
        assert!(
            !is_direct_play("static=false&"),
            "explicit Static=false is transcode"
        );
        assert!(
            !is_direct_play("videoCodec=h264"),
            "knobs are case-insensitive"
        );
        assert!(!is_direct_play("AudioBitRate=192000"));
        assert!(
            is_direct_play("Static=true&VideoCodec=h264"),
            "Static wins over knobs"
        );
    }

    #[test]
    fn only_complete_handshakes_on_supported_paths_upgrade() {
        let mut h = HeaderMap::new();
        h.insert(header::UPGRADE, HeaderValue::from_static("WebSocket"));
        h.insert(
            header::CONNECTION,
            HeaderValue::from_static("keep-alive, UpGrade"),
        );
        h.insert(
            header::SEC_WEBSOCKET_VERSION,
            HeaderValue::from_static("13"),
        );
        h.insert(
            header::SEC_WEBSOCKET_KEY,
            HeaderValue::from_static("dGhlIHNhbXBsZSBub25jZQ=="),
        );
        fn upgrades(
            method: &Method,
            path: &str,
            version: http::Version,
            headers: &HeaderMap,
        ) -> bool {
            classify(method, path, "", version, headers) == Disposition::Upgrade
        }
        let http11 = http::Version::HTTP_11;
        for path in ["/embywebsocket", "/socket"] {
            assert!(upgrades(&Method::GET, path, http11, &h));
            assert!(!upgrades(&Method::HEAD, path, http11, &h));
            assert!(!upgrades(&Method::GET, path, http::Version::HTTP_2, &h));
        }
        assert!(!upgrades(&Method::GET, "/other", http11, &h));
        for (name, invalid) in [
            (header::CONNECTION, "notupgrade"),
            (header::UPGRADE, "websocket-other"),
            (header::SEC_WEBSOCKET_VERSION, "12"),
            (header::SEC_WEBSOCKET_KEY, "bad-key"),
        ] {
            let mut broken = h.clone();
            broken.remove(&name);
            assert!(!upgrades(&Method::GET, "/socket", http11, &broken));
            broken.insert(name, HeaderValue::from_static(invalid));
            assert!(!upgrades(&Method::GET, "/socket", http11, &broken));
        }
    }

    #[test]
    fn classify_reads_media_source_id_case_insensitively() {
        let h = HeaderMap::new();
        match classify(
            &Method::GET,
            "/Videos/42/stream",
            "mediasourceid=ms-local",
            http::Version::HTTP_11,
            &h,
        ) {
            Disposition::Intercept { source_id, .. } => {
                assert_eq!(source_id.as_deref(), Some("ms-local"))
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            classify(
                &Method::GET,
                "/emby/Videos/42/master.m3u8",
                "",
                http::Version::HTTP_11,
                &h
            ),
            Disposition::Passthrough
        );
    }
}
