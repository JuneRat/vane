//! Explicit, bounded deployment probes. Never persist tokens, return signed
//! links, follow redirects or fetch media bodies. All HTTP is outside a DB transaction.
use super::*;
use vane_core::ids::MediaFileId;
use vane_db::repos::media_files;
use vane_library::{
    entity::MediaFile,
    enums::{FileCategory, FileStatus},
};
use vane_library_adapter::{RootDir, fsops};

#[derive(Serialize)]
pub(super) struct Sample {
    id: Uuid,
    path: String,
}

pub(super) async fn samples(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Sample>>> {
    let task = TaskId::from_uuid(id);
    if sync_tasks::get(&state.app.pool, task).await?.is_none() {
        return Err(ApiError::not_found("sync task"));
    }
    Ok(Json(
        media_files::diagnostic_samples(&state.app.pool, task)
            .await?
            .into_iter()
            .map(|f| Sample {
                id: f.id().as_uuid(),
                path: f.local_rel_path().unwrap_or_default().into(),
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    media_server_id: Uuid,
    sample_id: Option<Uuid>,
    /// Optional exact item id when the bounded library search misses the sample.
    item_id: Option<String>,
    playback: Option<PlaybackInput>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaybackInput {
    proxy_base: String,
    user_token: String,
}
#[derive(Serialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Status {
    Pass,
    Fail,
    Warn,
    Skip,
}
#[derive(Serialize)]
pub(super) struct Check {
    id: &'static str,
    title: &'static str,
    status: Status,
    detail: String,
    advice: &'static str,
}
#[derive(Serialize)]
pub(super) struct Report {
    task_id: Uuid,
    media_server_id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    checked_at: OffsetDateTime,
    checks: Vec<Check>,
}
impl Report {
    fn add(
        &mut self,
        id: &'static str,
        title: &'static str,
        status: Status,
        detail: impl Into<String>,
        advice: &'static str,
    ) {
        self.checks.push(Check {
            id,
            title,
            status,
            detail: detail.into(),
            advice,
        });
    }
}

pub(super) async fn run(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<Input>,
) -> ApiResult<Json<Report>> {
    let _permit = state
        .diagnostics
        .try_acquire()
        .map_err(|_| ApiError::conflict("diagnostics already busy; retry shortly"))?;
    if let Some(p) = &input.playback {
        // Reject without echoing an invalid URL/token (it can contain secrets).
        if UpstreamUrl::new(&p.proxy_base).is_err()
            || p.user_token.is_empty()
            || p.user_token.len() > 4096
            || axum::http::HeaderValue::from_str(&p.user_token).is_err()
        {
            return Err(ApiError::bad_request(
                "invalid playback address or user token",
            ));
        }
    }
    if input.item_id.as_deref().is_some_and(|v| {
        v.is_empty()
            || v.len() > 128
            || !v
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    }) {
        return Err(ApiError::bad_request("invalid media item id"));
    }
    let task_id = TaskId::from_uuid(id);
    let task = sync_tasks::get(&state.app.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let server = media_servers::get(
        &state.app.pool,
        MediaServerId::from_uuid(input.media_server_id),
    )
    .await?
    .ok_or_else(|| ApiError::not_found("media server"))?
    .into_domain(&state.app.key)?;
    if let Some(p) = &input.playback
        && vane_media::http::auth_header(server.server_kind(), &p.user_token).is_none()
    {
        return Err(ApiError::bad_request(
            "invalid playback address or user token",
        ));
    }
    let bindings = media_servers::bindings_for_task(&state.app.pool, task_id).await?;
    let binding = bindings
        .iter()
        .find(|b| b.media_server_id == input.media_server_id);
    if input.playback.is_some() && (binding.is_none() || !server.enabled()) {
        return Err(ApiError::bad_request(
            "用户播放验证需要已启用并绑定此同步目录的媒体服务器",
        ));
    }
    let sample = if let Some(sample) = input.sample_id {
        let file = media_files::get(&state.app.pool, MediaFileId::from_uuid(sample))
            .await?
            .ok_or_else(|| ApiError::not_found("sample file"))?;
        if file.task_id() != task_id
            || file.status() != FileStatus::Active
            || file.category() != FileCategory::Video
            || file.local_rel_path().is_none()
        {
            return Err(ApiError::bad_request(
                "sample must be an active video owned by this task",
            ));
        }
        Some(file)
    } else {
        media_files::diagnostic_samples(&state.app.pool, task_id)
            .await?
            .into_iter()
            .next()
    };
    let mut report = Report {
        task_id: id,
        media_server_id: input.media_server_id,
        checked_at: OffsetDateTime::now_utc(),
        checks: Vec::new(),
    };
    report.add(
        "database",
        "数据库与配置",
        Status::Pass,
        "已读取当前任务、媒体服务器及文件登记信息",
        "",
    );
    let account = account_repo::get(&state.app.pool, task.account_id()).await?;
    let active = account
        .as_ref()
        .is_some_and(|a| a.status == AccountStatus::Active.as_str());
    report.add(
        "account",
        "网盘账号",
        if active { Status::Pass } else { Status::Fail },
        if active {
            "账号状态正常"
        } else {
            "账号不可用或需要重新授权"
        },
        if active {
            ""
        } else {
            "在账号页面重新授权或启用账号。"
        },
    );
    report.add(
        "binding",
        "任务与媒体服务器绑定",
        if binding.is_some() && server.enabled() {
            Status::Pass
        } else {
            Status::Fail
        },
        if binding.is_some() && server.enabled() {
            "绑定存在且服务器已启用"
        } else {
            "缺少绑定或服务器已禁用"
        },
        "在任务的媒体服务器设置中检查绑定、媒体库和启用状态。",
    );

    let filesystem = state
        .app
        .engine
        .probe_output(task_id, task.local_root().as_str())
        .await?;
    report.checks.push(filesystem_check(filesystem));
    let client = &state.http;
    let prefix = if server.server_kind() == ServerKind::Emby {
        "/emby"
    } else {
        ""
    };
    let endpoint = |suffix: &str| format!("{}{prefix}{suffix}", server.upstream_url().as_str());
    let server_auth =
        vane_media::http::auth_header(server.server_kind(), server.api_key().expose());
    let libraries = match server_auth.as_ref() {
        Some((name, value)) => {
            read_json(
                client
                    .get(endpoint("/Library/MediaFolders"))
                    .header(*name, value),
            )
            .await
        }
        None => Err(()),
    };
    match libraries {
        Ok(value) if value["Items"].is_array() => {
            let valid = binding
                .and_then(|b| b.library_id.as_deref())
                .is_none_or(|id| {
                    value["Items"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|i| i["Id"].as_str() == Some(id)))
                });
            report.add(
                "media_server",
                "媒体服务器与媒体库",
                if valid { Status::Pass } else { Status::Fail },
                if binding.is_none() {
                    "API 可访问，当前同步目录未绑定此服务器"
                } else if binding.is_some_and(|b| b.library_id.is_none()) {
                    "API 可访问，未指定媒体库"
                } else if valid {
                    "API 可访问，绑定媒体库可见"
                } else {
                    "API 可访问，但绑定媒体库不存在或不可见"
                },
                if valid {
                    ""
                } else {
                    "重新选择绑定媒体库，并检查服务器 API Key 权限。"
                },
            );
        }
        _ => report.add(
            "media_server",
            "媒体服务器与媒体库",
            Status::Fail,
            "无法读取媒体库列表",
            "检查上游地址、容器网络及服务器 API Key；接口应直接返回 JSON，不能跳转到登录页。",
        ),
    }
    let table = state.app.proxy.servers();
    let route = table.servers().iter().find(|r| r.id == server.id());
    report.add(
        "routing",
        "当前代理路由",
        if route.is_some_and(|r| r.allowed_tasks.contains(&task_id)) {
            Status::Pass
        } else {
            Status::Fail
        },
        if route.is_some_and(|r| r.allowed_tasks.contains(&task_id)) {
            "当前路由已加载该任务的授权范围"
        } else {
            "当前路由未包含该任务"
        },
        "检查实例启用状态及任务绑定；独立 proxy 的实际网络由下方播放验证检查。",
    );
    let Some(sample) = sample else {
        for (id, title) in [
            ("strm", "样本 STRM"),
            ("mapping", "媒体条目与路径映射"),
            ("resolver", "内部解析入口"),
            ("playback", "用户播放 302"),
        ] {
            report.add(
                id,
                title,
                Status::Skip,
                "尚无已入库的活跃视频样本",
                "先完成一次同步和媒体库扫描，再运行自检。",
            );
        }
        return Ok(Json(report));
    };
    let uid =
        vane_db::repos::account_auth::required_identity(&state.app.pool, task.account_id()).await?;
    let sample_path = sample.local_rel_path().unwrap_or_default();
    let root = state
        .app
        .engine
        .open_task_root(task.id(), task.local_root().as_str())
        .await;
    let rel = sample_path.to_owned();
    let content = tokio::task::spawn_blocking(move || {
        read_strm(
            &root.map_err(|_| std::io::Error::other("root unavailable"))?,
            &rel,
        )
    })
    .await;
    let cfg = state.app.cfg();
    let bases: Vec<_> = std::iter::once(cfg.internal_base.clone())
        .chain(cfg.internal_base_aliases.iter().cloned())
        .collect();
    let url = match content {
        Ok(Ok(text)) if same_source(&uid, &bases, &text, &sample) => Some(text),
        _ => None,
    };
    report.add(
        "strm",
        "样本 STRM",
        if url.is_some() {
            Status::Pass
        } else {
            Status::Fail
        },
        if url.is_some() {
            format!("样本可读且播放键与登记一致：{sample_path}")
        } else {
            "样本缺失、不可读或内容与登记不一致".into()
        },
        if url.is_some() {
            ""
        } else {
            "检查挂载、符号链接和 internal_base / 历史别名配置，然后重新同步。"
        },
    );

    let mut query = vec![
        ("Fields", "Path,MediaSources".to_owned()),
        ("Limit", "100".to_owned()),
        ("Recursive", "true".to_owned()),
    ];
    if let Some(item) = &input.item_id {
        query.push(("Ids", item.clone()));
    } else {
        if let Some(library) = binding.and_then(|b| b.library_id.as_ref()) {
            query.push(("ParentId", library.clone()));
        }
        if let Some(name) = std::path::Path::new(sample_path)
            .file_stem()
            .and_then(|n| n.to_str())
        {
            query.push(("SearchTerm", name.to_owned()));
        }
    }
    let items = match server_auth.as_ref() {
        Some((name, value)) => {
            read_json(
                client
                    .get(endpoint("/Items"))
                    .header(*name, value)
                    .query(&query),
            )
            .await
        }
        None => Err(()),
    };
    let expected = format!(
        "{}/{}",
        task.local_root().as_str().trim_end_matches('/'),
        sample_path
    );
    let matched = items
        .ok()
        .and_then(|value| value["Items"].as_array().cloned())
        .and_then(|items| {
            items.into_iter().take(100).find_map(|item| {
                let path = item["Path"].as_str()?;
                let route = route?;
                let mapped = route
                    .map_item_path_to_host(path)
                    .unwrap_or_else(|| path.into());
                if mapped != expected
                    || route.infer_task(&mapped) != Some(task_id)
                    || !route.allowed_tasks.contains(&task_id)
                {
                    return None;
                }
                let id = item["Id"].as_str()?.to_owned();
                if !safe_id(&id) {
                    return None;
                }
                let sources = item["MediaSources"].as_array()?;
                let source = sources.iter().find(|s| {
                    s["Path"]
                        .as_str()
                        .is_some_and(|p| same_source(&uid, &bases, p, &sample))
                })?;
                let source_id = source["Id"]
                    .as_str()
                    .filter(|s| safe_id(s))
                    .map(str::to_owned);
                if source_id.is_none() && sources.len() != 1 {
                    return None;
                }
                Some((id, source_id))
            })
        });
    report.add("mapping", "媒体条目与路径映射", if matched.is_some() { Status::Pass } else { Status::Warn }, if matched.is_some() { "媒体条目路径映射、任务归属及播放源均与样本一致" } else { "本次有界搜索未找到匹配样本，暂不能确认路径映射" }, if matched.is_some() { "" } else { "确认媒体库已扫描、path_prefix_map 正确；可填写该样本的媒体条目 ID 后重试（每次最多检查 100 项）。" });
    if let Some(url) = url {
        redirect_check(&mut report, "resolver", "内部解析入口", client.get(url).header("User-Agent", "Vane-Diagnostics/1"), "从 core 访问 STRM 内部地址", "检查内部地址 DNS、端口及网络；严格隔离模式还需检查 Host / 来源 CIDR。此检查来源是 core，不能代表媒体服务器容器；也请检查文件状态和跨账号播放键冲突。", cfg.resolver_isolation_mode == vane_core::config::ResolverIsolationMode::Strict).await;
    } else {
        report.add(
            "resolver",
            "内部解析入口",
            Status::Skip,
            "样本 STRM 未通过校验",
            "先修复样本文件。",
        );
    }
    match (input.playback, matched) {
        (Some(p), Some((item, source))) => {
            if let Some((auth_name, auth_value)) =
                vane_media::http::auth_header(server.server_kind(), &p.user_token)
            {
                let mut request = client
                    .get(format!("{}{prefix}/Videos/{item}/stream", p.proxy_base))
                    .header(auth_name, auth_value)
                    .header("Range", "bytes=0-0")
                    .header("User-Agent", "Vane-Diagnostics/1")
                    .query(&[("Static", "true")]);
                if let Some(source) = source {
                    request = request.query(&[("MediaSourceId", source)]);
                }
                redirect_check(&mut report, "playback", "用户播放 302", request, "从 core 经指定代理地址发起用户鉴权播放", "检查代理地址、反代 Host、用户令牌及该用户的媒体库权限；200/206 表示回源而未命中直链。", false).await;
            } else {
                report.add(
                    "playback",
                    "用户播放 302",
                    Status::Fail,
                    "媒体用户令牌包含非法字符",
                    "检查媒体用户令牌格式后重试。",
                );
            }
        }
        (None, _) => report.add("playback", "用户播放 302", Status::Skip, "尚未提供实际代理地址和媒体用户令牌", "填写下方可选播放验证信息。令牌仅用于本次请求；还需在实际播放设备验证 DNS、网络与 CDN 可达性。"),
        (_, None) => report.add("playback", "用户播放 302", Status::Skip, "样本尚未匹配到媒体条目", "先完成媒体库扫描并修复路径映射，或填写准确的媒体条目 ID。")}
    report.checked_at = OffsetDateTime::now_utc();
    Ok(Json(report))
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}
fn same_source(
    uid: &vane_core::ids::UserIdentity,
    bases: &[vane_core::strm::InternalBase],
    value: &str,
    file: &MediaFile,
) -> bool {
    vane_proxy::mapping::extract_managed(bases, value).is_some_and(|r| {
        r.user_id == *uid
            && r.driver == file.driver_kind()
            && file.play_key() == Some(&r.play_key)
            && vane_core::strm::ext_from_remote_name(file.remote_rel_path()).as_ref()
                == Some(&r.ext)
    })
}
fn read_strm(root: &RootDir, rel: &str) -> std::io::Result<String> {
    validate_relative_path(rel).map_err(std::io::Error::other)?;
    let mut parts: Vec<_> = rel.split('/').collect();
    let name = parts
        .pop()
        .ok_or_else(|| std::io::Error::other("missing file name"))?;
    let dir = fsops::open_dir_below(root.file(), &parts, false)?;
    match fsops::read_regular(&dir, name, 8192)? {
        fsops::ReadOutcome::Content(bytes) => {
            String::from_utf8(bytes).map_err(std::io::Error::other)
        }
        _ => Err(std::io::Error::other("invalid sample")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FilesystemInput {
    // A precondition only. The worker opens the stored path under the task lock.
    expected_local_root: String,
}

/// Also available before a media server has been configured.
pub(super) async fn filesystem(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<FilesystemInput>,
) -> ApiResult<Json<Check>> {
    let _permit = state
        .diagnostics
        .try_acquire()
        .map_err(|_| ApiError::conflict("diagnostics already busy; retry shortly"))?;
    let probe = state
        .app
        .engine
        .probe_output(TaskId::from_uuid(id), &input.expected_local_root)
        .await?;
    Ok(Json(filesystem_check(probe)))
}

fn filesystem_check(probe: fsops::OutputProbe) -> Check {
    use fsops::{OutputProbe, ProbeStep};
    let (status, detail, advice) = match probe {
        OutputProbe::Passed => (
            Status::Pass,
            "临时样本已通过创建、读回、拒绝覆盖、原子替换和冲突还原检查，已清理。".to_owned(),
            "",
        ),
        OutputProbe::Busy => (
            Status::Warn,
            "任务或检查资源正忙，未执行写入检查。".to_owned(),
            "等待同步结束后重新自检。",
        ),
        OutputProbe::Changed => (
            Status::Warn,
            "输出目录已变更或任务已退役，未执行写入检查。".to_owned(),
            "刷新配置后重新选择输出目录。",
        ),
        OutputProbe::Failed {
            step,
            cleanup_failed,
        } => {
            let (detail, advice) = match step {
                ProbeStep::Open => (
                    "无法打开输出目录。",
                    "检查挂载、目录是否存在和读取权限。目录末级不能是符号链接。",
                ),
                ProbeStep::Prepare => (
                    "无法创建或打开私有临时目录。",
                    "检查挂载是否只读、运行用户的目录权限和可用空间。停写后核对临时目录。",
                ),
                ProbeStep::Create => (
                    "临时样本创建、同步写入或读回失败。",
                    "检查写入权限、空间、配额及挂载是否支持无覆盖重命名（NOREPLACE）。",
                ),
                ProbeStep::NoReplace => (
                    "未能确认目标已存在时会拒绝覆盖。",
                    "请先暂停向此目录写入，确认挂载支持无覆盖重命名（NOREPLACE）。",
                ),
                ProbeStep::Exchange => (
                    "创建成功，但原子替换或替换后的内容校验失败。",
                    "此目录可能无法更新已有文件。请检查挂载是否支持原子交换（EXCHANGE），修复后重新自检。",
                ),
                ProbeStep::Rollback => (
                    "原子替换成功，但冲突后未能确认原文件已还原。",
                    "暂停写入，检查挂载的无覆盖重命名和文件标识是否稳定。",
                ),
                ProbeStep::Cleanup => (
                    "未能确认临时样本和目录已清理。",
                    "停写后检查删除权限和残留内容。不要按临时前缀批量删除。",
                ),
                ProbeStep::Identity => (
                    "自检期间输出目录发生变化或已不可访问。",
                    "确认挂载稳定后重新自检。",
                ),
                ProbeStep::Worker => (
                    "目录检查未完成。",
                    "检查服务和挂载状态，核对临时目录后重试。",
                ),
            };
            let mut detail = detail.to_owned();
            if cleanup_failed {
                detail.push_str("临时样本清理也未能确认，请停写后核对，勿批量删除。");
            }
            (Status::Fail, detail, advice)
        }
    };
    Check {
        id: "filesystem",
        title: "输出目录与文件更新",
        status,
        detail,
        advice,
    }
}

async fn read_json(request: reqwest::RequestBuilder) -> Result<serde_json::Value, ()> {
    let mut response = request.send().await.map_err(|_| ())?;
    if !response.status().is_success() {
        return Err(());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err(());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| ())
}
#[allow(clippy::too_many_arguments)]
async fn redirect_check(
    report: &mut Report,
    id: &'static str,
    title: &'static str,
    request: reqwest::RequestBuilder,
    scope: &str,
    advice: &'static str,
    scope_may_differ: bool,
) {
    match request.send().await {
        Ok(response) => {
            let code = response.status().as_u16();
            let valid = code == 302
                && response
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|s| vane_proxy::redirect::validate_location(s).is_ok());
            report.add(
                id,
                title,
                if valid {
                    Status::Pass
                } else if scope_may_differ && code == 404 {
                    Status::Warn
                } else {
                    Status::Fail
                },
                format!(
                    "{scope}：HTTP {code}{}",
                    if valid {
                        "，已返回有效直链；未跟随跳转"
                    } else {
                        "，未确认有效 302 直链"
                    }
                ),
                if valid {
                    "该结果只验证到 302 响应，未下载视频，也未验证播放设备到 CDN 的网络。"
                } else {
                    advice
                },
            );
        }
        Err(_) => report.add(
            id,
            title,
            Status::Fail,
            format!("{scope}：连接失败或超时"),
            advice,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filesystem_report_distinguishes_busy_unsupported_update_and_cleanup() {
        use fsops::{OutputProbe, ProbeStep};
        assert!(filesystem_check(OutputProbe::Passed).status == Status::Pass);
        assert!(filesystem_check(OutputProbe::Busy).status == Status::Warn);
        assert!(filesystem_check(OutputProbe::Changed).status == Status::Warn);
        let check = filesystem_check(OutputProbe::Failed {
            step: ProbeStep::Exchange,
            cleanup_failed: true,
        });
        assert!(check.status == Status::Fail);
        assert_eq!(check.id, "filesystem");
        assert!(check.detail.contains("原子替换"));
        assert!(check.detail.contains("清理"));
        assert!(check.advice.contains("EXCHANGE"));
    }

    #[test]
    fn strm_read_refuses_traversal() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            read_strm(
                &RootDir::open(dir.path().to_str().unwrap()).unwrap(),
                "../foreign.nfo"
            )
            .is_err()
        );
    }
}
