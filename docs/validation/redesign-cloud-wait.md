# cloud 等待后准入本地验证

范围：接续路线第 5 项等待复核子批，起点 `8055f08`。实际进度以[项目状态](../status.md)为准，行为见[cloud 契约](../cloud-access.md)。沿用迁移 0033，没有推送、部署或真实数据切换。

## 实现与故障窗口

同步删除运行级凭据缓存。列举与附属取链在配额等待后从实际共享 Token 服务重新加载；列举、加载与取链等待继续受持久取消约束。删除复核改为等待后取得当前凭据，再构造驱动 Future；确定 AuthExpired 仍只恢复一次，未验证项保留 pending。

Cookie 分页与当前位置查询共用等待后复核，保留固定来源代次，拒绝账号/来源停用、代次变化和持久同步冷却。Deferred 不发送旧 Cookie，不采用新来源，也不写 AUTH_REQUIRED。

刷新冷却错误增加“本次新记录”事实。只有新拒绝建立固定同步暂停，已保存拒绝只重试待写期限；热更新更长同步策略不能重新计算旧期限。固定期限不会重复减少 AIMD，也不能被迟到确认清除；真实 429 继续创建独立事件。

测试装配只注入共享 governor 时钟，其余使用实际 App、Token 服务、PostgreSQL、会话锁和驱动适配。HeldClock 在真实 quota sleep 处报告并暂停，再修改持久状态后放行，避免以任意等待猜测窗口。五个忽略测试覆盖列举轮换/停用、持久取消零发送、附属取链轮换/停用且保留视频及外来文件、复核轮换/停用且保留未验证条目，以及 Cookie 来源/账号/冷却变化。

## 验证

最终源码已通过以下检查；测试组之间有交集，不重复累加。

| 检查 | 结果与证据 |
| --- | --- |
| 必需 Rust 门禁 | fmt、完整 Clippy 均退出 0；最终补验见 `/tmp/vane-redesign58-wait-fmt-closeout.log`、`/tmp/vane-redesign58-wait-clippy-closeout.log` |
| 完整工作区 | 546 项通过、360 项默认忽略，11 组 doc-tests 完成，退出 0；`/tmp/vane-redesign58-wait-workspace-final.log` |
| 可选整理工具 | organizer-probe 全目标 Clippy 退出 0；`/tmp/vane-redesign58-wait-probe-clippy-final.log` |
| 可控等待窗口 | 5 组全部通过，退出 0；`/tmp/vane-redesign58-wait-chains-pg-final.log` |
| 空白管理库 | pg_admin 227 项全部通过，退出 0；`/tmp/vane-redesign58-wait-admin-pg-final.log` |
| 独立同步库 | sync_pg 59 项全部通过，退出 0；`/tmp/vane-redesign58-wait-sync-pg-final.log` |
| 文档与差异 | 本地链接、章节锚点及 `git diff --check` 退出 0；最终命令和退出码汇总见 `/tmp/vane-redesign58-wait-gates-results.json`、`/tmp/vane-redesign58-wait-closeout-results.json` |

首轮源码检查的夹具编译问题已修正，不计为通过。首次等待专项为 4/5：复核夹具在文件最后观察的同一运行冻结，正确触发 stale 保护，未进入配额等待，HeldClock 因此超时。夹具改为后续缺失观察序号再冻结，并恢复 Present 列表；原不变量、零发送和 pending 断言保留。失败见 `/tmp/vane-redesign58-wait-chains-pg.log`，最终完整 5/5 复验见上表。

专用隔离容器为 `vane-redesign58-01a25647`，PostgreSQL 18 Alpine，localhost 端口 32769；新链路每场景创建独立数据库并清理。HTTP 使用本机离线 Mock，附属 CDN 也为 Mock。Cargo 使用 CARGO_INCREMENTAL=0、CARGO_BUILD_JOBS=2。

本批不改变固定请求/运行身份、精确目标、受管文件保护和未知副作用证据。未知整理写入、恢复后的未决本地意向和凭据恢复日志继续保护。430004 与成功空 data 仍为 Unknown，自动 unlink 关闭；第 6–8 项和单列后置验收仍待完成。
