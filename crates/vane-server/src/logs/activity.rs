use super::*;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Playback,
    Prewarm,
    Library,
    Cloud,
    System,
}

fn file_id(entry: &Entry) -> Option<Uuid> {
    entry.fields.get("file")?.parse().ok()
}

impl Item {
    pub(super) fn describe(
        node_id: NodeId,
        entry: Entry,
        names: &HashMap<Uuid, String>,
        downloads: &HashMap<Uuid, String>,
    ) -> Self {
        let title = if entry.message.starts_with("cloud download ") {
            entry
                .fields
                .get("entity")
                .and_then(|v| v.parse::<Uuid>().ok())
                .and_then(|id| downloads.get(&id).cloned())
        } else {
            file_id(&entry).and_then(|id| names.get(&id).cloned())
        };
        let (category, mut summary) = if entry.kind == Kind::Playback {
            (Category::Playback, playback_summary(&entry))
        } else {
            let (category, text) = messages::describe(&entry.message)
                .unwrap_or((Category::System, "服务事件（动态消息已省略）"));
            (category, text.to_owned())
        };
        if entry.kind == Kind::Service {
            if entry.message.starts_with("cloud download ")
                && let Some(count) = entry.fields.get("count")
            {
                summary.push_str(&format!(" · {count} 项"));
            }
            if entry.message == "organizer execution started"
                && let Some(count) = entry.fields.get("count")
            {
                summary.push_str(&format!(" · 计划 {count} 步"));
            }
            let cause = match entry.fields.get("cause").map(String::as_str) {
                Some("incomplete") => "探测后媒体信息仍不完整",
                Some("storage") => "状态读写失败",
                Some("transport") => "媒体服务器连接失败",
                Some("protocol") => "媒体服务器响应异常",
                Some("schedule") => "调度配置异常",
                _ => "",
            };
            if !cause.is_empty() {
                summary = format!("{cause} · {summary}");
            }
            if let Some(status) = entry.fields.get("status") {
                let label = match status.as_str() {
                    "Completed" | "COMPLETED" => "已完成",
                    "Failed" | "FAILED" => "失败",
                    "ABORTED_ERROR" => "错误中止",
                    "DELETE_FROZEN" => "删除已冻结，等待审批",
                    "Partial" | "PARTIAL" => "部分完成",
                    "PausedCooldown" | "PAUSED_COOLDOWN" => "冷却暂停",
                    "Cancelled" | "CANCELLED" => "已取消",
                    "ACTIVE" => "活跃",
                    "NEEDS_REVIEW" => "待核对",
                    "PAUSED_RATE_LIMIT" => "限流暂停",
                    _ => status,
                };
                if status.parse::<u16>().is_ok() {
                    summary.push_str(&format!(" · HTTP {label}"));
                } else {
                    summary.push_str(&format!(" · {label}"));
                }
            }
        }
        if entry.message == "organizer execution finished" {
            let n = |key: &str| {
                entry
                    .fields
                    .get(key)
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or_default()
            };
            let secs = |key: &str| n(key) as f64 / 1000.;
            summary.push_str(&format!(" · 用时 {:.1} 秒 · 读 {} 次 / 写 {} 次 · 批量 {} 批共 {} 项 · 核验 {:.1} 秒（完整 {} 次，局部 {} 次，复用 {} 页） · 限速等待 {:.1} 秒",
                secs("elapsed_ms"),n("reads"),n("writes"),n("batches"),n("batched_items"),secs("verify_ms"),n("full_checks"),n("local_checks"),n("cached_pages"),secs("quota_ms")));
            if entry.fields.contains_key("ancestor_reads") {
                summary.push_str(&format!(" · 读取明细（祖先链 {}，来源根目录 {}，归档根目录 {}，子目录 {}，回收目录 {}，其他 {}）",n("ancestor_reads"),n("source_reads"),n("target_reads"),n("child_reads"),n("trash_reads"),n("other_reads")));
            }
        }
        Self {
            node_id,
            entry,
            title,
            category,
            summary,
            repeats: 1,
        }
    }
}

fn playback_summary(entry: &Entry) -> String {
    let field = |key: &str| entry.fields.get(key).map_or("", String::as_str);
    let mut parts = Vec::new();
    let player = field("player");
    if !matches!(player, "" | "unknown") {
        parts.push(player.to_owned());
    }
    let reason = match field("reason") {
        "playback_policy" => "命中播放策略",
        "unmanaged_source" => "非托管片源",
        "missing_token" => "缺少播放凭据",
        "invalid_token" => "播放凭据无效",
        "authorization_lookup" => "播放权限校验失败",
        "policy_user_lookup" => "查询播放用户失败",
        "file_not_found" => "未找到片源",
        "ambiguous_file" => "片源匹配不唯一",
        "link_rate_limited" => "取链限流",
        "resolver_upstream" => "上游取链失败",
        "resolver_scope" | "task_scope" | "empty_scope" => "超出允许范围",
        "invalid_path" => "路径无效",
        "unknown_server" => "未匹配媒体服务器",
        "invalid_redirect" => "直链无效",
        "method_not_allowed" => "请求方法不支持",
        "invalid_rewrite" => "改写请求失败",
        "streaming_manifest" => "播放清单",
        "head_passthrough" => "文件信息请求",
        "internal_resolve" => "内部解析",
        _ => "",
    };
    if !reason.is_empty() {
        parts.push(reason.into());
    }
    let action = match field("action") {
        "redirect" if field("kind") == "download" => "下载直链",
        "redirect" => "直链跳转",
        "origin" => "回源",
        "transcode" => "转码回源",
        "resolve" => "取链",
        "reject" => "拒绝请求",
        _ => "播放请求",
    };
    let status = field("status");
    let failure = if status.starts_with(['4', '5']) {
        "失败"
    } else {
        ""
    };
    parts.push(format!("{action}{failure} · HTTP {status}"));
    let cache = match field("cache") {
        "link_hit" | "link_recheck_hit" => "直链缓存命中",
        "link_shared" => "复用并发取链",
        "link_miss" => "未命中缓存",
        "link_fetch" => "向网盘取链",
        _ => "",
    };
    if !cache.is_empty() {
        parts.push(cache.into());
    }
    if let Ok(n) = field("elapsed_ms").parse::<f64>() {
        parts.push(if n >= 1000.0 {
            format!("{:.2} 秒", n / 1000.0)
        } else {
            format!("{n:.0} ms")
        });
    }
    parts.join(" · ")
}

// Group successful repeated requests only. Do not infer sessions or hide
// diagnostics, ambiguous sources, changes of decision or failures.
pub(super) fn group(items: &mut Vec<Item>) {
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    let mut last = HashMap::new();
    for item in items.drain(..) {
        let e = &item.entry;
        if e.kind == Kind::Playback && (e.level >= Level::Warn || e.fields.contains_key("trace_id"))
        {
            last.clear();
        }
        if e.kind == Kind::Playback
            && e.level <= Level::Info
            && file_id(e).is_some()
            && !e.fields.contains_key("trace_id")
            && e.fields
                .get("status")
                .is_some_and(|v| v.starts_with(['2', '3']))
        {
            let mut key = e.fields.clone();
            key.remove("elapsed_ms");
            let index = last.entry(key).or_insert(out.len());
            if let Some(prev) = out.get_mut(*index)
                && (prev.entry.at - e.at).abs() <= time::Duration::seconds(30)
            {
                prev.repeats += 1;
                continue;
            }
            *index = out.len();
        }
        out.push(item);
    }
    *items = out;
}

impl LogStore {
    // A short-lived label for the admin page only. No URLs, provider hashes
    // or names go through tracing or the local archive.
    pub(crate) fn download_label(&self, name: Option<&str>) -> Uuid {
        let id = Uuid::now_v7();
        if let Some(label) = name
            .filter(|s| !s.contains('@') && !s.to_ascii_lowercase().contains("magnet"))
            .and_then(safe_title)
            .filter(|s| {
                !s.split(|c: char| !c.is_ascii_hexdigit())
                    .any(|part| part.len() >= 32)
            })
        {
            let mut labels = self
                .download_titles
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if labels.len() >= LOCAL_CAPACITY {
                labels.pop_front();
            }
            labels.push_back((id, label));
        }
        id
    }
    pub(super) async fn inventory_page(&self, query: &Query) -> Page {
        let Some(pool) = self.inventory.get() else {
            return self.page(query);
        };
        let ids: HashSet<_> = self
            .local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(file_id)
            .collect();
        let mut names = HashMap::new();
        if !ids.is_empty() {
            let result=sqlx::query_as::<_,(Uuid,String)>(
                "SELECT id,regexp_replace(remote_rel_path,'^.*/','') FROM media_files WHERE id=ANY($1) AND file_category='VIDEO'")
                .bind(ids.into_iter().collect::<Vec<_>>()).fetch_all(pool);
            if let Ok(Ok(rows)) =
                tokio::time::timeout(std::time::Duration::from_secs(2), result).await
            {
                for (id, name) in rows {
                    if let Some(title) = safe_title(&name) {
                        names.insert(id, title);
                    }
                }
            }
        }
        self.describe_page(query, &names)
    }
}

// Display names only come from authenticated inventory and download lists, never from
// request paths, query strings, user agents or free-form tracing fields.
fn safe_title(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    if name.is_empty()
        || name.contains(['/', '\\', '?', '#', '=', ':', '&', '%'])
        || name.chars().any(char::is_control)
        || [
            "token",
            "cookie",
            "api_key",
            "apikey",
            "authorization",
            "password",
            "bearer ",
        ]
        .iter()
        .any(|key| lower.contains(key))
    {
        return None;
    }
    Some(
        name.rsplit_once('.')
            .map_or(name, |(base, _)| base)
            .chars()
            .take(180)
            .collect(),
    )
}
