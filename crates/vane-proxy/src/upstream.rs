//! Upstream transport: reqwest for ordinary pass-through (streaming both ways,
//! redirects disabled) and a raw hyper client for WebSocket upgrades so the
//! switched protocols can be piped end to end.

use axum::body::Body;
use bytes::Bytes;

use http_body_util::Empty;
use hyper::{StatusCode, body::Incoming};
use hyper_util::rt::TokioExecutor;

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
    "host",
    "content-length",
];

/// Headers stripped from a regular (non-101) upstream response.
const RESP_HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "transfer-encoding",
    "upgrade",
    "content-length",
];

fn is_hop_by_hop(name: &http::HeaderName, list: &[&str]) -> bool {
    list.iter().any(|h| name.as_str().eq_ignore_ascii_case(h))
}

#[derive(Clone)]
pub struct UpstreamClient {
    http: reqwest::Client,
    upgrade: hyper_util::client::legacy::Client<
        hyper_util::client::legacy::connect::HttpConnector,
        Empty<Bytes>,
    >,
}

impl std::fmt::Debug for UpstreamClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UpstreamClient")
    }
}

impl Default for UpstreamClient {
    fn default() -> Self {
        Self::new()
    }
}

impl UpstreamClient {
    /// Clients with redirects disabled (302s are decided here, not followed).
    #[must_use]
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(10))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let upgrade = hyper_util::client::legacy::Client::builder(TokioExecutor::new())
            .build_http::<Empty<Bytes>>();
        Self { http, upgrade }
    }

    /// Simple authorised JSON fetch (used by the Layer-2 oracle).
    pub async fn get(
        &self,
        url: &str,
        headers: http::HeaderMap,
    ) -> Result<(StatusCode, http::HeaderMap, Vec<u8>), String> {
        let resp = self
            .http
            .get(url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        let hm = resp.headers().clone();
        let body = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
        Ok((status, hm, body))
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
        let mut rb = self.http.request(method.clone(), url);
        for (k, v) in headers {
            if !HOP_BY_HOP.iter().any(|h| h == k) {
                rb = rb.header(k.clone(), v.clone());
            }
        }
        let resp = rb.body(body).send().await.map_err(|e| e.to_string())?;
        let status = resp.status();
        let hm = resp.headers().clone();
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
        Ok((status, hm, bytes))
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
        let mut rb = self.http.request(method, &url);
        for (k, v) in &headers {
            if !is_hop_by_hop(k, HOP_BY_HOP) {
                rb = rb.header(k.clone(), v.clone());
            }
        }
        let resp = rb
            .body(reqwest::Body::wrap_stream(body.into_data_stream()))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        Ok(convert_response(resp))
    }

    /// WebSocket (or any protocol) upgrade pass-through. The client's handshake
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
            if is_framing || !is_hop_by_hop(k, HOP_BY_HOP) {
                builder = builder.header(k.clone(), v.clone());
            }
        }
        let ureq = builder
            .body(Empty::<Bytes>::new())
            .map_err(|e| e.to_string())?;
        let mut uresp = self
            .upgrade
            .request(ureq)
            .await
            .map_err(|e| e.to_string())?;
        if uresp.status() != StatusCode::SWITCHING_PROTOCOLS {
            return Ok(convert_hyper_response(uresp));
        }
        let up_on_upgrade = uresp.extensions_mut().remove::<hyper::upgrade::OnUpgrade>();
        let (uparts, _upbody) = uresp.into_parts();
        let mut resp = http::Response::builder().status(uparts.status);
        for (k, v) in uparts.headers.iter() {
            resp = resp.header(k.clone(), v.clone());
        }
        let resp = resp.body(Body::empty()).map_err(|e| e.to_string())?;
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
    let status = resp.status();
    let headers = resp.headers().clone();
    let mut builder = http::Response::builder().status(status);
    for (k, v) in &headers {
        if !is_hop_by_hop(k, RESP_HOP_BY_HOP) {
            builder = builder.header(k.clone(), v.clone());
        }
    }
    builder
        .body(Body::from_stream(resp.bytes_stream()))
        .unwrap_or_else(|_| http::Response::new(Body::empty()))
}

fn convert_hyper_response(resp: http::Response<Incoming>) -> http::Response<Body> {
    let (parts, body) = resp.into_parts();
    let stream = http_body_util::BodyExt::into_data_stream(body);
    let mut builder = http::Response::builder().status(parts.status);
    for (k, v) in parts.headers.iter() {
        if !is_hop_by_hop(k, RESP_HOP_BY_HOP) {
            builder = builder.header(k.clone(), v.clone());
        }
    }
    let body = Body::from_stream(stream);
    builder
        .body(body)
        .unwrap_or_else(|_| http::Response::new(Body::empty()))
}
