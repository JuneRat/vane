#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Jellyfin client-facing PlaybackInfo and the authenticated stream it selects.
use vane_media::ServerKind;

mod common;

use std::sync::Arc;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use common::*;
use http_body_util::BodyExt;
use tower::ServiceExt;
use vane_core::ids::TaskId;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

const MANAGED: &str = "http://vane.lan:19798/p/115/42/key1.mp4";

fn sources() -> serde_json::Value {
    serde_json::json!({
        "MediaSources": [
            {"Id": "managed", "Path": MANAGED, "Protocol": "Http", "Container": "mp4",
             "SupportsDirectPlay": true, "SupportsDirectStream": true, "SupportsTranscoding": true,
             "RequiredHttpHeaders": {}, "TranscodingUrl": "/Videos/42/master.m3u8?VideoCodec=h264"},
            {"Id": "alternate", "Path": "http://old-vane:19798/p/115/42/key2.mkv", "Protocol": "Http",
             "Container": "mkv", "SupportsDirectPlay": true, "SupportsDirectStream": false},
            {"Id": "local", "Path": "/media/local.mp4", "Protocol": "File", "SupportsDirectPlay": true},
            {"Id": "foreign", "Path": "http://other:19798/p/115/42/key3.mp4", "Protocol": "Http", "SupportsDirectPlay": true},
            {"Id": "transcode", "Path": MANAGED, "Protocol": "Http", "SupportsDirectPlay": false,
             "SupportsDirectStream": false, "SupportsTranscoding": true, "TranscodingUrl": "/Videos/42/master.m3u8"},
            {"Id": "unknown-protocol", "Path": MANAGED, "SupportsDirectPlay": true}
        ],
        "PlaySessionId": "play-session",
        "ExtensionField": {"StringId": "19676281882196762818"}
    })
}

fn route(up: &MockServer, kind: ServerKind) -> vane_proxy::MediaServerRoute {
    let task = TaskId::generate();
    server_with_kind(
        1,
        ServerSpec {
            host: Some("jf.media"),
            port: None,
            upstream: up.uri(),
            scope: vec![task],
            roots: vec![(task, "/media")],
            prefixes: vec![],
        },
        kind,
    )
}

fn cfg() -> vane_proxy::ProxyConfig {
    let mut cfg = config();
    cfg.internal_bases
        .push(vane_core::strm::InternalBase::new("http://old-vane:19798").unwrap());
    cfg
}

fn req(method: Method, uri: &str, token: Option<&str>) -> Request<Body> {
    let mut req = request(method, uri);
    req.headers_mut()
        .insert(header::HOST, "jf.media".parse().unwrap());
    req.headers_mut()
        .insert(header::USER_AGENT, "browser UA".parse().unwrap());
    if let Some(token) = token {
        req.headers_mut()
            .insert("x-emby-token", token.parse().unwrap());
    }
    req
}

async fn bytes(res: axum::response::Response) -> Vec<u8> {
    res.into_body().collect().await.unwrap().to_bytes().to_vec()
}

#[tokio::test]
async fn playback_info_adapts_only_jellyfin_managed_direct_play_sources() {
    for kind in [ServerKind::Jellyfin, ServerKind::Emby] {
        for verb in [Method::GET, Method::POST] {
            for prefix in ["", "/emby"] {
                let up = MockServer::start().await;
                let payload = sources();
                let raw = serde_json::to_vec_pretty(&payload).unwrap();
                let endpoint = format!("{prefix}/Items/42/PlaybackInfo");
                Mock::given(method(verb.as_str()))
                    .and(path(&endpoint))
                    .and(header("accept-encoding", "identity"))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .set_body_raw(raw.clone(), "application/json")
                            .insert_header("etag", "original")
                            .insert_header("content-md5", "original")
                            .insert_header("x-upstream", "preserved"),
                    )
                    .expect(1)
                    .mount(&up)
                    .await;
                let resolver = Arc::new(RecordingResolver::new());
                let app = state(cfg(), vec![route(&up, kind)], resolver.clone()).proxy_router(8097);
                let mut request = req(
                    verb.clone(),
                    &format!("{endpoint}?UserId=u"),
                    Some("client-token"),
                );
                let profile = br#"{"DeviceProfile":{"Name":"browser"},"EnableDirectPlay":true}"#;
                *request.body_mut() = Body::from(profile.to_vec());
                request
                    .headers_mut()
                    .insert(header::ACCEPT_ENCODING, "gzip, br".parse().unwrap());
                let res = app.oneshot(request).await.unwrap();
                assert_eq!(res.status(), StatusCode::OK);
                assert_eq!(res.headers()["x-upstream"], "preserved");
                if kind == ServerKind::Jellyfin {
                    assert!(!res.headers().contains_key(header::ETAG));
                    assert!(!res.headers().contains_key("content-md5"));
                    let received: serde_json::Value =
                        serde_json::from_slice(&bytes(res).await).unwrap();
                    let mut expected = payload;
                    expected["MediaSources"][0]["Protocol"] = "File".into();
                    expected["MediaSources"][1]["Protocol"] = "File".into();
                    assert_eq!(received, expected);
                } else {
                    assert_eq!(res.headers()[header::ETAG], "original");
                    assert_eq!(
                        bytes(res).await,
                        raw,
                        "Emby response remains byte-for-byte intact"
                    );
                }
                assert!(
                    resolver.calls().await.is_empty(),
                    "negotiation does not resolve a CDN link"
                );
                let requests = up.received_requests().await.unwrap();
                assert_eq!(requests[0].body, profile);
                assert_eq!(requests[0].url.query(), Some("UserId=u"));
                assert_eq!(requests[0].headers["x-emby-token"], "client-token");
            }
        }
    }
}

#[tokio::test]
async fn adapted_sources_keep_user_authorization_and_exact_version_selection() {
    let up = MockServer::start().await;
    common::mount_policy(&up).await;
    let payload = sources();
    Mock::given(path("/Items/42/PlaybackInfo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&payload))
        .mount(&up)
        .await;
    Mock::given(path("/Items/42"))
        .and(header("authorization", "MediaBrowser Token=\"good\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "Id": "42", "Path": "/media/Movie.strm", "MediaSources": payload["MediaSources"]
        })))
        .expect(1)
        .mount(&up)
        .await;
    for (token, status) in [("denied", 404), ("invalid", 401)] {
        Mock::given(path("/Items/42"))
            .and(header(
                "authorization",
                format!("MediaBrowser Token=\"{token}\""),
            ))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&up)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/Videos/42/stream.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_string("upstream-stream"))
        .expect(2)
        .mount(&up)
        .await;
    let resolver = Arc::new(RecordingResolver::new());
    resolver.link("key1", "https://cdn.example/key1.mp4");
    resolver.link("key2", "https://cdn.example/key2.mkv");
    let app = state(
        cfg(),
        vec![route(&up, ServerKind::Jellyfin)],
        resolver.clone(),
    )
    .proxy_router(8097);
    for token in ["good", "denied"] {
        let res = app
            .clone()
            .oneshot(req(Method::POST, "/Items/42/PlaybackInfo", Some(token)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }
    assert_eq!(
        up.received_requests().await.unwrap().len(),
        2,
        "PlaybackInfo never checks or grants item access"
    );
    for (token, status) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some("denied"), StatusCode::NOT_FOUND),
        (Some("invalid"), StatusCode::UNAUTHORIZED),
    ] {
        let res = app
            .clone()
            .oneshot(req(
                Method::GET,
                "/Videos/42/stream.mp4?Static=true&mediaSourceId=managed",
                token,
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), status);
        assert!(resolver.calls().await.is_empty());
    }
    // This is the URL Jellyfin Web constructs for a File protocol source.
    // Credentials are supplied by the client, never copied into PlaybackInfo.
    for (source, key) in [("managed", "key1"), ("alternate", "key2")] {
        let uri = format!("/Videos/42/stream.mp4?Static=true&mediaSourceId={source}&api_key=good");
        let res = app
            .clone()
            .oneshot(req(Method::GET, &uri, None))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FOUND);
        assert_eq!(
            res.headers()[header::LOCATION],
            format!(
                "https://cdn.example/{key}.{}",
                if key == "key1" { "mp4" } else { "mkv" }
            )
        );
    }
    let calls = resolver.calls().await;
    assert_eq!(
        calls
            .iter()
            .map(|c| c.play_key.as_str())
            .collect::<Vec<_>>(),
        ["key1", "key2"]
    );
    assert!(calls.iter().all(|c| c.ua == "browser UA"));
    for query in [
        "Static=true&mediaSourceId=local",
        "Static=false&VideoCodec=h264&mediaSourceId=managed",
    ] {
        let res = app
            .clone()
            .oneshot(req(
                Method::GET,
                &format!("/Videos/42/stream.mp4?{query}"),
                Some("good"),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(bytes(res).await, b"upstream-stream");
    }
    assert_eq!(resolver.calls().await.len(), 2);
}

#[tokio::test]
async fn failed_or_unparseable_playback_responses_remain_intact() {
    for (status, raw) in [
        (403, serde_json::to_vec(&sources()).unwrap()),
        (200, b"not json".to_vec()),
        (200, br#"{"MediaSources":null}"#.to_vec()),
    ] {
        let up = MockServer::start().await;
        Mock::given(path("/Items/42/PlaybackInfo"))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_raw(raw.clone(), "application/json")
                    .insert_header("etag", "original"),
            )
            .mount(&up)
            .await;
        let app = state(
            cfg(),
            vec![route(&up, ServerKind::Jellyfin)],
            Arc::new(RecordingResolver::new()),
        )
        .proxy_router(8097);
        let res = app
            .oneshot(req(Method::GET, "/Items/42/PlaybackInfo", Some("client")))
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), status);
        assert_eq!(res.headers()[header::ETAG], "original");
        assert_eq!(bytes(res).await, raw);
    }
}
