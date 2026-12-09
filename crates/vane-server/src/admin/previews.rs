//! Bounded, local evaluations of unsaved drafts. No storage or upstream calls.
use std::{net::IpAddr, sync::Arc};

use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
};
use serde::Deserialize;
use serde_json::{Value, json};
use vane_core::{
    path::validate_relative_path,
    playback_policy::{PlaybackDecision, PlaybackPolicy, PlaybackRule},
};
use vane_library::names::Classifier;
use vane_library::sync_options::{SyncOptions, SyncOptionsParams};

use super::{AdminState, ApiError, ApiResult};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncPreview {
    sync_options: SyncOptionsParams,
    sample: SyncSample,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SyncSample {
    Directory {
        path: String,
    },
    File {
        directory: String,
        name: String,
        size_bytes: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlaybackPreview {
    rules: Vec<PlaybackRule>,
    sample: PlaybackSample,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaybackSample {
    client: String,
    user_agent: String,
    user_id: Option<String>,
    source_ip: Option<IpAddr>,
}

pub(super) async fn sync_filter(
    State(state): State<Arc<AdminState>>,
    body: Result<Json<SyncPreview>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(input) =
        body.map_err(|_| ApiError::bad_request("同步试跑请求格式错误或超过 64 KiB"))?;
    let cfg = state.app.cfg();
    let policy = crate::app::sync_policy(&cfg);
    evaluate_sync(input, &policy.config.classifier).map(Json)
}

pub(super) async fn playback_rules(
    body: Result<Json<PlaybackPreview>, JsonRejection>,
) -> ApiResult<Json<PlaybackDecision>> {
    let Json(input) =
        body.map_err(|_| ApiError::bad_request("播放试跑请求格式错误或超过 2 MiB"))?;
    evaluate_playback(input).map(Json)
}

fn valid_text(value: &str, limit: usize) -> bool {
    value.len() <= limit && !value.chars().any(char::is_control)
}

fn valid_directory(path: &str) -> bool {
    valid_text(path, 4096)
        && !path.contains('\\')
        && (path.is_empty()
            || (path.split('/').count() <= 64 && validate_relative_path(path).is_ok()))
}

fn evaluate_sync(input: SyncPreview, classifier: &Classifier) -> ApiResult<Value> {
    let options = SyncOptions::new(input.sync_options)
        .map_err(|_| ApiError::bad_request("同步过滤规则无效，请检查规则数量、名称和体积阈值"))?;
    match input.sample {
        SyncSample::Directory { path } => {
            if !valid_directory(&path) {
                return Err(ApiError::bad_request(
                    "目录须为相对任务根的路径，最多 64 层、4096 字节；留空表示根目录",
                ));
            }
            let decision = options.evaluate_directory(&path);
            Ok(json!({"included": decision.included(), "category": null, "decision": decision}))
        }
        SyncSample::File {
            directory,
            name,
            size_bytes,
        } => {
            if !valid_directory(&directory)
                || !valid_text(&name, 255)
                || name.contains(['/', '\\'])
                || validate_relative_path(&name).is_err()
            {
                return Err(ApiError::bad_request(
                    "文件样例须包含有效的相对目录和单个文件名（最多 255 字节）",
                ));
            }
            if size_bytes.is_empty()
                || size_bytes.len() > 20
                || !size_bytes.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(ApiError::bad_request(
                    "文件大小须为 u64 范围的十进制字节数字符串",
                ));
            }
            let size = size_bytes
                .parse::<u64>()
                .map_err(|_| ApiError::bad_request("文件大小须为 u64 范围的十进制字节数字符串"))?;
            let relative = if directory.is_empty() {
                name.clone()
            } else {
                format!("{directory}/{name}")
            };
            let category = classifier.category(&name);
            let decision = options.evaluate_file(&relative, category, size);
            Ok(
                json!({"included": decision.included(), "category": category.map(|value| value.as_str()), "decision": decision}),
            )
        }
    }
}

fn evaluate_playback(input: PlaybackPreview) -> ApiResult<PlaybackDecision> {
    let policy = PlaybackPolicy::new(input.rules)
        .map_err(|_| ApiError::bad_request("播放规则无效，请检查规则数量、条件和 CIDR"))?;
    let sample = input.sample;
    if !valid_text(&sample.client, 256)
        || !valid_text(&sample.user_agent, 4096)
        || sample
            .user_id
            .as_ref()
            .is_some_and(|id| !valid_text(id, 256))
    {
        return Err(ApiError::bad_request(
            "客户端及用户 ID 最多 256 字节，UA 最多 4096 字节，均不能包含控制字符",
        ));
    }
    Ok(policy.evaluate(
        &sample.client,
        &sample.user_agent,
        sample.user_id.as_deref().filter(|id| !id.is_empty()),
        sample.source_ip,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vane_core::ids::Ext;

    fn classifier() -> Classifier {
        Classifier::new(
            vec![Ext::new("custom").unwrap()],
            vec![],
            vec![],
            Ext::new("nfo").unwrap(),
        )
    }

    #[test]
    fn sync_preview_classifies_from_running_extensions_and_preserves_large_sizes() {
        let evaluate = |sample| {
            evaluate_sync(serde_json::from_value(json!({
            "sync_options": {"exclude_dirs":["Extras"],"download_nfo":false}, "sample":sample
        })).unwrap(), &classifier()).unwrap()
        };
        assert_eq!(
            evaluate(
                json!({"kind":"file","directory":"","name":"movie.custom","size_bytes":"18446744073709551615"})
            ),
            json!({"included":true,"category":"VIDEO","decision":{"reason":"included"}})
        );
        assert_eq!(
            evaluate(
                json!({"kind":"file","directory":"","name":"movie.mkv","size_bytes":"10000000"})
            )["decision"]["reason"],
            "unsupported_extension"
        );
        assert_eq!(
            evaluate(json!({"kind":"file","directory":"","name":"movie.nfo","size_bytes":"1"}))["decision"]
                ["reason"],
            "metadata_disabled"
        );
        assert_eq!(
            evaluate(json!({"kind":"directory","path":"Movies/Extras/child"}))["decision"],
            json!({"reason":"excluded_directory","pattern":"Extras","component":"Extras"})
        );
        assert_eq!(
            evaluate(json!({"kind":"directory","path":""}))["included"],
            true
        );
    }

    #[test]
    fn sync_preview_rejects_unbounded_or_invalid_samples_without_echoing_input() {
        let base = json!({"kind":"file","directory":"","name":"movie.custom","size_bytes":"1"});
        for (key, value) in [
            ("directory", "../secret".to_owned()),
            ("directory", "/secret".to_owned()),
            ("directory", "a/".repeat(65) + "b"),
            ("directory", "secret\\path".to_owned()),
            ("directory", "a".repeat(4097)),
            ("name", "../secret".to_owned()),
            ("name", "secret\nname".to_owned()),
            ("name", "a".repeat(256)),
            ("size_bytes", "18446744073709551616".to_owned()),
            ("size_bytes", "-1".to_owned()),
            ("size_bytes", "1.5".to_owned()),
        ] {
            let mut sample = base.clone();
            sample[key] = json!(value);
            let error = evaluate_sync(
                serde_json::from_value(json!({"sync_options":{},"sample":sample})).unwrap(),
                &classifier(),
            )
            .unwrap_err();
            assert_eq!(error.status, axum::http::StatusCode::BAD_REQUEST);
            assert!(!error.message.contains("secret"));
        }
        assert!(
            serde_json::from_value::<SyncPreview>(
                json!({"sync_options":{},"sample":{"kind":"directory","path":"","size_bytes":"1"}})
            )
            .is_err()
        );
        assert!(
            evaluate_sync(
                serde_json::from_value(
                    json!({"sync_options":{"exclude_dirs":["../secret"]},"sample":base})
                )
                .unwrap(),
                &classifier()
            )
            .is_err()
        );
    }

    #[test]
    fn playback_preview_rejects_invalid_selectors_and_accepts_optional_conditions() {
        let base = json!({"rules":[{"action":"origin","user_ids":["9007199254740993"]}],"sample":{"client":"","user_agent":"","user_id":"9007199254740993","source_ip":null}});
        assert_eq!(
            evaluate_playback(serde_json::from_value(base.clone()).unwrap())
                .unwrap()
                .matched_rule_index,
            Some(0)
        );
        for id in [json!(null), json!("")] {
            let mut input = base.clone();
            input["sample"]["user_id"] = id;
            assert_eq!(
                evaluate_playback(serde_json::from_value(input).unwrap())
                    .unwrap()
                    .matched_rule_index,
                None
            );
        }
        for (key, value) in [
            ("client", "x".repeat(257)),
            ("user_agent", "x".repeat(4097)),
            ("user_id", "secret\n".into()),
        ] {
            let mut input = base.clone();
            input["sample"][key] = json!(value);
            let error = evaluate_playback(serde_json::from_value(input).unwrap()).unwrap_err();
            assert!(!error.message.contains("secret"));
        }
        let mut invalid = base;
        invalid["sample"]["source_ip"] = json!("192.168.0.0/24");
        assert!(serde_json::from_value::<PlaybackPreview>(invalid).is_err());
        assert!(
            PlaybackPolicy::new(vec![
                serde_json::from_value(json!({"action":"redirect"}))
                    .unwrap();
                65
            ])
            .is_err()
        );
    }
}
