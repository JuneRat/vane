//! Reviewed literals are the only service messages allowed into the log.
use super::Category;
pub(super) fn describe(message: &str) -> Option<(Category, &'static str)> {
    Some(match message {
        "organizer execution started" => (Category::Cloud, "开始整理"),
        "organizer execution finished" => (Category::Cloud, "整理执行"),
        "cloud download submitted" => (Category::Cloud, "已提交云下载"),
        "cloud download rejected" => (Category::Cloud, "云下载未被接受"),
        "cloud download submission error" => (Category::Cloud, "云下载提交异常，请核对任务列表"),
        "cloud download started" => (Category::Cloud, "云下载进行中"),
        "cloud download completed" => (Category::Cloud, "云下载已完成，文件已保存到网盘"),
        "cloud download failed" => (Category::Cloud, "云下载失败"),
        "cloud download list unavailable" => (Category::Cloud, "云下载列表更新失败，稍后重试"),
        "activity archive unavailable" => (Category::System, "本地日志保存失败，已切换为内存记录"),
        "115 application misconfigured (check the App ID in global settings and its approval/expiry); account state left untouched" => {
            (
                Category::Cloud,
                "115 应用配置异常，请检查 App ID 和授权状态",
            )
        }
        "115 application misconfigured during refresh; account state left untouched" => {
            (Category::Cloud, "115 刷新授权时发现应用配置异常")
        }
        "115 authorization complete" => (Category::Cloud, "115 授权完成"),
        "115 refresh token expires soon; re-authorize via POST /api/v1/accounts/115/device-code with target_account_id" => {
            (Category::Cloud, "115 授权即将到期，请重新授权")
        }
        "40140117 with advanced token_version: replaying with the winner's tokens, no cooldown" => {
            (Category::Cloud, "凭据已更新，使用新凭据重试")
        }
        "40140117 with unchanged token_version: real throttling, refresh channel cooled down" => {
            (Category::Cloud, "网盘限流，刷新通道进入冷却")
        }
        "BFS ended with directories still queued" => {
            (Category::Library, "扫描结束时仍有目录待处理")
        }
        "PostgreSQL ready, migrations applied" => (Category::System, "PostgreSQL 就绪，迁移完成"),
        "SIGHUP reload failed; keeping the running configuration" => {
            (Category::System, "重新加载失败，保留当前配置")
        }
        "aborted sync runs that exceeded the shutdown grace period" => {
            (Category::Library, "关闭超时，已中止同步任务")
        }
        "account not ACTIVE; task not dispatched" => (Category::Library, "账号不可用，未派发任务"),
        "advisory unlock failed after token refresh; session detached" => {
            (Category::System, "刷新凭据后释放锁失败，已断开连接")
        }
        "advisory unlock failed; session detached" => (Category::System, "释放锁失败，已断开连接"),
        "bootstrap failed" => (Category::System, "启动失败"),
        "buffered tokens persisted" => (Category::Cloud, "已保存暂存凭据"),
        "cannot bind admin listener" => (Category::System, "管理端口绑定失败"),
        "cannot bind proxy listener" => (Category::System, "代理端口绑定失败"),
        "cannot bind proxy operations listener" => (Category::System, "代理管理端口绑定失败"),
        "cannot bind proxy resolver listener" => (Category::System, "代理解析端口绑定失败"),
        "cannot bind resolver listener" => (Category::System, "解析端口绑定失败"),
        "cannot open/create parent directory" => (Category::Library, "无法打开或创建父目录"),
        "configuration rejected" => (Category::System, "配置未通过校验"),
        "converging orphan intent failed" => (Category::Library, "清理孤立操作失败"),
        "could not settle cancelled sync run" => (Category::Library, "取消同步后的状态保存失败"),
        "credential refresh after AuthExpired failed" => {
            (Category::Cloud, "授权过期，刷新凭据失败")
        }
        "cross-account play_key collision: refusing to resolve" => {
            (Category::Playback, "多个账号匹配同一片源，拒绝解析")
        }
        "decrypting media server api key failed" => (Category::System, "媒体服务器密钥解密失败"),
        "dedicated media listener bound" => (Category::System, "独立代理端口已启动"),
        "dedicated media listener stopped unexpectedly" => (Category::System, "独立代理意外停止"),
        "dedicated media listener stopped" => (Category::System, "独立代理已停止"),
        "dedicated media port conflicts with a reserved listener" => {
            (Category::System, "独立代理端口与保留端口冲突")
        }
        "dedicated media port could not bind; retrying in background" => {
            (Category::System, "独立代理端口绑定失败，后台重试中")
        }
        "delete budget exceeded; deletions frozen for approval" => {
            (Category::Library, "删除量超出限制，已暂停并等待审批")
        }
        "device-code poll failed terminally" => (Category::Cloud, "扫码授权轮询失败，已停止"),
        "device-code token exchange failed" => (Category::Cloud, "扫码授权凭据交换失败"),
        "directories beyond max_depth skipped; delete phase will be skipped" => {
            (Category::Library, "超出目录深度限制，本次跳过删除")
        }
        "directory already gone; nothing to unlink" => {
            (Category::Library, "目录已不存在，无需删除")
        }
        "directory listing failed; delete phase will be skipped" => {
            (Category::Library, "目录读取失败，本次跳过删除")
        }
        "download channel rate limited; remaining downloads deferred to the next run" => {
            (Category::Cloud, "下载限流，剩余文件延至下次处理")
        }
        "download link failed" => (Category::Cloud, "获取下载链接失败"),
        "download link failed: refresh token dead; remaining downloads deferred" => {
            (Category::Cloud, "授权已失效，剩余下载已推迟")
        }
        "download link refused and the credential could not be refreshed; remaining downloads deferred" => {
            (Category::Cloud, "下载被拒且凭据刷新失败，剩余下载已推迟")
        }
        "event worker could not complete database work" => {
            (Category::Library, "事件处理时数据库操作失败")
        }
        "expired sync history cleaned" => (Category::Library, "已清理过期同步记录"),
        "filesystem lacks RENAME_NOREPLACE; move refused, old path kept" => {
            (Category::Library, "文件系统不支持安全移动，已保留原路径")
        }
        "filesystem lacks RENAME_NOREPLACE; refusing to fall back to a replacing rename" => {
            (Category::Library, "文件系统不支持安全移动，已拒绝覆盖")
        }
        "first core snapshot failed; proxy is not ready" => {
            (Category::System, "未能获取核心配置，代理尚未就绪")
        }
        "fresh tokens buffered in memory; persistence retried on next load" => {
            (Category::Cloud, "凭据已暂存，下次加载时重试保存")
        }
        "incremental arrival under a directory outside the task root; skipped (fail-closed)" => {
            (Category::Library, "增量目录超出任务范围，已跳过")
        }
        "invalid library binding; refresh skipped" => {
            (Category::Library, "媒体库绑定无效，跳过刷新")
        }
        "library refresh failed" => (Category::Library, "刷库失败，将重试"),
        "library refresh refused" => (Category::Library, "媒体服务器拒绝刷库"),
        "library refresh rejected (401); configure a server API key issued via Auth/Keys; user sessions can expire" => {
            (Category::Library, "刷库鉴权失败，请检查服务器 API 密钥")
        }
        "library refresh requested" => (Category::Library, "媒体服务器已受理刷库请求"),
        "library refresh worker stopped early" => (Category::Library, "刷库任务提前停止"),
        "link fetch rate limited: 503, breakers opened" => {
            (Category::Cloud, "取链限流，已暂停请求（503）")
        }
        "link fetch refused by the quota governor" => (Category::Cloud, "配额不足，取链被拒绝"),
        "link fetch refused: refresh channel in cooldown; playback 503, background sync paused" => {
            (Category::Cloud, "刷新通道冷却中，取链失败，后台同步已暂停")
        }
        "listener bound" => (Category::System, "端口已绑定"),
        "listener did not drain within the grace period" => (Category::System, "关闭等待超时"),
        "listener stopped with an error" => (Category::System, "监听异常停止"),
        "listening" => (Category::System, "服务已开始监听"),
        "loading media server failed" => (Category::System, "加载媒体服务器失败"),
        "loading media-server bindings failed" => (Category::System, "加载媒体库绑定失败"),
        "manual sync run failed" => (Category::Library, "手动同步失败"),
        "manual sync run finished" => (Category::Library, "手动同步结束"),
        "marking the account REAUTH_REQUIRED failed" => {
            (Category::Cloud, "无法标记账号需要重新授权")
        }
        "generated master.key; back up the data directory" => {
            (Category::System, "主密钥已生成，请备份数据目录")
        }
        "master key ready" => (Category::System, "主密钥就绪"),
        "materialising file failed" => (Category::Library, "写入文件失败"),
        "media server api key cannot be decrypted with the running master key; its routes are disabled" => {
            (Category::System, "媒体服务器密钥解密失败，相关路由已禁用")
        }
        "metadata download deferred: sync breaker open" => {
            (Category::Library, "同步通道冷却中，稍后下载元数据")
        }
        "metadata download failed" => (Category::Library, "元数据下载失败"),
        "move blocked; old path kept" => (Category::Library, "移动受阻，已保留原路径"),
        "operator alert database poll failed" => (Category::System, "告警查询失败"),
        "operator alert delivery deferred" => (Category::System, "告警已延后发送"),
        "owned path is a symlink/non-regular file; refusing to touch it" => {
            (Category::Library, "路径指向链接或非普通文件，已跳过")
        }
        "owned path's directory is gone; file will be re-created next run" => {
            (Category::Library, "目录已不存在，下次同步时重建")
        }
        "path trigger hit its directory bound; the rest of the subtree is left to the next scan" => {
            (Category::Library, "达到目录上限，剩余内容留待下次扫描")
        }
        "path-trigger run failed" => (Category::Library, "路径触发同步失败"),
        "path-trigger run finished" => (Category::Library, "路径触发同步结束"),
        "persisting refreshed tokens failed (old refresh token already invalid)" => {
            (Category::Cloud, "新凭据保存失败，原凭据已失效")
        }
        "playback lookup failed" => (Category::Playback, "查询播放账号失败"),
        "managed video ready" => (Category::Library, "视频入库 · STRM 已就绪"),
        "media refresh receipt could not be saved" => (Category::Library, "保存刷库回执失败"),
        "prewarm confirmed" => (Category::Prewarm, "已确认时长及音视频轨完整"),
        "prewarm skipped" => (Category::Prewarm, "信息已完整或不符合预热条件，已跳过"),
        "prewarm probing" => (Category::Prewarm, "正在探测媒体信息"),
        "prewarm waiting" => (Category::Prewarm, "等待播放空闲、后台配额或配置复核"),
        "prewarm retry" => (Category::Prewarm, "探测失败，5 分钟后重试"),
        "prewarm failed" => (Category::Prewarm, "探测失败，本轮停止尝试该项"),
        "prewarm discovery pending" => (Category::Prewarm, "媒体库尚未发现影片，5 分钟后重试"),
        "prewarm not found" => (Category::Prewarm, "多次查找未发现影片，已停止重试"),
        "prewarm attempt deferred" => (Category::Prewarm, "预热步骤未完成"),
        "prewarm dispatcher unavailable" => (Category::Prewarm, "预热调度器不可用"),
        "prewarm HTTP client initialization failed" => (Category::Prewarm, "预热客户端初始化失败"),
        "prewarm poll failed" => (Category::Prewarm, "查询预热队列失败"),
        "prewarm refresh receipt could not be saved" => (Category::Prewarm, "保存预热刷新回执失败"),
        "prewarm step failed" => (Category::Prewarm, "预热步骤失败"),
        "proxy SIGHUP rejected; retaining configuration" => {
            (Category::System, "代理配置未通过校验，保留当前配置")
        }
        "proxy configuration reloaded; listener changes require restart" => {
            (Category::System, "代理配置已重载，监听变更需重启")
        }
        "proxy initialization failed" => (Category::System, "代理初始化失败"),
        "proxy playback activity report failed" => (Category::System, "上报播放活动失败"),
        "proxy reload snapshot failed; retaining validated snapshot" => {
            (Category::System, "代理配置加载失败，保留已验证配置")
        }
        "proxy shutdown complete" => (Category::System, "代理已关闭"),
        "proxy snapshot sync failed; retaining last validated snapshot" => {
            (Category::System, "代理同步失败，保留已验证配置")
        }
        "quota snapshot not persisted; retried next pass" => {
            (Category::Cloud, "配额状态保存失败，稍后重试")
        }
        "quota snapshots persisted" => (Category::Cloud, "配额状态已保存"),
        "refresh throttled with unchanged token_version: cooled down" => {
            (Category::Cloud, "刷新授权受到限流，进入冷却")
        }
        "refresh token dead: account marked REAUTH_REQUIRED, automatic retries stopped" => {
            (Category::Cloud, "授权已失效，停止自动重试，请重新授权")
        }
        "refresh token rejected: account marked REAUTH_REQUIRED" => {
            (Category::Cloud, "授权被拒绝，请重新授权")
        }
        "refresh tokens expired: accounts marked REAUTH_REQUIRED" => {
            (Category::Cloud, "授权已过期，请重新授权")
        }
        "refresh-token expiry check failed" => (Category::Cloud, "检查授权到期时间失败"),
        "remote recheck aborted; remaining entries stay pending" => {
            (Category::Library, "远端复核中止，剩余项目待处理")
        }
        "row changed while cancelling its reappeared delete" => {
            (Category::Library, "恢复条目时记录已变化")
        }
        "row changed while unfreezing; re-deciding from its current state" => {
            (Category::Library, "解除冻结时记录变化，将重新判断")
        }
        "scheduled sync run failed" => (Category::Library, "定时同步失败"),
        "scheduled sync run finished" => (Category::Library, "定时同步结束"),
        "scheduler dispatch failed" => (Category::Library, "同步派发失败"),
        "scheduler started" => (Category::Library, "调度器已启动"),
        "scheduler stopped" => (Category::Library, "调度器已停止"),
        "selected file repair failed; inspect run issues" => {
            (Category::Library, "文件修复失败，请查看任务详情")
        }
        "selected file repair finished" => (Category::Library, "文件修复结束"),
        "shutdown complete" => (Category::System, "服务已关闭"),
        "shutting down: no new requests, finishing runs" => {
            (Category::System, "正在关闭，等待任务完成")
        }
        "startup reconciliation of sync runs" => (Category::Library, "启动时核对同步任务"),
        "stateless proxy ready with validated core snapshot" => {
            (Category::System, "代理配置已验证，服务就绪")
        }
        "static policy reloaded (SIGHUP); listener/database/key changes need a restart" => {
            (Category::System, "静态策略已重载，监听和数据库变更需重启")
        }
        "sync history cleanup failed" => (Category::Library, "清理同步历史失败"),
        "sync progress snapshot could not be saved" => (Category::Library, "同步进度保存失败"),
        "sync run finished" => (Category::Library, "同步结束"),
        "target occupied by a foreign file; left untouched (CONFLICT_CREATE)" => {
            (Category::Library, "目标位置被占用，保留原文件")
        }
        "targeted prewarm step failed" => (Category::Prewarm, "新片预热失败"),
        "temp sweep failed" => (Category::System, "临时文件清理失败"),
        "vane starting" => (Category::System, "服务正在启动"),
        "writing breaker cooldown failed" => (Category::Cloud, "保存限流冷却状态失败"),
        "writing sync cooldown failed" => (Category::Cloud, "保存同步冷却状态失败"),
        _ => return None,
    })
}
