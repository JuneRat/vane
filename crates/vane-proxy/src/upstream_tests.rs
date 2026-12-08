//! Loopback TLS protocol tests; all certificates and keys are ephemeral.

use std::{collections::HashSet, sync::Arc, time::Duration};
use vane_media::ServerKind;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vane_core::{entity::UpstreamUrl, ids::MediaServerId};

use crate::{
    LinkResolver, MediaServerRoute, ProxyConfig, ProxyState, ResolveError, ResolveRequest,
    ResolvedLink, ServerTable, upstream::UpstreamClient,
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
        state.upstream = UpstreamClient::with_test_roots(roots).unwrap();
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
