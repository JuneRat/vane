# Vane Beta 5 分层审计裁决与修复路线图

STATUS: ARBITRATED / PHASE1_COMPLETE / 0_TODO / 9_PLANNED / 1_DEFERRED / 28_DONE

2026-12-18 · `main` @ `83a1a52262be` · [修复日志](04-fix-log.md) · [现行架构](../architecture.md) · [行为契约](../features.md) · [产品验收目标](../roadmap.md#候选优先级与最小验收)

**保留模块化单体和独立 proxy。优先修复代理采用旧授权或旧媒体源、升级请求绕过鉴权、独立输出任务锁保护不足三类问题。**

本次未确认 P0。16 项新工作中，7 项为 P1、9 项为 P2。首批 7 项包含 5 项 P1 和 2 项 P2。另两项 P1 需先验证挂载及动作许可。旧项 AUD-14 继续暂缓。裁决基线为 `83a1a52`。Phase 1 已按[修复日志](04-fix-log.md#2026-12-18-phase-1)完成七项独立修复和回归，未执行发布或归档。

## 风险排序与证据强度

没有一项同时满足两家厂商独立发现同一根因的 `[共识]` 条件。以下三组 `[已核实]` 风险按源码可达性、影响和已有保护排序。

1. **明确拒绝或换源后仍可能发出旧源链接，AUD-23、24。** 代理分别缓存用户许可和条目映射。媒体端已经给出更新结果，代理仍可能采用旧值。core 的当前绑定检查没有媒体用户和源集合，无法补做这层判断。
2. **媒体路径可能绕过代理鉴权，AUD-25。** 升级分支先于受保护路径分类，还会透传未升级的普通响应。已有 [Emby 协议记录](../api/emby.md#权限与刷新)表明原始取流接口不能充当条目授权依据。此次未实测客户端取得媒体内容。
3. **目标目录和目标锁可能与实际写入不一致，AUD-26、30。** 阻塞线程继承来源锁，目标锁由异步调用持有。挂载变化还可能使同一路径指向别的目录。先修复锁的生命周期，同时用隔离挂载验证如何识别预期目录。现有文件指纹保护仍需保留。

## 参审来源与覆盖度

表中日期都在 2026 年 12 月。原始编号按“报告目录、日期、编号”识别，表内 `12-05`、`12-17`、`12-18` 区分三套重复使用的 CODEX 编号。每个编号仅在一个裁决行中归属一次。补证保留编号，重复提及不计数。

| 来源与基线 | 报告 | L1 | L2 | L3 | 补审 | 原始编号 | 误报剔除 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Codex 12-05 · `1149771` 加工作树 | [架构](codex/01-macro.md) · [链路](codex/02-flows.md) · [实现](codex/03-impl.md) | 4 | 3 | 2 | 0 | 9 | 0 |
| GPT 12-05 · 同期工作树有变化 | [架构](gpt/01-macro.md) · [链路](gpt/02-flows.md) · [实现](gpt/03-impl.md) | 5 | 3 | 5 | 0 | 13 | 0 |
| Qwen 12-11 · `ad81ac1` | [架构](qwen/01-macro.md) · [链路](qwen/02-flows.md) · [实现](qwen/03-impl.md) | 8 | 7 | 8 | 0 | 23 | 6 |
| Codex 12-17 · `026b72b` | [架构](codex/2026-12-17/01-macro.md) · [链路](codex/2026-12-17/02-flows.md) · [实现](codex/2026-12-17/03-impl.md) · [文件保护补审](codex/2026-12-17/04-core-review.md) | 1 | 1 | 3 | 3 | 8 | 0 |
| Codex 12-18 · `83a1a52` | [架构](codex/2026-12-18/01-macro.md) · [链路](codex/2026-12-18/02-flows.md) · [实现](codex/2026-12-18/03-impl.md) | 6 | 5 | 7 | 0 | 18 | 0 |
| 合计 | 15 份分层报告与 1 份补审 | 24 | 19 | 25 | 3 | 71 | 6 |

- 按来源合计，Codex 35 个、GPT 13 个、Qwen 23 个。71 个编号中，30 个归入两批历史裁决的 22 项（含 AUD-14），27 个归入 16 项新增工作，余下 14 个分为 6 项误报、3 项基线变化、5 项保留设计或观察。误报只统计未成立的缺陷主张，已修复、已迁移及有条件的真实风险单列。
- Codex 与 GPT 的目录名无法证明是不同厂商。GPT 的凭据链和 L3 披露过隔离受限。12-18 的 Codex L1 明确不参与独立投票。Qwen L2 自报读取 17 个源码文件，超过分层审计的 15 个上限。整理职责和摘要类型有跨报告印证，均按当前源码裁决。超时和响应体大小、文件指纹和挂载身份、页暂存和目录记录分别验收。
- 当前 `crates/`、`web/src/`、发布脚本、等待脚本和工作流与 `v0.5.0-beta.5`（`2004fd0`）一致。部署模板另有固定镜像摘要的提交。[L0](00-repo-snapshot.md) 和[扫描](00-static-scan.md)只对应 12-05。12-17 补审为 `PARTIAL`，只纳入已列出的三项。[UX 专项](ux/README.md)使用独立的体验级别，未计入技术审计或投票。
- 12-18 L2 的五项 P0 候选按 L3 和本次源码核验归入 AUD-23、24、25、26、30，均为 P1。已确认的是控制流缺口，真实媒体端权限、挂载替换及取消后的第二写者仍需验证。产品路线中的 P0 表示候选优先级，与本表缺陷等级分开。

## 裁决总表

表内链接指向文末的文件、符号和两行源码。可直接查看[首批任务](#phase-1-止血与速赢)、[误报与保留项](#误报剔除与分歧裁决)或[历史裁决](#已处理的历史裁决)。`[已核实]` 只覆盖根因摘要所述事实。各阶段为审计建议，产品候选需求仍按[项目路线](../roadmap.md#产品评审结论)决定排期。

| 合并ID | 原始编号 | 共识状态 | 最终级别 | 根因摘要 | 符号锚点 | 建议阶段 |
| --- | --- | --- | --- | --- | --- | --- |
| AUD-23 | 12-18 CODEX-L2-02、CODEX-L3-01 | [已核实] | P1 | 明确拒绝仅结束本次查询，后续双缓存命中仍可跳过条目校验 | [`oracle_lookup`](#aud-23) | Phase 1 |
| AUD-24 | 12-18 CODEX-L2-03、CODEX-L3-02 | [已核实] | P1 | 重查后保留局部旧映射，已消失的显式源仍可能被选中 | [`intercept`](#aud-24) | Phase 1 |
| AUD-25 | 12-18 CODEX-L2-01、CODEX-L3-03 | [已核实] | P1 | 协议升级先于媒体路径分类，未升级的普通响应仍可返回 | [`classify`](#aud-25) | Phase 1 |
| AUD-26 | 12-18 CODEX-L2-05、CODEX-L3-05 | [已核实] | P1 | 独立输出的阻塞操作未持有目标任务的锁租约 | [`publish_one`](#aud-26) | Phase 1 |
| AUD-27 | QWEN-L2-01、QWEN-L3-04 | [已核实] | P1 | 媒体查询和缓冲读取没有显式总期限，连接和池空闲超时不覆盖整次操作 | [`with_connector`](#aud-27) | Phase 1 |
| AUD-28 | 12-18 CODEX-L3-06 | [已核实] | P2 | 条目、用户及 PlaybackInfo 响应整体缓冲，缺少应用层字节上限 | [`get`](#aud-28) | Phase 1 |
| AUD-29 | 12-18 CODEX-L1-06、QWEN-L1-05 | [已核实] | P2 | 任务列表只给六个运行字段，前端声明为详情。只采信具体契约偏差 | [`task_summaries`](#aud-29) | Phase 1 |
| AUD-30 | 12-18 CODEX-L1-02、CODEX-L2-04、CODEX-L3-04 | [已核实] | P1 | 主任务与输出的根身份检查不一致，重新打开目录时缺少预期身份 | [`lock_task_roots`](#aud-30) | Phase 2 |
| AUD-31 | 12-18 CODEX-L1-01、CODEX-L3-07 | [已核实] | P1 | 播放与下载共用可见性判断，缺少独立动作许可的证据 | [`AuthKey`](#aud-31) | Phase 2 |
| AUD-32 | 12-18 CODEX-L1-03 | [已核实] | P2 | 目标忙时未建立运行，来源结束后缺少逐目标待办。当前允许手动补扫 | [`publish_outputs`](#aud-32) | Phase 2 |
| AUD-33 | QWEN-L3-01 | [已核实] | P2 | 目录观察晚于暂存和检查点提交，中断后目录证据可能缺页 | [`commit_page`](#aud-33) | Phase 2 |
| AUD-34 | QWEN-L3-07 | [已核实] | P2 | 异常收尾把状态查询失败视为无记录，结束写入失败也未处理 | [`run_with_guard`](#aud-34) | Phase 2 |
| AUD-35 | QWEN-L3-05 | [已核实] | P2 | 普通转发只过滤固定逐跳头，未处理 Connection 动态指定的字段 | [`hop_headers_strip`](#aud-35) | Phase 2 |
| AUD-36 | QWEN-L1-01、QWEN-L1-02、12-18 CODEX-L1-04 | [已核实] | P2 | 调度、执行依赖管理模块中的选择与隔离校验。未证实存在绕开锁的第二写入路径 | [`Scheduler::tick`](#aud-36) | Phase 3 |
| AUD-37 | 12-18 CODEX-L1-05 | [已核实] | P2 | 最近观察及合并刷新缺少逐片历史证据，不能反推某实例已收录 | [`file_observation`](#aud-37) | Phase 3 |
| AUD-38 | QWEN-L3-02 | [已核实] | P2 | 未使用的半开探测释放接口没有代次校验。当前有代次保护的路径保留 | [`on_inconclusive`](#aud-38) | Phase 3 |
| AUD-14 | GPT-L1-03 | [已核实] | P2 | 物化时暂存与全任务路径驻留内存，容量验收仍缺 NAS 与长稳证据 | [`materialize::run`](#aud-14) | DEFERRED · Phase 3 |

## 渐进式修复路线图

后续代码修复遵循[项目规范](../../AGENTS.md)。外部 HTTP 使用离线替身，真实数据库测试标记 `#[ignore]` 并在隔离库单跑。Rust、Cargo 或迁移改动提交前通过 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。如需新增表或字段，迁移、映射、备份与恢复保护一并验证。回退只涉及当项变更，保留未知写入、原始证据及非受管文件。

### Phase 1 止血与速赢

本批仅以下七行是 `TODO`。一行一个可独立回退的变更，按表序执行。下一次显式触发修复时，在[现有日志](04-fix-log.md)追加本批缺失的行，保留旧状态和提交。不得拿旧批次的授权直接执行。

| 合并ID | 状态 | 改动范围 | 验证类型 | 前置依赖 | 验收指标 | 回滚方案 |
| --- | --- | --- | --- | --- | --- | --- |
| AUD-23 | DONE | proxy 条目授权缓存与拒绝分支。按路由、用户凭据摘要和条目撤销许可，阻止较早发出的查询在拒绝后恢复旧许可 | auto-test | 无 | 离线模拟两种方言。先缓存默认源，再因另一源缺失触发重查。收到 401、403、404 或不可见结果后，再次请求默认源不得凭旧许可解析或返回 302。覆盖乱序和 5xx，并确认其他用户不受影响 | 先将受影响路由摘流，回退后清空旧许可，验证拒绝仍生效再恢复流量 |
| AUD-24 | DONE | proxy 将当次授权与可选媒体源对应起来，隔离 PlaybackInfo 提示与已获准源 | auto-test | 复用 AUD-23 的失效顺序 | 换默认源、同 ID 换键、移除显式源、双用户交错及迟到响应下，当次与下一次均不解析旧键。未知显式源不得回退默认或直接转发。明确的本地版本仍能回源 | 暂停复用源映射，逐次核验。无法确认的源拒绝并清除旧映射 |
| AUD-25 | DONE | proxy 路径分类与升级握手。只给受支持的 WebSocket 入口放行有效升级 | auto-test | 无 | 用离线替身对比合法升级和受保护的直放、下载、HEAD。未授权请求进入升级转发次数为零，无媒体响应体。合法双向通信、预检、转码与 HLS 保持原语义 | 先在入口关闭异常升级通道，再回退分类变更，保留媒体鉴权 |
| AUD-26 | DONE | library-adapter 在目标任务锁上下文执行输出，将目标租约交给阻塞线程，核对正常解锁失败的处理 | auto-test | 隔离 PG、临时目录、可控阻塞点 | 来源 S 分发给目标 B，B 写盘期间取消异步等待。线程退出前 B 不能重取锁，自检返回忙。退出后可重取。另测正常与失败路径均释放许可，S 能完成收尾 | 暂停独立分发，等待在途磁盘操作结束，核对未结运行再回退。保留文件和意向 |
| AUD-27 | DONE | proxy 为条目、用户、PlaybackInfo 的发送与读体设总期限，限制流式首响应和升级握手等待 | auto-test | 无 | 离线模拟连通后无首部、半途停读及慢速持续响应，缓冲请求均在设定期限内受控失败，不发链、不回显凭据。正常长转码和已升级会话不会被短期限截断 | 先将异常实例摘流，再回退客户端变更，确认上游恢复后放流 |
| AUD-28 | DONE | proxy 按用途限制缓冲响应，逐块计量。与请求体限制分开 | auto-test | 复用 AUD-27 的读取入口 | 无长度、虚假长度、分块、恰好上限和超一字节都有对照。超限停止读取、不解析、不更新缓存，合法大条目通过，流式回源仍流式 | 隔离异常响应来源，回退读取逻辑，验证上游响应大小后恢复流量 |
| AUD-29 | DONE | Web 的 Task.active_run 独立摘要类型及列表契约测试 | auto-test | 以 task_summaries 的实际投影为准 | 列表仅依赖 id、run_seq、mode、status、cancel_requested、started_at。空闲、运行、暂停、终态切换与停止按钮通过，详情字段不能从摘要直接读取，列表不扩载荷 | 回退前端变更，保持原 API 和独立详情读取 |

### Phase 2 解耦与加固

AUD-30、31 的验证可与 Phase 1 并行准备。目录证据和上游动作语义确认前，不把真实挂载、独立禁播或禁下载标成已验收。AUD-32 是[当前允许跳过忙碌目标](../features.md#受管文件与多目标输出)下的补偿能力候选，因可手动补扫从 P1 调为 P2。

| 合并ID | 改动范围 | 验证类型 | 前置依赖 | 验收指标 | 回滚方案 |
| --- | --- | --- | --- | --- | --- |
| AUD-30 | 主任务、新输出、换根及运行和修复打开目录时统一身份检查。区分同一目录、不同目录与未知 | auto-test + manual-verify | 隔离目录和获准测试挂载，独立输出并发验收依赖 AUD-26 | 覆盖别名、退役占用、并发创建、离线后露出空目录、打开前后替换、合法重挂。未知或不符时错误卷新增文件、成功登记、刷新均为零。按句柄核对实际落点，跨重挂变更经重新确认 | 暂停该根写入，保留身份与意向，核对挂载及冲突后再启用，禁止自动认领新目录 |
| AUD-31 | 分别核对播放与下载许可，按实测确定动作判断和缓存隔离 | manual-verify + auto-test | 获准的隔离媒体端及分权测试账号，落地复用 AUD-23、24 | 按版本记录可见禁播、可播禁下载、撤权与正控，覆盖冷暖缓存、HEAD、双节点。拒绝或无可靠许可时不发新直链，已发链接单列。协议证据写回 [Emby](../api/emby.md#权限与刷新) 和 [Jellyfin](../api/jellyfin.md#权限与版本)，再用离线样本回归 | 停用不能证明许可的动作直链，保留其他已验证动作。不得用管理员密钥代验 |
| AUD-32 | 持久记录每个来源批次、目标、绑定代次、核对范围和结果，按当前内容单独补偿 | auto-test | 产品确认补偿语义，AUD-26、30，恢复保护及备份清单 | B 忙、写失败、重启后均可查，A 不重写。解绑、退役、过滤变化先复核。B 不继承来源水位或删除资格。来源暂存已清仍可重新核对，恢复保护中零自动写入 | 停补偿派发，保留待办，回到单目标手动补扫。旧批次不能直接重放 |
| AUD-33 | 由数据库适配器将目录观察、页暂存和检查点置于同一短事务或等效确认边界 | auto-test | 保持 AUD-10 的跨工作线程提交顺序 | 隔离 PG 注入目录写失败、提交前中断和双线程续扫。检查点不越过缺证页，重试幂等，缺失计数和误删均为零，远端调用保持在事务外 | 停受影响扫描，保留证据，按支持的完整重扫流程重建，不沿用不确定断点 |
| AUD-34 | 错误收尾区分读取失败与无记录，按仍在运行的条件更新并暴露收尾失败 | auto-test | 保留取消优先及终态判定 | 注入查询失败、结束写失败、已终结和并发取消，错误可追踪。恢复后一次收敛，不覆盖已结算状态，不重复刷新 | 暂停该任务派发，保留运行记录，走已有恢复对账 |
| AUD-35 | 普通请求和响应按 Connection 指定字段动态过滤，保留独立的升级处理 | auto-test | AUD-25 的升级路径对照 | 多头、混合大小写、逗号列表双向覆盖，指定字段不透传，其余合法多值头、Range、Cookie 过滤和升级仍正确 | 退回前一过滤实现，在受控入口拦截异常逐跳头，保留敏感头过滤 |

### Phase 3 架构演进

| 合并ID | 改动范围 | 验证类型 | 前置依赖 | 验收指标 | 回滚方案 |
| --- | --- | --- | --- | --- | --- |
| AUD-36 | 整理选择与稳定判断归 organizer，锁与根复核编排移出 admin，HTTP 保留请求和错误转换 | auto-test | 先固定现有检查和锁顺序 | 调度、执行不再反向调用 admin。手动与自动共用隔离规则，自动仍要求连续两次稳定。关闭写入、计划变化、未决执行、恢复保护下均无错误派发 | 切回原编排入口，保留当前执行日志和占用，未知结果先核验 |
| AUD-37 | 仅在需要逐片追踪时保留文件、输出、绑定实例与发现证据 | auto-test | AUD-32 的目标身份与保留期获确认 | 两次扫描合并一次刷新、两个实例仅一个发现时仍可区分归档、受理、收录与未知。过期显示证据不足 | 关闭历史投影和新写入，保留已有事实，退回最近观察视图 |
| AUD-38 | 移除无人调用的无代次释放入口，或让其校验探测代次 | auto-test | 复查调用方与公开 API 影响 | 旧代次迟到不能释放新探测，半开同时最多一个探测。真实 429、取消与正常成功反馈保持一致 | 保持现有 Admission 释放路径，回退接口变动，禁止接入无代次调用 |
| AUD-14 | DEFERRED。仅在恢复容量工作后分段测量物化、调度与播放干扰 | manual-verify | [暂缓决定](../validation/scheduled-playback-2026-12-14.md#短窗定位)变更且具备目标环境 | 对照[容量目标](../roadmap.md#容量目标)记录短窗、全窗、RSS、容器内存及长稳。上次自动调度短窗 p95 增量超限 3.12 ms，全窗通过。两窗及目标 NAS 均满足后再关闭 | 撤销实验配置，恢复原配额与阈值，保留未达标结果 |

## 误报剔除与分歧裁决

以下六项标为 **[误报剔除]**。表中保留实际存在的限制，不按报告中失实的推论排修复。

| 合并ID | 原始编号 | 剔除依据 | 符号锚点 |
| --- | --- | --- | --- |
| F-01 | QWEN-L1-07 | 管理端与 Webhook 共用全权凭据的推论不成立。任务调用方按专用摘要认证，管理令牌不能替代。管理员未细分角色是产品取舍。 | [`caller`](#f-01) |
| F-02 | QWEN-L2-03 | 注释已说明进程共享窗口，任务范围约束的是调用和凭据。突发请求可以相互挤占，未承诺每任务独享窗口。 | [`WebhookLimiter::admit`](#f-02) |
| F-03 | QWEN-L2-05 | 解绑通过复合外键级联删除意向，停用不入选，已结代次排除。发送前重新核对绑定是必要保护，未证实失效工作永久空转。 | [`PgRefreshStore::candidates`](#f-03) |
| F-04 | QWEN-L2-06 | 本地已有对应快照的 ETag 时，304 没带 ETag 仍可通过。无本地基准或响应带有不匹配的值才拒绝。报告 L3 对缺头的解释也需更正。 | [`poll_inner`](#f-04) |
| F-05 | QWEN-L3-03 | 当有效限额很低时，非播放额度确实可能取整为零。空窗口没有最早时间戳，旧记录会过期，等待按剩余窗口计算。不能推出永久饥饿或固定每秒重试。极小限额下仍可能排队超时，不据此削减播放保留量。 | [`Ring::full`](#f-05) |
| F-06 | QWEN-L3-08 | 缺 SHA1 会使归属验证失败，但内容变化另按大小、摘要和时间判断。同路径文件仍在且事实未变时标记未对齐，不会因此每轮下载。禁止降为仅凭大小认领。 | [`sync_item`](#f-06) |

### 基线已变和保留观察

S 组记录架构或文档的变化，O 组记录已核实的设计取舍或故障边界。两组均不新增修复项。

| 合并ID | 原始编号 | [已核实] 当前判断 | 符号锚点 |
| --- | --- | --- | --- |
| S-01 | QWEN-L1-03 | 原 P1 已过期。cdd6354 后旧 vane-sync 已退出工作区。当前入库领域不依赖数据库或驱动，适配器按依赖门禁保留列举和执行装配。不能据此认定领域反向依赖。 | [`EXPECTED_DAG`](#s-01) |
| S-02 | QWEN-L1-06 | 当前从 2026121201 基线起步，含后续四份迁移。仍使用 sync_tasks 等名称不能证明旧 40 步迁移链或双轨兼容仍存在。 | [`bump_library_generation`](#s-02) |
| S-03 | QWEN-L1-08 | 6e954b9 后状态页已压缩，验证和历史分开导航。继续按项目规范维护，不新增按文档总数触发的归档规则。 | [`项目状态`](#s-03) |
| O-01 | QWEN-L1-04 | 共享层仍导出会话、告警、策略等原语，未见需要整体迁出的依赖逆转。新业务规则继续归所属域。 | [`vane_core`](#o-01) |
| O-02 | QWEN-L2-02 | 保留命中直链缓存后的二次核验。缓存不能证明当前授权，删去复核会削弱 AUD-04。在途撤权仍以最后一次检查可见的提交为界。 | [`DirectLinkResolver::resolve`](#o-02) |
| O-03 | QWEN-L2-04 | 每个运行按秒尝试写进度，有跳过忙行与超时保护。没有证据将 AUD-14 的短窗偏差归因于它，维持暂停。 | [`run_locked`](#o-03) |
| O-04 | QWEN-L2-07 | 既有 AUD-03 的故障边界。成功持久记录后可带原预期版本重试，日志和数据库均失败时返回错误。上游响应丢失、落盘前进程退出或磁盘损坏仍可能需要重新授权。 | [`TokenOrchestrator::persist`](#o-04) |
| O-05 | QWEN-L3-06 | 无法唯一定位路径时取当前实例允许集合，空集拒绝，core 仍按播放键与现行绑定收窄。未证实跨实例越权，保留跨账号歧义拒绝对照，不把本项与旧媒体源混为一谈。 | [`intercept`](#o-05) |

## 已处理的历史裁决

保留 AUD-01 至 AUD-16，唯一未关闭的 AUD-14 见上表。为[12 月 17 日专项](04-fix-log.md#2026-12-17-发布前专项)按 L3 顺序补编 AUD-17 至 AUD-22。DONE 表示当时的修复和回归有记录，级别保留发现时的裁决。12 月 5 日两组报告对当前绑定和凭据交接的重合已去重，详见[历史修复日志](04-fix-log.md#2026-12-05-phase-2-继续修复)。旧版原始裁决可用 `git show 83a1a52:docs/audit/00-master-plan.md` 查阅。

| 合并ID | 原始编号 | 共识状态 | 最终级别 | 根因摘要 | 符号锚点 | 建议阶段 |
| --- | --- | --- | --- | --- | --- | --- |
| AUD-01 | 12-05 CODEX-L3-02 | [已核实] | P1 | 单页未命中曾进入删除。现按对象存在性复核，未知保留待审 | [`recheck_once`](#aud-01) | DONE · `725761c` |
| AUD-02 | 12-05 CODEX-L1-02 | [已核实] | P1 | 拒绝低修订不再确认 ETag 或健康，已补隔离恢复演练 | [`poll_inner`](#aud-02) | DONE · `c3f8a58 + c8aadc9` |
| AUD-03 | 12-05 CODEX-L2-01、GPT-L1-01、GPT-L3-05 | [已核实] | P1 | 刷新交接与重启恢复。先保留新凭据、写加密日志，再等待 CAS | [`persist`](#aud-03) | DONE · `9e6464d` |
| AUD-04 | 12-05 CODEX-L1-01、GPT-L1-02 | [已核实] | P1 | 旧快照不能代替当前绑定。保留 GPT 的失联条件及 Codex 的 P1 定级 | [`RESOLVE_AUTHORIZED_SQL`](#aud-04) | DONE · `efa0887` |
| AUD-05 | 12-05 CODEX-L3-01 | [已核实] | P2 | 首次安装保留快照修订 | [`bootstrap_inner`](#aud-05) | DONE · `b544fd3` |
| AUD-06 | 12-05 CODEX-L2-02 | [已核实] | P2 | 审批查询故障与业务过期分开处理 | [`approve_locked`](#aud-06) | DONE · `20e71fd` |
| AUD-07 | 12-05 CODEX-L2-03 | [已核实] | P2 | 媒体实例 PATCH 在行锁内合并 | [`server_patch`](#aud-07) | DONE · `5fba8af` |
| AUD-08 | 12-05 CODEX-L1-03 | [已核实] | P2 | 关停先关闭准入，再按共享期限排空 | [`shutdown_until`](#aud-08) | DONE · `d4a4fbd` |
| AUD-09 | 12-05 CODEX-L1-04 | [已核实] | P2 | 快照共享根集合并限制实际编码大小 | [`Snapshot::encoded`](#aud-09) | DONE · `682a9bd` |
| AUD-10 | GPT-L3-01 | [已核实] | P1 | 持久提交成功后才发布共享遍历进度 | [`commit_bfs_page`](#aud-10) | DONE · `978c765` |
| AUD-11 | GPT-L2-01、GPT-L3-02 | [已核实] | P1 | 操作前按当前内容核对归属。检查后出现并发替换另见 AUD-21 | [`unlink_owned`](#aud-11) | DONE · `083efc6` |
| AUD-12 | GPT-L2-02、GPT-L3-03 | [已核实] | P2 | 审批按真实响应反馈成功和冷却 | [`RecheckCtx::request`](#aud-12) | DONE · `373ec8f` |
| AUD-13 | GPT-L2-03、GPT-L3-04 | [已核实] | P2 | 被拒恢复先处理缓冲版本，保留隔离受限声明 | [`refresh_under_lock`](#aud-13) | DONE · `c78b736` |
| AUD-15 | GPT-L1-04 | [已核实] | P2 | 分开维护角色与常驻运行角色 | [`services.vane`](#aud-15) | DONE · `bff4680` |
| AUD-16 | GPT-L1-05 | [已核实] | P2 | 口令从 URI 分离，特殊字符按原值传递 | [`PGPASSWORD`](#aud-16) | DONE · `6d6888b` |
| AUD-17 | 12-17 CODEX-L1-01、CODEX-L3-01 | [已核实] | P1 | 已有标签须逐平台摘要相同才续打包，禁止覆盖 | [`publish_manifest`](#aud-17) | DONE · `9cb02fd` |
| AUD-18 | 12-17 CODEX-L2-01、CODEX-L3-02 | [已核实] | P1 | 离线安装入口改链到包内本次模板 | [`bundle`](#aud-18) | DONE · `ae7b881` |
| AUD-19 | 12-17 CODEX-L3-03 | [已核实] | P2 | 到期后保留回执并返回超时 | [`wait`](#aud-19) | DONE · `817ad46` |
| AUD-20 | 12-17 CODEX-L3-04 | [已核实] | P1 | 创建与移动不再按临时名称前缀扫目录 | [`create_checked`](#aud-20) | DONE · `576af5d` |
| AUD-21 | 12-17 CODEX-L3-05 | [已核实] | P1 | 交换后校验移出的对象，冲突保留。真实挂载能力仍待验证 | [`replace_checked`](#aud-21) | DONE · `40679cc` |
| AUD-22 | 12-17 CODEX-L3-06 | [已核实] | P2 | 删除版本更新未命中即中止，不增加成功计数 | [`cleanup`](#aud-22) | DONE · `d1f788a` |

## 核验范围与限制

本轮按报告符号重查实现，并以 `83a1a52` 为修复前基线。原始报告中的旧模块按当前职责定位。以下片段保留裁决时的两行源码，便于和 Phase 1 提交前后对照。核对内容包括编号归属、提交祖先关系、源码片段、链接及章节锚点。修复验证、隔离 PostgreSQL 18 结果和 Web 回归见[修复日志](04-fix-log.md#2026-12-18-phase-1)。真实接入与容量缺口以[项目状态](../status.md#验收缺口与近期工作)为准。

## 待办与暂缓项的源码证据

### AUD-23

同一用户默认源已获准，查询其他源时收到明确拒绝。本次会拒绝，但旧许可没有失效。下一次同时命中许可与映射时仍可能发链。默认有效期分别为 45 秒和 10 分钟，实际窗口取决于剩余时间、路由变化和后续复核。单纯缩短有效期不能处理已收到的拒绝。

[`crates/vane-proxy/src/proxy.rs :: intercept`](../../crates/vane-proxy/src/proxy.rs)

```rust
let mut managed: Option<Option<ManagedSource>> = state.mapping_cache().get(&key).await;
if inferred_task.is_none() || managed.is_none() {
```

[`crates/vane-proxy/src/proxy.rs :: oracle_lookup`](../../crates/vane-proxy/src/proxy.rs)

```rust
if !lookup.visible() {
    return Err(Box::new(plain(StatusCode::NOT_FOUND, "forbidden")));
```

[`crates/vane-proxy/src/proxy.rs :: oracle_lookup`](../../crates/vane-proxy/src/proxy.rs)

```rust
401 => StatusCode::UNAUTHORIZED,
403 => StatusCode::FORBIDDEN,
```

### AUD-24

成功重查仅在原局部映射为空时重新取值。写缓存只覆盖本次列出的源，映射键又不含用户摘要，PlaybackInfo 也能写入。若旧文件仍在同一合法任务内，core 无从判断它是否仍属于该用户当前选中的版本。明确列出的本地源和本次根本没列出的源应分开处理。

[`crates/vane-proxy/src/proxy.rs :: intercept`](../../crates/vane-proxy/src/proxy.rs)

```rust
if managed.is_none() {
    managed = state.mapping_cache().get(&key).await;
```

[`crates/vane-proxy/src/proxy.rs :: remember_lookup`](../../crates/vane-proxy/src/proxy.rs)

```rust
item: item.to_owned(),
source: Some(id.to_owned()),
```

[`crates/vane-proxy/src/mapping.rs :: MappingKey`](../../crates/vane-proxy/src/mapping.rs)

```rust
pub server: MediaServerId,
pub item: String,
```

### AUD-25

当前升级判断允许不完整的握手标志。分支直接访问媒体端，未经过代理的用户校验。能否拿到内容取决于上游对该路径的实际响应，不能由分支可达直接推定泄露。

[`crates/vane-proxy/src/proxy.rs :: classify`](../../crates/vane-proxy/src/proxy.rs)

```rust
if is_upgrade(headers) {
    return Disposition::Upgrade;
```

[`crates/vane-proxy/src/upstream.rs :: UpstreamClient::websocket_passthrough`](../../crates/vane-proxy/src/upstream.rs)

```rust
if uresp.status() != StatusCode::SWITCHING_PROTOCOLS {
    return Ok(convert_hyper_response(uresp));
```

[`crates/vane-proxy/src/proxy.rs :: handle`](../../crates/vane-proxy/src/proxy.rs)

```rust
Disposition::Upgrade => match state
    .upstream()
```

### AUD-26

来源 S 通过任务局部变量传递锁，目标 B 只在异步栈持有守卫。若异步任务被取消，B 的数据库会话可先关闭，而工作线程仍只持有 S。普通停止标记不会直接触发这种取消，守卫析构也不保证数据库立即解锁。未结运行可拦住普通扫描，自检仍须单测。

[`crates/vane-library-adapter/src/pipeline/outputs.rs :: RunCtx::publish_one`](../../crates/vane-library-adapter/src/pipeline/outputs.rs)

```rust
let result = self.output_locked(id).await;
guard.unlock().await?;
```

[`crates/vane-library-adapter/src/fsops.rs :: BlockingFsPermit::run`](../../crates/vane-library-adapter/src/fsops.rs)

```rust
let task_lock = TASK_FS_LOCK.try_with(Arc::clone).ok();
tokio::task::spawn_blocking(move || {
```

[`crates/vane-library-adapter/src/pipeline.rs :: LibraryRuntime::run_with_guard`](../../crates/vane-library-adapter/src/pipeline.rs)

```rust
let outcome = crate::fsops::with_task_lock(guard, async {
    let outcome = self.run_locked(setup).await;
```

### AUD-27

应用显式设置的是连接和池空闲时间。裁决限于代理对媒体端缺少完整等待预算，未证明同步作业槽被占满。正常转码和已升级连接允许长时间存活。

[`crates/vane-proxy/src/upstream.rs :: UpstreamClient::with_connector`](../../crates/vane-proxy/src/upstream.rs)

```rust
.connect_timeout(std::time::Duration::from_secs(10))
.pool_idle_timeout(std::time::Duration::from_secs(90))
```

[`crates/vane-proxy/src/proxy.rs :: oracle_lookup`](../../crates/vane-proxy/src/proxy.rs)

```rust
.get(&lookup_url(&server.upstream, server.kind, item), headers)
.await
```

### AUD-28

PlaybackInfo 的请求体已有读取上限，不能约束上游响应。即使及时返回，也可能一次缓冲过大。此项与 AUD-27 各有独立验收条件。

[`crates/vane-proxy/src/upstream.rs :: UpstreamClient::get`](../../crates/vane-proxy/src/upstream.rs)

```rust
let hm = media_response_headers(resp.headers());
let body = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
```

[`crates/vane-proxy/src/upstream.rs :: UpstreamClient::buffered`](../../crates/vane-proxy/src/upstream.rs)

```rust
let hm = media_response_headers(resp.headers());
let bytes = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
```

### AUD-29

后端摘要缺少详情要求的 task_id、stats 和 failed_dirs。已有停止操作所需字段齐全，源码中未见该处影响停止操作。无需引入全站接口生成工程。

[`crates/vane-db/src/repos/console.rs :: task_summaries`](../../crates/vane-db/src/repos/console.rs)

```rust
active AS (SELECT DISTINCT ON(task_id) task_id,jsonb_build_object('id',id,'run_seq',run_seq,'mode',mode,'status',status,'cancel_requested',cancel_requested,'started_at',started_at) AS run
    FROM sync_runs WHERE status IN ('RUNNING','PAUSED_COOLDOWN') AND ($1::uuid IS NULL OR task_id=$1) ORDER BY task_id,started_at DESC,id DESC)
```

[`web/src/api/types.ts :: Task`](../../web/src/api/types.ts)

```ts
active_run: Run | null;
server_count: string;
```

### AUD-30

主任务创建和可变更根的修改传入空来源。独立输出会比较可读取目录的设备号和 inode，但已有根读取失败会被忽略。运行时按路径重新打开，句柄与当前名称一致也不能证明是原来认可的挂载。目录自检只证明当次操作可用。

[`crates/vane-server/src/admin/tasks.rs :: lock_task_roots`](../../crates/vane-server/src/admin/tasks.rs)

```rust
let observed = if source.is_some() {
    let paths = sync_tasks::local_roots(&app.pool).await?;
```

[`crates/vane-server/src/admin/tasks.rs :: task_patch_locked`](../../crates/vane-server/src/admin/tasks.rs)

```rust
let root_tx = if ownership_changed {
    Some(lock_task_roots(app, &params, Some(task_id), None).await?)
```

[`crates/vane-library-adapter/src/lib.rs :: LibraryRuntime::open_root`](../../crates/vane-library-adapter/src/lib.rs)

```rust
self.blocking_fs
    .run(move || RootDir::open(&path))
```

[`crates/vane-library-adapter/src/fsops.rs :: RootDir::observed_identity`](../../crates/vane-library-adapter/src/fsops.rs)

```rust
let identity = (opened.dev(), opened.ino());
if identity != (named.dev(), named.ino()) {
```

### AUD-31

可见性、播放许可、下载许可和节点授权分别取证。当前没有动作维度，配额类别也不能提供授权。仅改变缓存键不能获得上游许可，本项不预设需要独立下载配额。

[`crates/vane-proxy/src/proxy.rs :: intercept`](../../crates/vane-proxy/src/proxy.rs)

```rust
let auth_key = AuthKey::for_route(server, &token, &item);
let mut inferred_task: Option<Option<TaskId>> = state.auth_cache().get(&auth_key).await;
```

[`crates/vane-proxy/src/auth.rs :: AuthKey`](../../crates/vane-proxy/src/auth.rs)

```rust
pub token_hash: [u8; 16],
pub item: String,
```

### AUD-32

取目标锁失败发生在创建目标运行之前，来源结束又清除暂存。写入中失败则可能已有目标运行。建议按当前有效绑定重新核对内容，原样重放还需要额外保存完整清单及其保留期。

[`crates/vane-library-adapter/src/pipeline/outputs.rs :: RunCtx::publish_outputs`](../../crates/vane-library-adapter/src/pipeline/outputs.rs)

```rust
if self.publish_one(TaskId::from_uuid(id)).await.is_err() {
    tracing::warn!(output_task=%id,"independent STRM output incomplete; inspect target run or reconcile target");
```

[`crates/vane-db/src/repos/sync_runs.rs :: finish`](../../crates/vane-db/src/repos/sync_runs.rs)

```rust
sqlx::query("DELETE FROM sync_run_items WHERE sync_run_id=$1")
    .bind(run.as_uuid())
```

[`crates/vane-db/src/repos/sync_runs.rs :: stage_output`](../../crates/vane-db/src/repos/sync_runs.rs)

```rust
AND t.enabled AND t.retired_at IS NULL AND s.status='RUNNING' AND NOT s.cancel_requested
AND NOT EXISTS (SELECT 1 FROM sync_runs WHERE task_id=t.id AND source_run_id=s.id)
```

### AUD-33

页提交与目录记录是前后两次写入。AUD-10 已挡住不同工作线程发布未提交页，仍无法覆盖同一页事务提交到目录写入之间的中断。没有据此认定已发生误删。

[`crates/vane-library-adapter/src/pipeline.rs :: RunCtx::commit_page`](../../crates/vane-library-adapter/src/pipeline.rs)

```rust
sync_runs::commit_page(&self.pool, self.run_id, items, checkpoint).await?;
self.stat(|s| {
```

[`crates/vane-library-adapter/src/pipeline.rs :: RunCtx::commit_page`](../../crates/vane-library-adapter/src/pipeline.rs)

```rust
cloud_dirs_upsert(&self.pool, self.task.id(), self.run_seq, dirs).await?;
Ok(())
```

[`crates/vane-db/src/repos/sync_runs.rs :: commit_page`](../../crates/vane-db/src/repos/sync_runs.rs)

```rust
stage_items(&mut tx, run_id, items).await?;
sqlx::query("UPDATE sync_runs SET bfs_checkpoint = $2 WHERE id = $1")
```

### AUD-34

状态读取失败会略过结束写入。现有 finish 虽然锁行，但最终更新按 ID 匹配，不能照原建议在读取失败时无条件调用。应先给异常收尾加状态条件。

[`crates/vane-library-adapter/src/pipeline.rs :: LibraryRuntime::run_with_guard`](../../crates/vane-library-adapter/src/pipeline.rs)

```rust
&& sync_runs::get(&self.pool, run)
    .await
```

[`crates/vane-library-adapter/src/pipeline.rs :: LibraryRuntime::run_with_guard`](../../crates/vane-library-adapter/src/pipeline.rs)

```rust
.ok()
.flatten()
```

[`crates/vane-db/src/repos/sync_runs.rs :: finish`](../../crates/vane-db/src/repos/sync_runs.rs)

```rust
sqlx::query_as("SELECT cancel_requested,task_id FROM sync_runs WHERE id=$1 FOR UPDATE")
    .bind(run.as_uuid())
```

### AUD-35

请求头在进入下游前已经过一次固定列表过滤，后续客户端也使用固定列表。需要在移除 Connection 前收集动态字段，并区分普通代理和升级握手。

[`crates/vane-proxy/src/proxy.rs :: hop_headers_strip`](../../crates/vane-proxy/src/proxy.rs)

```rust
if !is_request_hop_by_hop(k.as_str()) {
    out.append(k.clone(), v.clone());
```

[`crates/vane-proxy/src/upstream.rs :: is_hop_by_hop`](../../crates/vane-proxy/src/upstream.rs)

```rust
fn is_hop_by_hop(name: &http::HeaderName, list: &[&str]) -> bool {
    list.iter().any(|h| name.as_str().eq_ignore_ascii_case(h))
```

### AUD-36

原 P1 下调。保存路径已有事务外解析和全局锁内复核，仓储直调不能单独证明越权。应先移出可证实的 HTTP 反向依赖，保持现有领域端口和数据库事务边界。

[`crates/vane-server/src/scheduler.rs :: Scheduler::tick`](../../crates/vane-server/src/scheduler.rs)

```rust
let _guard = guard;
crate::admin::organizer::scheduled_checks(&app).await;
```

[`crates/vane-server/src/admin/organizer.rs :: check_rule`](../../crates/vane-server/src/admin/organizer.rs)

```rust
let eligible = ids.is_some() && write_enabled(app).await?;
let stable = eligible && check.previous.as_deref() == Some(plan.hash());
```

[`crates/vane-server/src/organizer_execution.rs :: checked_binding`](../../crates/vane-server/src/organizer_execution.rs)

```rust
crate::admin::check_execution_roots(app, &rule)
    .await
```

[`crates/vane-server/src/admin/organizer.rs :: save`](../../crates/vane-server/src/admin/organizer.rs)

```rust
repo::save(&mut tx, &rule, create).await?;
tx.commit().await.map_err(DbError::from)?;
```

### AUD-37

当前查询适合展示最近观察。刷新合并是既有行为，历史追溯另行设计，不改变现有同事务入队。

[`crates/vane-db/src/repos/console.rs :: file_observation`](../../crates/vane-db/src/repos/console.rs)

```rust
FROM media_files f JOIN sync_runs r ON r.task_id=f.task_id AND r.run_seq=f.last_seen_run_seq
LEFT JOIN organizer_sync_requests o ON o.id=r.id AND o.sync_run_id=r.id AND o.task_id=r.task_id
```

[`crates/vane-db/src/repos/media_refresh.rs :: enqueue_on`](../../crates/vane-db/src/repos/media_refresh.rs)

```rust
ON CONFLICT (task_id,media_server_id) DO UPDATE SET generation=EXCLUDED.generation,
first_pending_at=CASE WHEN q.generation=q.settled_generation OR q.generation=q.sending_generation THEN NOW() ELSE q.first_pending_at END,
```

### AUD-38

仓库内仅见无代次接口定义，没有发现生产调用。只按接口隐患排入演进阶段。

[`crates/vane-cloud/src/quota.rs :: QuotaGovernor::on_inconclusive`](../../crates/vane-cloud/src/quota.rs)

```rust
if breaker.state == BreakerState::HalfOpen {
    breaker.probe_inflight = false;
```

[`crates/vane-cloud/src/quota.rs :: Admission::drop`](../../crates/vane-cloud/src/quota.rs)

```rust
if breaker.generation == self.generation && breaker.state == BreakerState::HalfOpen {
    breaker.probe_inflight = false;
```

### AUD-14

部分运行仍读全任务持盘路径以保护命名冲突。已有[分段复测](../validation/scheduled-playback-2026-12-14.md#结果)不足以确定调度短窗超限的根因。

[`crates/vane-library/src/materialize.rs :: run`](../../crates/vane-library/src/materialize.rs)

```rust
let paths = pool
    .live_local_paths(ctx.task.id())
```

## 其他裁决的核验依据

<details>
<summary>展开误报、基线变化和设计取舍的证据</summary>

### F-01

[`crates/vane-server/src/admin/library.rs :: caller`](../../crates/vane-server/src/admin/library.rs)

```rust
let hash = blake3::hash(token.as_bytes()).to_hex().to_string();
repo::authenticate(&state.app.pool, &hash)
```

### F-02

[`crates/vane-server/src/webhook.rs :: WebhookLimiter::admit`](../../crates/vane-server/src/webhook.rs)

```rust
let mut guard = self.window.lock().unwrap_or_else(|e| e.into_inner());
let (window, w) = &mut *guard;
```

### F-03

[`crates/vane-db/migrations/2026121201_current.sql :: media_refresh_intents_task_id_media_server_id_fkey`](../../crates/vane-db/migrations/2026121201_current.sql)

```sql
ALTER TABLE ONLY public.media_refresh_intents
    ADD CONSTRAINT media_refresh_intents_task_id_media_server_id_fkey FOREIGN KEY (task_id, media_server_id) REFERENCES public.task_media_servers(task_id, media_server_id) ON DELETE CASCADE;
```

[`crates/vane-db/src/media_refresh_store.rs :: PgRefreshStore::candidates`](../../crates/vane-db/src/media_refresh_store.rs)

```rust
    AND q.generation IS DISTINCT FROM q.settled_generation AND GREATEST(q.due_at,q.retry_at)<=NOW()))
ORDER BY GREATEST(q.due_at,q.retry_at),q.id LIMIT $2"))
```

### F-04

[`crates/vane-server/src/sidecar.rs :: SnapshotSync::poll_inner`](../../crates/vane-server/src/sidecar.rs)

```rust
.get(header::ETAG)
.is_some_and(|tag| tag.to_str().ok() != applied_etag.as_deref())
```

### F-05

[`crates/vane-cloud/src/quota.rs :: Ring::full`](../../crates/vane-cloud/src/quota.rs)

```rust
} else {
    self.stamps.front().copied()
```

[`crates/vane-cloud/src/quota.rs :: QuotaGovernor::admit`](../../crates/vane-cloud/src/quota.rs)

```rust
a.minute.prune(now, MINUTE);
a.hour.prune(now, HOUR);
```

### F-06

[`crates/vane-library/src/materialize.rs :: sync_item`](../../crates/vane-library/src/materialize.rs)

```rust
if !on_disk || content_changed || (facts_changed && row.sha1().is_none()) {
    if ctx.ports.materialize_state().interrupt().is_some() {
```

[`crates/vane-library/src/materialize.rs :: sync_item`](../../crates/vane-library/src/materialize.rs)

```rust
row.size_bytes() != item_size(item)
    || row.sha1() != sha1.as_ref()
```

### S-01

[`crates/vane-core/tests/workspace_dag.rs :: EXPECTED_DAG`](../../crates/vane-core/tests/workspace_dag.rs)

```rust
("vane-library", &["vane-cloud", "vane-core", "vane-jobs"]),
(
```

[`crates/vane-library-adapter/src/lib.rs :: vane_library_adapter`](../../crates/vane-library-adapter/src/lib.rs)

```rust
//! Library owns fixed-request admission, completion/recovery qualification,
//! task/file entities and materialization orchestration. This crate supplies
```

### S-02

[`crates/vane-db/migrations/2026121201_current.sql :: bump_library_generation`](../../crates/vane-db/migrations/2026121201_current.sql)

```sql
CREATE FUNCTION public.bump_library_generation() RETURNS trigger
    LANGUAGE plpgsql
```

### S-03

[`docs/status.md :: 验收缺口与近期工作`](../../docs/status.md)

```text
| 事项 | 下一步 |
| --- | --- |
```

### O-01

[`crates/vane-core/src/lib.rs :: vane_core`](../../crates/vane-core/src/lib.rs)

```rust
pub mod path;
pub mod playback_policy;
```

### O-02

[`crates/vane-server/src/resolver.rs :: DirectLinkResolver::resolve`](../../crates/vane-server/src/resolver.rs)

```rust
let (link, account) = self.resolve_inner(req.clone()).await?;
// Revalidate after waiting for the CDN/singleflight, including cache
```

### O-03

[`crates/vane-library-adapter/src/pipeline.rs :: LibraryRuntime::run_locked`](../../crates/vane-library-adapter/src/pipeline.rs)

```rust
result = &mut work => break result,
_ = tick.tick() => ctx.persist_progress().await}
```

### O-04

[`crates/vane-cloud/src/token.rs :: TokenOrchestrator::persist`](../../crates/vane-cloud/src/token.rs)

```rust
tracing::error!(account = %account_id, "fresh tokens awaiting database persistence; recovery record retained");
if let Some(error) = journal_error {
```

### O-05

[`crates/vane-proxy/src/proxy.rs :: intercept`](../../crates/vane-proxy/src/proxy.rs)

```rust
    None => (*server.allowed_tasks).clone(),
};
```

</details>

<details>
<summary>展开已处理项的当前源码保护</summary>

### AUD-01

[`crates/vane-library-adapter/src/approval.rs :: recheck_once`](../../crates/vane-library-adapter/src/approval.rs)

```rust
ObjectPresence::Unknown | ObjectPresence::Present(_) => Err(AdapterError::RecheckAborted(
    "current object identity is uncertain; frozen entries remain pending".into(),
```

### AUD-02

[`crates/vane-server/src/sidecar.rs :: SnapshotSync::poll_inner`](../../crates/vane-server/src/sidecar.rs)

```rust
if !self.proxy.set_snapshot_versioned(cfg, table, revision) {
    return Err(SidecarError);
```

### AUD-03

[`crates/vane-cloud/src/token.rs :: TokenOrchestrator::persist`](../../crates/vane-cloud/src/token.rs)

```rust
let journal_error = self.save_pending(account_id, &pending).err();
let mut attempt = 0;
```

[`crates/vane-server/src/token/recovery.rs :: Journal::save`](../../crates/vane-server/src/token/recovery.rs)

```rust
fsops::rename_noreplace(&self.dir, &temp, &name).map_err(|_| RecoveryError::Storage)?;
self.preflight()
```

### AUD-04

[`crates/vane-db/src/repos/media_files.rs :: RESOLVE_AUTHORIZED_SQL`](../../crates/vane-db/src/repos/media_files.rs)

```rust
JOIN media_servers s ON s.id = b.media_server_id
WHERE b.task_id = f.task_id AND s.id = $4 AND s.enabled)
```

### AUD-05

[`crates/vane-server/src/sidecar.rs :: SnapshotSync::bootstrap_inner`](../../crates/vane-server/src/sidecar.rs)

```rust
let (revision, cfg, table) = snapshot.checked_with_revision().map_err(|_| SidecarError)?;
let proxy = Arc::new(
```

### AUD-06

[`crates/vane-library-adapter/src/approval.rs :: LibraryRuntime::approve_locked`](../../crates/vane-library-adapter/src/approval.rs)

```rust
Err(RevalidationError::Database(error)) => return Err(error.into()),
Err(RevalidationError::Stale(reason)) => {
```

### AUD-07

[`crates/vane-server/src/admin/servers.rs :: server_patch`](../../crates/vane-server/src/admin/servers.rs)

```rust
let mut tx = state.app.pool.begin().await.map_err(DbError::from)?;
let row = media_servers::get_for_update(&mut tx, mid)
```

### AUD-08

[`crates/vane-server/src/app.rs :: App::shutdown_until`](../../crates/vane-server/src/app.rs)

```rust
pub async fn shutdown_until(&self, deadline: tokio::time::Instant) -> usize {
    self.begin_shutdown();
```

### AUD-09

[`crates/vane-server/src/sidecar.rs :: Snapshot::encoded`](../../crates/vane-server/src/sidecar.rs)

```rust
if buf.len() > SNAPSHOT_BODY_LIMIT.saturating_sub(self.0.len()) {
    return Err(std::io::Error::other("snapshot exceeds size limit"));
```

### AUD-10

[`crates/vane-library-adapter/src/pipeline.rs :: RunCtx::commit_bfs_page`](../../crates/vane-library-adapter/src/pipeline.rs)

```rust
self.commit_page(items, dirs, &serde_json::to_value(next.snapshot())?)
    .await?;
```

### AUD-11

[`crates/vane-library-adapter/src/materialize.rs :: unlink_owned`](../../crates/vane-library-adapter/src/materialize.rs)

```rust
ReadOutcome::Content(bytes) if expected.matches(&aliases, &bytes) => {
    if !fsops::remove_checked(&dir, &name, |d,n| {
```

### AUD-12

[`crates/vane-library-adapter/src/approval.rs :: RecheckCtx::request`](../../crates/vane-library-adapter/src/approval.rs)

```rust
if result.is_ok() {
    permit.success();
```

### AUD-13

[`crates/vane-cloud/src/token.rs :: TokenOrchestrator::refresh_under_lock`](../../crates/vane-cloud/src/token.rs)

```rust
let buffered = self.try_persist_pending(account_id).await?;
let latest = if let Some((credentials, token_version)) = buffered {
```

### AUD-15

[`docker-compose.yml :: services.vane.environment`](../../docker-compose.yml)

```yaml
environment:
  VANE_DATABASE_URL: postgres://vane_runtime@postgres:5432/${VANE_PG_DB:-vane}
```

### AUD-16

[`docker-compose.yml :: services.vane.environment.PGPASSWORD`](../../docker-compose.yml)

```yaml
# SQLx reads the raw password separately; URI delimiters stay literal.
PGPASSWORD: ${VANE_PG_RUNTIME_PASSWORD:?set a separate VANE_PG_RUNTIME_PASSWORD in .env}
```

### AUD-17

[`deploy/release.py :: validate_manifest`](../../deploy/release.py)

```python
if len(refs) != 2 or any(entry["digest"] != expected[entry["platform"]["architecture"]]
                         for entry in entries):
```

[`deploy/release.py :: publish_manifest`](../../deploy/release.py)

```python
except ExistingTag:
    # Reuse only an immutable tag containing the identical tested images.
```

### AUD-18

[`deploy/release.py :: bundle`](../../deploy/release.py)

```python
"本包模板固定到 [本次镜像摘要](../RELEASE.json)。请使用新项目、空媒体目录和空库。" +
steps.replace("../deploy/nas/beta4/", "../deploy/nas/"))
```

### AUD-19

[`deploy/trigger_path.py :: wait`](../../deploy/trigger_path.py)

```python
if clock() >= deadline:
    return 6, {"request_id": request_id, "outcome": "timed_out", "request": result}
```

### AUD-20

[`crates/vane-library-adapter/src/fsops/guarded.rs :: create_checked`](../../crates/vane-library-adapter/src/fsops/guarded.rs)

```rust
if result.is_err() && same_file(&stage.dir, &temp_name, &tmp).unwrap_or(false) {
    let _ = unlink_file(&stage.dir, &temp_name);
```

### AUD-21

[`crates/vane-library-adapter/src/fsops/guarded.rs :: replace_checked`](../../crates/vane-library-adapter/src/fsops/guarded.rs)

```rust
let result = verify(&stage.dir, &temp_name);
if !matches!(result, Ok(true)) {
```

### AUD-22

[`crates/vane-library-adapter/src/deletes.rs :: cleanup`](../../crates/vane-library-adapter/src/deletes.rs)

```rust
    .ok_or(AdapterError::FileChanged(fresh.id()))?;
ctx.stat(|s| s.deleted += 1);
```

</details>
