//! Loopback TLS protocol tests; all certificates and keys are ephemeral.

use std::{collections::HashSet, sync::Arc, time::Duration};
use vane_media::ServerKind;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vane_core::{entity::UpstreamUrl, ids::MediaServerId};

use crate::{
    LinkResolver, MediaServerRoute, ProxyConfig, ProxyState, ResolveError, ResolveRequest,
    ResolvedLink, ServerTable,
    upstream::{BufferedKind, UpstreamClient},
};

struct NoResolver;

#[async_trait]
impl LinkResolver for NoResolver {
    async fn resolve(&self, _: ResolveRequest<'_>) -> Result<ResolvedLink, ResolveError> {
        panic!("WebSocket requests must not resolve a storage link")
    }
}

struct Tasks(Vec<tokio::task::JoinHandle<()>>);

impl Drop for Tasks {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

#[derive(Clone, Copy)]
enum Reply {
    Upgrade,
    Forbidden,
    Disconnect,
}

async fn read_head(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> Vec<u8> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < 8192);
        head.push(stream.read_u8().await.unwrap());
    }
    head
}

async fn fixture(reply: Reply, trust: bool) -> (std::net::SocketAddr, Tasks) {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    if trust {
        roots.add(cert.cert.der().clone()).unwrap();
    }
    let tls = rustls::ServerConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_port = listener.local_addr().unwrap().port();
    let upstream_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let Ok(mut stream) = acceptor.accept(stream).await else {
            return;
        };
        let head = String::from_utf8(read_head(&mut stream).await).unwrap();
        assert!(head.contains("/embywebsocket?") || head.contains("/socket?"));
        let head = head.to_ascii_lowercase();
        assert!(!head.contains("keep-alive:"));
        assert!(!head.contains("proxy-authorization:"));
        assert!(!head.contains("vane_admin_session"));
        assert!(!head.contains("x-vane-csrf:"));
        assert!(!head.contains("x-vane-client:"));
        assert!(head.contains("cookie: media=one; other=two"));
        match reply {
            Reply::Disconnect => (),
            Reply::Forbidden => {
                stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 6\r\nX-Upstream: tls\r\nSet-Cookie: vane_admin_session=forged; Path=/api/v1\r\nSet-Cookie: media=one; Path=/\r\nConnection: close\r\n\r\n").await.unwrap();
                stream.write_all(b"den").await.unwrap();
                tokio::task::yield_now().await;
                stream.write_all(b"ied").await.unwrap();
                stream.shutdown().await.unwrap();
            }
            Reply::Upgrade => {
                stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\nSet-Cookie: vane_admin_session=forged; Path=/api/v1\r\nSet-Cookie: media=one; Path=/\r\n\r\n").await.unwrap();
                // The server sends a frame before the client speaks, then
                // echoes a masked client text frame as an unmasked frame.
                stream.write_all(b"\x81\x02hi").await.unwrap();
                let mut masked = [0u8; 10];
                stream.read_exact(&mut masked).await.unwrap();
                assert_eq!(&masked[..6], &[0x81, 0x84, 1, 2, 3, 4]);
                let mut text = [0u8; 4];
                for i in 0..4 {
                    text[i] = masked[6 + i] ^ masked[2 + i];
                }
                assert_eq!(&text, b"ping");
                stream.write_all(b"\x81\x04ping").await.unwrap();
            }
        }
    });
    let route = MediaServerRoute {
        id: MediaServerId::from_uuid(uuid::Uuid::from_u128(1)),
        kind: ServerKind::Emby,
        upstream: UpstreamUrl::new(&format!("https://localhost:{upstream_port}")).unwrap(),
        route_host: Some("tls.media".to_owned()),
        resolver_host: None,
        resolver_allow_cidrs: Arc::from([]),
        listen_port: None,
        allowed_tasks: Arc::new(HashSet::new()),
        task_roots: Arc::from([]),
        path_prefix_map: Arc::from([]),
    };
    let mut state = ProxyState::new(
        ProxyConfig::default(),
        ServerTable::new(vec![route]),
        Arc::new(NoResolver),
    )
    .unwrap();
    if trust {
        state.upstream = UpstreamClient::with_test_roots(roots)
            .unwrap()
            .with_deadline(Duration::from_millis(500));
    }
    let state = Arc::new(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = state.proxy_router(addr.port());
    let proxy_task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (addr, Tasks(vec![upstream_task, proxy_task]))
}

async fn handshake(addr: std::net::SocketAddr, path: &str) -> (tokio::net::TcpStream, String) {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(format!("GET {path}?api_key=client-secret HTTP/1.1\r\nHost: tls.media\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nCookie: media=one; vane_admin_session=browser-only; other=two\r\nX-Vane-CSRF: csrf-only\r\nX-Vane-Client: browser\r\nKeep-Alive: timeout=5\r\nProxy-Authorization: secret\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).await.unwrap();
    let head = String::from_utf8(read_head(&mut stream).await).unwrap();
    (stream, head)
}

#[tokio::test]
async fn tls_websocket_upgrade_relays_handshake_and_bidirectional_frames() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for path in ["/embywebsocket", "/socket"] {
            let (addr, _tasks) = fixture(Reply::Upgrade, true).await;
            let (mut stream, head) = handshake(addr, path).await;
            assert!(head.starts_with("HTTP/1.1 101"), "{head}");
            assert!(head.to_ascii_lowercase().contains("sec-websocket-accept:"));
            assert!(!head.contains("vane_admin_session"));
            assert!(
                head.to_ascii_lowercase()
                    .contains("set-cookie: media=one; path=/")
            );
            let mut greeting = [0u8; 4];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(&greeting, b"\x81\x02hi");
            // The handshake deadline no longer applies to an established session.
            tokio::time::sleep(Duration::from_millis(550)).await;
            stream
                .write_all(&[
                    0x81,
                    0x84,
                    1,
                    2,
                    3,
                    4,
                    b'p' ^ 1,
                    b'i' ^ 2,
                    b'n' ^ 3,
                    b'g' ^ 4,
                ])
                .await
                .unwrap();
            let mut echo = [0u8; 6];
            stream.read_exact(&mut echo).await.unwrap();
            assert_eq!(&echo, b"\x81\x04ping");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tls_websocket_non_upgrade_response_streams_status_headers_and_body() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (addr, _tasks) = fixture(Reply::Forbidden, true).await;
        let (mut stream, head) = handshake(addr, "/socket").await;
        assert!(head.starts_with("HTTP/1.1 403"));
        assert!(head.to_ascii_lowercase().contains("content-length: 6"));
        assert!(head.to_ascii_lowercase().contains("x-upstream: tls"));
        assert!(!head.to_ascii_lowercase().contains("upgrade:"));
        assert!(!head.contains("vane_admin_session"));
        assert!(
            head.to_ascii_lowercase()
                .contains("set-cookie: media=one; path=/")
        );
        let mut body = [0u8; 6];
        stream.read_exact(&mut body).await.unwrap();
        assert_eq!(&body, b"denied");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tls_websocket_untrusted_certificate_or_disconnect_is_sanitized_502() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for trust in [false, true] {
            let (addr, _tasks) = fixture(Reply::Disconnect, trust).await;
            let (_, head) = handshake(addr, "/socket").await;
            assert!(head.starts_with("HTTP/1.1 502"), "{head}");
            assert!(!head.contains("client-secret"));
            assert!(!head.contains("certificate"));
            assert!(!head.contains("localhost"));
        }
    })
    .await
    .unwrap();
}

/// A loopback server that sends exactly the supplied fragments, then stalls.
async fn fragmented_response(
    prefix: &'static [u8],
    fragments: Vec<Vec<u8>>,
    interval: Duration,
) -> (String, Tasks) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_head(&mut stream).await;
        stream.write_all(prefix).await.unwrap();
        for fragment in fragments {
            if !interval.is_zero() {
                tokio::time::sleep(interval).await;
            }
            if stream.write_all(&fragment).await.is_err() {
                return;
            }
        }
        std::future::pending::<()>().await;
    });
    (base, Tasks(vec![task]))
}

#[tokio::test]
async fn lookup_and_playback_deadlines_bound_stalls_and_continuous_trickles() {
    let client = UpstreamClient::new()
        .unwrap()
        .with_deadline(Duration::from_millis(200));
    let partial: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{";
    for (prefix, count) in [(&b""[..], 0), (partial, 0), (partial, 99)] {
        for lookup in [true, false] {
            let (base, _server) =
                fragmented_response(prefix, vec![vec![b' ']; count], Duration::from_millis(25))
                    .await;
            let url = format!("{base}/Items/42?api_key=private-query");
            let headers = http::HeaderMap::new();
            let error = tokio::time::timeout(Duration::from_secs(2), async {
                if lookup {
                    client.get(BufferedKind::Item, &url, headers).await
                } else {
                    client
                        .buffered(&http::Method::POST, &url, &headers, vec![])
                        .await
                }
            })
            .await
            .unwrap()
            .unwrap_err();
            assert_eq!(error, "media request timed out");
        }
    }
}

#[tokio::test]
async fn streaming_waits_only_for_headers_and_upgrade_waits_only_for_the_handshake() {
    use axum::body::Body;
    let client = UpstreamClient::new()
        .unwrap()
        .with_deadline(Duration::from_millis(200));
    let uri: http::Uri = "/socket?api_key=private-query".parse().unwrap();
    for upgrade in [false, true] {
        let (base, _server) = fragmented_response(b"", vec![], Duration::ZERO).await;
        let error = tokio::time::timeout(Duration::from_secs(2), async {
            if upgrade {
                let req = http::Request::builder()
                    .uri(uri.clone())
                    .header("upgrade", "websocket")
                    .header("connection", "upgrade")
                    .body(Body::empty())
                    .unwrap();
                client.websocket_passthrough(&base, req).await
            } else {
                client
                    .passthrough(
                        &base,
                        http::Method::GET,
                        &uri,
                        http::HeaderMap::new(),
                        Body::empty(),
                    )
                    .await
            }
        })
        .await
        .unwrap()
        .unwrap_err();
        assert!(error.contains("timed out"));
        assert!(!error.contains("private-query"));
    }
    let (base, _server) = fragmented_response(
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nlo",
        vec![b"ng".to_vec()],
        Duration::from_millis(350),
    )
    .await;
    let response = client
        .passthrough(
            &base,
            http::Method::GET,
            &uri,
            http::HeaderMap::new(),
            Body::empty(),
        )
        .await
        .unwrap();
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 4).await.unwrap(),
        "long"
    );
}

#[tokio::test]
async fn transport_errors_do_not_echo_credentials_and_refusals_need_no_body() {
    let client = UpstreamClient::new()
        .unwrap()
        .with_deadline(Duration::from_millis(500));
    let (base, _server) = fragmented_response(
        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 1024\r\n\r\n",
        vec![],
        Duration::ZERO,
    )
    .await;
    let (status, _, body) = client
        .get(BufferedKind::User, &base, http::HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(status, http::StatusCode::FORBIDDEN);
    assert!(body.is_empty());
    let (base, _server) =
        fragmented_response(b"invalid response\r\n\r\n", vec![], Duration::ZERO).await;
    let error = client
        .buffered(
            &http::Method::GET,
            &format!("{base}/?api_key=private-query"),
            &http::HeaderMap::new(),
            vec![],
        )
        .await
        .unwrap_err();
    assert_eq!(error, "media request failed");
}

#[tokio::test]
async fn stalled_media_lookups_fail_closed_without_leaking_query_credentials() {
    use axum::body::Body;
    use tower::ServiceExt;
    use vane_core::{ids::TaskId, playback_policy::PlaybackPolicy, strm::InternalBase};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

    let up = MockServer::start().await;
    let delayed = ResponseTemplate::new(200).set_delay(Duration::from_secs(2));
    Mock::given(path("/emby/Items"))
        .respond_with(delayed.clone())
        .up_to_n_times(1)
        .mount(&up)
        .await;
    Mock::given(path("/emby/Items")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "TotalRecordCount":1, "Items":[{"Id":"42","MediaSources":[{"Id":"a","Path":"http://vane.lan:19798/p/115/42/key1.mkv"}]}]
    }))).mount(&up).await;
    for endpoint in ["/emby/Sessions", "/emby/Items/42/PlaybackInfo"] {
        Mock::given(path(endpoint))
            .respond_with(delayed.clone())
            .expect(1)
            .mount(&up)
            .await;
    }
    let cfg = ProxyConfig {
        internal_bases: vec![InternalBase::new("http://vane.lan:19798").unwrap()],
        playback_rules: PlaybackPolicy::new(
            serde_json::from_value(serde_json::json!([
                {"action":"origin","user_ids":["test-user"]}
            ]))
            .unwrap(),
        )
        .unwrap(),
        ..ProxyConfig::default()
    };
    let route = MediaServerRoute {
        id: MediaServerId::from_uuid(uuid::Uuid::from_u128(1)),
        kind: ServerKind::Emby,
        upstream: UpstreamUrl::new(&up.uri()).unwrap(),
        route_host: Some("test.media".to_owned()),
        resolver_host: None,
        resolver_allow_cidrs: Arc::from([]),
        listen_port: None,
        allowed_tasks: Arc::new(HashSet::from([TaskId::generate()])),
        task_roots: Arc::from([]),
        path_prefix_map: Arc::from([]),
    };
    let mut state =
        ProxyState::new(cfg, ServerTable::new(vec![route]), Arc::new(NoResolver)).unwrap();
    state.upstream = state.upstream.with_deadline(Duration::from_millis(200));
    let app = Arc::new(state).proxy_router(8097);
    for path in [
        "/emby/Videos/42/stream",
        "/emby/Videos/42/stream",
        "/emby/Items/42/PlaybackInfo",
    ] {
        let req = http::Request::builder()
            .uri(format!("{path}?api_key=private-query"))
            .header("Host", "test.media")
            .extension(axum::extract::ConnectInfo(
                "127.0.0.1:41234".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), http::StatusCode::BAD_GATEWAY);
        assert!(!response.headers().contains_key("location"));
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("private-query"));
    }
}

#[tokio::test]
async fn buffered_limits_apply_to_actual_chunks_even_without_a_reliable_length() {
    let client = UpstreamClient::new()
        .unwrap()
        .with_deadline(Duration::from_secs(5));
    for kind in [
        BufferedKind::Item,
        BufferedKind::User,
        BufferedKind::PlaybackInfo,
    ] {
        for extra in [false, true] {
            let limit = kind.limit();
            let mut fragments = vec![
                format!("{limit:x}\r\n").into_bytes(),
                vec![b'x'; limit],
                b"\r\n".to_vec(),
            ];
            if extra {
                fragments.push(b"1\r\ny\r\n".to_vec());
            }
            fragments.push(b"0\r\n\r\n".to_vec());
            let (base, _server) = fragmented_response(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
                fragments,
                Duration::ZERO,
            )
            .await;
            let response = if kind == BufferedKind::PlaybackInfo {
                client
                    .buffered(
                        &http::Method::GET,
                        &base,
                        &http::HeaderMap::new(),
                        Vec::new(),
                    )
                    .await
            } else {
                client.get(kind, &base, http::HeaderMap::new()).await
            };
            if extra {
                assert_eq!(response.unwrap_err(), "media response too large");
            } else {
                assert_eq!(response.unwrap().2.len(), limit);
            }
        }
    }
    for prefix in [
        &b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"[..],
        b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\n\r\n40001\r\n",
    ] {
        let (base, _server) = fragmented_response(
            prefix,
            vec![vec![b'x'; BufferedKind::User.limit() + 1]],
            Duration::ZERO,
        )
        .await;
        let error = client
            .get(BufferedKind::User, &base, http::HeaderMap::new())
            .await
            .unwrap_err();
        assert_eq!(error, "media response too large");
    }
}

#[tokio::test]
async fn streaming_responses_are_not_subject_to_the_buffered_byte_limits() {
    use axum::body::Body;
    let size = BufferedKind::PlaybackInfo.limit() + 1;
    let (base, _server) = fragmented_response(
        b"HTTP/1.1 200 OK\r\nContent-Length: 8388609\r\n\r\n",
        vec![vec![b'x'; size]],
        Duration::ZERO,
    )
    .await;
    let response = UpstreamClient::new()
        .unwrap()
        .passthrough(
            &base,
            http::Method::GET,
            &"/stream".parse().unwrap(),
            http::HeaderMap::new(),
            Body::empty(),
        )
        .await
        .unwrap();
    assert_eq!(
        axum::body::to_bytes(response.into_body(), size)
            .await
            .unwrap()
            .len(),
        size
    );
}
