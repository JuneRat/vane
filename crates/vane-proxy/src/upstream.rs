//! Upstream transport: reqwest for ordinary pass-through (streaming both ways,
//! redirects disabled) and a rustls-backed hyper client for WebSocket upgrades so the
//! switched protocols can be piped end to end.

use std::time::Duration;

use axum::body::Body;
use bytes::Bytes;
use tokio::time::timeout;

use http_body_util::Empty;
use hyper::{StatusCode, body::Incoming};
use hyper_util::rt::TokioExecutor;
use vane_core::admin_session::{CLIENT_HEADER, COOKIE_NAME, CSRF_HEADER};

/// Management credentials must never reach a media server, including when
/// browsers share a host across the management and playback ports.
fn client_header(name: &http::HeaderName, value: &http::HeaderValue) -> Option<http::HeaderValue> {
    if name == CSRF_HEADER || name == CLIENT_HEADER {
        return None;
    }
    if name != http::header::COOKIE {
        return Some(value.clone());
    }
    let pairs: Vec<_> = value.as_bytes().split(|b| *b == b';').collect();
    let reserved = |pair: &&[u8]| {
        pair.split(|b| *b == b'=')
            .next()
            .is_some_and(|name| name.trim_ascii() == COOKIE_NAME.as_bytes())
    };
    if !pairs.iter().any(reserved) {
        return Some(value.clone());
    }
    let mut filtered = Vec::new();
    for pair in pairs.iter().filter(|pair| !reserved(pair)) {
        let pair = pair.trim_ascii();
        if pair.is_empty() {
            continue;
        }
        if !filtered.is_empty() {
            filtered.extend_from_slice(b"; ");
        }
        filtered.extend_from_slice(pair);
    }
    if filtered.is_empty() {
        None
    } else {
        http::HeaderValue::from_bytes(&filtered).ok()
    }
}

fn cookie_safe_response(headers: &http::HeaderMap) -> http::HeaderMap {
    let mut filtered = http::HeaderMap::new();
    for (name, value) in headers {
        let reserved = name == http::header::SET_COOKIE
            && value
                .as_bytes()
                .split(|b| *b == b'=')
                .next()
                .is_some_and(|name| name.trim_ascii() == COOKIE_NAME.as_bytes());
        if !reserved {
            filtered.append(name.clone(), value.clone());
        }
    }
    filtered
}

// Consult every original Connection line even after the fixed fields were stripped.
// Parse byte slices independently so one malformed token cannot hide later names.
fn strip_connection_options(original: &http::HeaderMap, filtered: &mut http::HeaderMap) {
    for line in original.get_all(http::header::CONNECTION) {
        for token in line.as_bytes().split(|b| *b == b',') {
            if let Ok(name) = http::HeaderName::from_bytes(token.trim_ascii()) {
                filtered.remove(name);
            }
        }
    }
}

fn media_response_headers(headers: &http::HeaderMap) -> http::HeaderMap {
    let mut filtered = cookie_safe_response(headers);
    for name in HOP_BY_HOP {
        filtered.remove(*name);
    }
    strip_connection_options(headers, &mut filtered);
    filtered
}

fn media_request_headers(headers: &http::HeaderMap) -> http::HeaderMap {
    let mut filtered = http::HeaderMap::new();
    for (name, value) in headers {
        if !strip_request_header(name)
            && let Some(value) = client_header(name, value)
        {
            filtered.append(name.clone(), value);
        }
    }
    strip_connection_options(headers, &mut filtered);
    filtered
}

/// Hop-by-hop header names that never travel through the proxy.
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

// Regenerate Host and request framing. Streamed HEAD and download responses
// retain their declared length unless Connection explicitly names it.
fn strip_request_header(name: &http::HeaderName) -> bool {
    matches!(name.as_str(), "host" | "content-length") || HOP_BY_HOP.contains(&name.as_str())
}

/// Only responses inspected by the proxy are buffered.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BufferedKind {
    Item,
    User,
    PlaybackInfo,
}

impl BufferedKind {
    pub(crate) const fn limit(self) -> usize {
        match self {
            Self::Item => 4 * 1024 * 1024,
            Self::User => 256 * 1024,
            Self::PlaybackInfo => 8 * 1024 * 1024,
        }
    }
}

#[derive(Clone)]
pub struct UpstreamClient {
    deadline: Duration,
    http: reqwest::Client,
    upgrade: hyper_util::client::legacy::Client<
        hyper_rustls::HttpsConnector<hyper_util::client::legacy::connect::HttpConnector>,
        Empty<Bytes>,
    >,
}

impl std::fmt::Debug for UpstreamClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UpstreamClient")
    }
}

impl UpstreamClient {
    /// Clients with redirects disabled (302s are decided here, not followed).
    /// Building the client can fail (TLS provider); callers must surface that
    /// instead of falling back to a default client that follows redirects.
    pub fn new() -> Result<Self, String> {
        // Select the same ring provider as reqwest explicitly: initialization
        // remains fallible even if another provider is enabled elsewhere.
        let connector = hyper_rustls::HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(rustls::crypto::ring::default_provider())
            .map_err(|_| "building upstream TLS client failed".to_owned())?
            .https_or_http()
            .enable_http1()
            .build();
        Self::with_connector(connector)
    }

    fn with_connector(
        connector: hyper_rustls::HttpsConnector<hyper_util::client::legacy::connect::HttpConnector>,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(10))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .build()
            .map_err(|_| "building upstream client failed".to_owned())?;
        let upgrade =
            hyper_util::client::legacy::Client::builder(TokioExecutor::new()).build(connector);
        Ok(Self {
            http,
            upgrade,
            deadline: Duration::from_secs(30),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_test_roots(roots: rustls::RootCertStore) -> Result<Self, String> {
        let tls = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .map_err(|_| "building test TLS client failed".to_owned())?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Self::with_connector(
            hyper_rustls::HttpsConnectorBuilder::new()
                .with_tls_config(tls)
                .https_or_http()
                .enable_http1()
                .build(),
        )
    }

    #[cfg(test)]
    pub(crate) fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    /// One budget covers connection, sending, headers and the entire body.
    /// Never surface transport errors containing a query string or credentials.
    async fn send_buffered(
        &self,
        request: reqwest::RequestBuilder,
        kind: BufferedKind,
    ) -> Result<(StatusCode, http::HeaderMap, Vec<u8>), String> {
        timeout(self.deadline, async {
            let mut resp = request
                .send()
                .await
                .map_err(|_| "media request failed".to_owned())?;
            let status = resp.status();
            let headers = media_response_headers(resp.headers());
            // A refused lookup is definitive as soon as headers arrive.
            if kind != BufferedKind::PlaybackInfo && !status.is_success() {
                return Ok((status, headers, Vec::new()));
            }
            let limit = kind.limit();
            if resp.content_length().is_some_and(|len| len > limit as u64) {
                return Err("media response too large".to_owned());
            }
            let mut body = Vec::new();
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|_| "media response failed".to_owned())?
            {
                if chunk.len() > limit - body.len() {
                    return Err("media response too large".to_owned());
                }
                body.extend_from_slice(&chunk);
            }
            Ok((status, headers, body))
        })
        .await
        .map_err(|_| "media request timed out".to_owned())?
    }

    /// Item or authenticated user lookup.
    pub async fn get(
        &self,
        kind: BufferedKind,
        url: &str,
        headers: http::HeaderMap,
    ) -> Result<(StatusCode, http::HeaderMap, Vec<u8>), String> {
        let request = self.http.get(url).headers(media_request_headers(&headers));
        self.send_buffered(request, kind).await
    }

    /// Send a fully buffered request and buffer the response (used when the
    /// proxy needs to inspect the body, e.g. `PlaybackInfo`).
    pub async fn buffered(
        &self,
        method: &http::Method,
        url: &str,
        headers: &http::HeaderMap,
        body: Vec<u8>,
    ) -> Result<(StatusCode, http::HeaderMap, Vec<u8>), String> {
        let mut headers = media_request_headers(headers);
        headers.insert(
            http::header::ACCEPT_ENCODING,
            http::HeaderValue::from_static("identity"),
        );
        let rb = self.http.request(method.clone(), url).headers(headers);
        self.send_buffered(rb.body(body), BufferedKind::PlaybackInfo)
            .await
    }

    /// Stream a request to `base` and stream the response back.
    pub async fn passthrough(
        &self,
        base: &str,
        method: http::Method,
        uri: &http::Uri,
        headers: http::HeaderMap,
        body: Body,
    ) -> Result<http::Response<Body>, String> {
        let url = format!("{}{}", base.trim_end_matches('/'), path_and_query(uri));
        let rb = self
            .http
            .request(method, &url)
            .headers(media_request_headers(&headers));
        let send = rb
            .body(reqwest::Body::wrap_stream(body.into_data_stream()))
            .send();
        let resp = timeout(self.deadline, send)
            .await
            .map_err(|_| "media response timed out".to_owned())?
            .map_err(|_| "media request failed".to_owned())?;
        Ok(convert_response(resp))
    }

    /// WebSocket upgrade on a validated media socket endpoint. The client's handshake
    /// is forwarded verbatim; on `101` both upgraded streams are piped.
    pub async fn websocket_passthrough(
        &self,
        base: &str,
        req: http::Request<Body>,
    ) -> Result<http::Response<Body>, String> {
        let (mut parts, _body) = req.into_parts();
        let client_on_upgrade = parts.extensions.remove::<hyper::upgrade::OnUpgrade>();
        let url = format!(
            "{}{}",
            base.trim_end_matches('/'),
            path_and_query(&parts.uri)
        );
        let mut builder = http::Request::builder()
            .method(parts.method.clone())
            .uri(&url);
        for (k, v) in parts.headers.iter() {
            let is_framing = k.as_str().eq_ignore_ascii_case("upgrade")
                || k.as_str().eq_ignore_ascii_case("connection");
            if !is_framing && strip_request_header(k) {
                continue;
            }
            if let Some(value) = client_header(k, v) {
                builder = builder.header(k.clone(), value);
            }
        }
        let ureq = builder
            .body(Empty::<Bytes>::new())
            .map_err(|_| "invalid WebSocket request".to_owned())?;
        let mut uresp = timeout(self.deadline, self.upgrade.request(ureq))
            .await
            .map_err(|_| "WebSocket handshake timed out".to_owned())?
            .map_err(|_| "WebSocket handshake failed".to_owned())?;
        if uresp.status() != StatusCode::SWITCHING_PROTOCOLS {
            if uresp.status().is_client_error() || uresp.status().is_server_error() {
                return Ok(convert_hyper_response(uresp));
            }
            return Err("media server did not upgrade WebSocket".to_owned());
        }
        let up_on_upgrade = uresp.extensions_mut().remove::<hyper::upgrade::OnUpgrade>();
        let (uparts, _upbody) = uresp.into_parts();
        let mut resp = http::Response::builder().status(uparts.status);
        for (k, v) in &cookie_safe_response(&uparts.headers) {
            resp = resp.header(k.clone(), v.clone());
        }
        let resp = resp
            .body(Body::empty())
            .map_err(|_| "invalid WebSocket response".to_owned())?;
        if let (Some(client), Some(up)) = (client_on_upgrade, up_on_upgrade) {
            tokio::spawn(async move {
                if let (Ok(a), Ok(b)) = (client.await, up.await) {
                    let mut a = hyper_util::rt::TokioIo::new(a);
                    let mut b = hyper_util::rt::TokioIo::new(b);
                    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
                }
            });
        }
        Ok(resp)
    }
}

fn path_and_query(uri: &http::Uri) -> String {
    uri.path_and_query()
        .map_or_else(|| uri.path().to_owned(), |pq| pq.as_str().to_owned())
}

fn convert_response(resp: reqwest::Response) -> http::Response<Body> {
    let (status, headers) = (resp.status(), resp.headers().clone());
    from_parts(status, headers, Body::from_stream(resp.bytes_stream()))
}

fn convert_hyper_response(resp: http::Response<Incoming>) -> http::Response<Body> {
    let (parts, body) = resp.into_parts();
    let stream = http_body_util::BodyExt::into_data_stream(body);
    from_parts(parts.status, parts.headers, Body::from_stream(stream))
}

/// Assemble a response without a builder so no invalid header can ever
/// degrade it into a bare `200`.
fn from_parts(status: StatusCode, headers: http::HeaderMap, body: Body) -> http::Response<Body> {
    let mut res = http::Response::new(body);
    *res.status_mut() = status;
    *res.headers_mut() = media_response_headers(&headers);
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{HeaderMap, HeaderValue, header};

    #[test]
    fn connection_options_are_local_in_both_directions() {
        let mut h = HeaderMap::new();
        h.append(
            header::CONNECTION,
            HeaderValue::from_static("keep-alive, X-One"),
        );
        h.append(
            header::CONNECTION,
            HeaderValue::from_static(" X-tWo , , X-three"),
        );
        for name in ["x-one", "x-two", "x-three", "x-end"] {
            for value in ["first", "second"] {
                h.append(name, HeaderValue::from_static(value));
            }
        }
        h.insert(header::RANGE, HeaderValue::from_static("bytes=0-1"));
        h.insert(header::CONTENT_LENGTH, HeaderValue::from_static("2"));
        for out in [media_request_headers(&h), media_response_headers(&h)] {
            for name in ["connection", "x-one", "x-two", "x-three"] {
                assert!(!out.contains_key(name));
            }
            assert_eq!(out.get_all("x-end").iter().count(), 2);
            assert_eq!(out[header::RANGE], "bytes=0-1");
        }
        assert_eq!(media_response_headers(&h)[header::CONTENT_LENGTH], "2");
        h.append(
            header::CONNECTION,
            HeaderValue::from_static("Content-Length"),
        );
        assert!(!media_response_headers(&h).contains_key(header::CONTENT_LENGTH));
    }

    #[test]
    fn multi_valued_request_headers_survive_hop_by_hop_stripping() {
        let mut h = HeaderMap::new();
        h.append(header::COOKIE, HeaderValue::from_static("a=1"));
        h.append(header::COOKIE, HeaderValue::from_static("b=2"));
        h.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
        let out = media_request_headers(&h);
        assert_eq!(out.get_all(header::COOKIE).iter().count(), 2);
        assert!(!out.contains_key(header::CONNECTION));
    }
}
